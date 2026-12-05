use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::lexer::{tokenize, Token};
use crate::parser::{parse_block, Stmt};

const C_RUNTIME: &str = r#"#define _POSIX_C_SOURCE 200809L
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <ctype.h>
#include <setjmp.h>
#include <stdint.h>

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <shellapi.h>
#define close_sock closesocket
#define EZE_POPEN _popen
#define EZE_PCLOSE _pclose
#else
#include <unistd.h>
#include <sys/socket.h>
#include <netinet/in.h>
#include <sys/select.h>
#define close_sock close
#define EZE_POPEN popen
#define EZE_PCLOSE pclose
#endif

typedef enum { VAL_NONE, VAL_INT, VAL_FLOAT, VAL_TEXT, VAL_LIST, VAL_OBJ } ValType;

typedef struct EzeVal EzeVal;
typedef struct { char *key; EzeVal *val; } EzeEntry;
typedef struct { EzeVal **items; int len; int cap; } EzeList;
typedef struct { EzeEntry *entries; int len; int cap; } EzeObj;

struct EzeVal {
    ValType type;
    unsigned char marked;
    long long num;
    double fnum;
    char *text;
    EzeList *list;
    EzeObj *obj;
    struct EzeVal *gc_next;
};

typedef struct EzeEnv {
    EzeEntry *entries;
    int len;
    int cap;
    struct EzeEnv *parent;
} EzeEnv;

static jmp_buf eze_jmp_stack[64];
static int eze_jmp_depth = 0;
static char eze_last_err[1024] = "";
static int eze_err_kind = 0; /* 1=file, 2=math, 3=runtime, 4=net */

static EzeVal *gc_head = NULL;
static size_t gc_count = 0;
static size_t gc_threshold = 1024;
static EzeEnv *gc_env_stack[1024];
static int gc_env_depth = 0;
static EzeVal *gc_roots[128];
static EzeVal *g_gui_labels = NULL;
static int gc_root_cnt = 0;

static void eze_raise_kind(int kind) {
    eze_err_kind = kind;
    if (eze_jmp_depth > 0) longjmp(eze_jmp_stack[eze_jmp_depth - 1], 1);
    fprintf(stderr, "%s\n", eze_last_err);
    exit(1);
}

static char* eze_strdup(const char *s) {
    size_t len = strlen(s);
    char *p = (char*)malloc(len + 1);
    memcpy(p, s, len + 1);
    return p;
}

static int eze_streq_ci(const char *a, const char *b) {
    while (*a && *b) {
        if (tolower((unsigned char)*a) != tolower((unsigned char)*b)) return 0;
        a++; b++;
    }
    return *a == *b;
}

static EzeVal* eze_alloc_val(ValType t) {
    EzeVal *v = (EzeVal*)calloc(1, sizeof(EzeVal));
    v->type = t;
    v->gc_next = gc_head;
    gc_head = v;
    gc_count++;
    return v;
}

static void eze_gc_mark(EzeVal *v) {
    if (!v || v->marked) return;
    v->marked = 1;
    if (v->type == VAL_LIST && v->list) {
        for (int i = 0; i < v->list->len; i++) eze_gc_mark(v->list->items[i]);
    } else if (v->type == VAL_OBJ && v->obj) {
        for (int i = 0; i < v->obj->len; i++) eze_gc_mark(v->obj->entries[i].val);
    }
}

static void eze_gc(void) {
    for (int i = 0; i < gc_env_depth; i++) {
        EzeEnv *e = gc_env_stack[i];
        if (e) {
            for (int j = 0; j < e->len; j++) eze_gc_mark(e->entries[j].val);
        }
    }
    for (int i = 0; i < gc_root_cnt; i++) eze_gc_mark(gc_roots[i]);
    if (g_gui_labels) eze_gc_mark(g_gui_labels);

    EzeVal **cur = &gc_head;
    while (*cur) {
        EzeVal *entry = *cur;
        if (entry->marked) {
            entry->marked = 0;
            cur = &entry->gc_next;
        } else {
            *cur = entry->gc_next;
            if (entry->type == VAL_TEXT) free(entry->text);
            else if (entry->type == VAL_LIST && entry->list) {
                free(entry->list->items);
                free(entry->list);
            } else if (entry->type == VAL_OBJ && entry->obj) {
                for (int i = 0; i < entry->obj->len; i++) free(entry->obj->entries[i].key);
                free(entry->obj->entries);
                free(entry->obj);
            }
            free(entry);
            gc_count--;
        }
    }
    gc_threshold = gc_count < 512 ? 1024 : gc_count * 2;
}

static void eze_gc_maybe(void) {
    if (gc_count >= gc_threshold) eze_gc();
}

static void eze_gc_push_env(EzeEnv *e) {
    if (gc_env_depth >= 1024) {
        snprintf(eze_last_err, sizeof(eze_last_err), "Call stack overflow.");
        eze_raise_kind(3);
    }
    gc_env_stack[gc_env_depth++] = e;
}

static EzeVal* eze_none(void) { return eze_alloc_val(VAL_NONE); }
static EzeVal* eze_int(long long n) { EzeVal *v = eze_alloc_val(VAL_INT); v->num = n; return v; }
static EzeVal* eze_float(double f) { EzeVal *v = eze_alloc_val(VAL_FLOAT); v->fnum = f; return v; }
static EzeVal* eze_text(const char *s) { EzeVal *v = eze_alloc_val(VAL_TEXT); v->text = eze_strdup(s); return v; }

static EzeVal* eze_neg(EzeVal *v, int line) {
    if (v->type == VAL_INT) return eze_int(-v->num);
    if (v->type == VAL_FLOAT) return eze_float(-v->fnum);
    snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] 'minus' requires a number.", line);
    eze_raise_kind(2);
    return eze_none();
}

static EzeVal* eze_list_new(void) {
    EzeVal *v = eze_alloc_val(VAL_LIST);
    v->list = (EzeList*)calloc(1, sizeof(EzeList));
    return v;
}

static EzeVal* eze_obj_new(void) {
    EzeVal *v = eze_alloc_val(VAL_OBJ);
    v->obj = (EzeObj*)calloc(1, sizeof(EzeObj));
    return v;
}

static char* eze_to_str(EzeVal *v) {
    if (v->type == VAL_INT) {
        char buf[64]; snprintf(buf, sizeof(buf), "%lld", v->num); return eze_strdup(buf);
    }
    if (v->type == VAL_FLOAT) {
        char buf[64]; snprintf(buf, sizeof(buf), "%g", v->fnum); return eze_strdup(buf);
    }
    if (v->type == VAL_TEXT) return eze_strdup(v->text);
    if (v->type == VAL_LIST) return eze_strdup("<list>");
    if (v->type == VAL_OBJ) return eze_strdup("<object>");
    return eze_strdup("");
}

static void eze_print(EzeVal *v) {
    if (v->type == VAL_INT) printf("%lld\n", v->num);
    else if (v->type == VAL_FLOAT) printf("%g\n", v->fnum);
    else if (v->type == VAL_TEXT) printf("%s\n", v->text);
    else if (v->type == VAL_LIST) {
        printf("[");
        for (int i = 0; i < v->list->len; i++) {
            char *s = eze_to_str(v->list->items[i]);
            printf("%s%s", i > 0 ? ", " : "", s);
            free(s);
        }
        printf("]\n");
    } else if (v->type == VAL_OBJ) printf("<object with %d fields>\n", v->obj->len);
    else printf("\n");
}

static EzeEnv* eze_env_new(EzeEnv *parent) {
    EzeEnv *e = (EzeEnv*)calloc(1, sizeof(EzeEnv));
    e->parent = parent;
    return e;
}

static void eze_env_free(EzeEnv *e) {
    if (!e) return;
    for (int i = 0; i < e->len; i++) free(e->entries[i].key);
    free(e->entries);
    free(e);
}

static int eze_env_has_local(EzeEnv *e, const char *k) {
    for (int i = 0; i < e->len; i++) if (strcmp(e->entries[i].key, k) == 0) return 1;
    return 0;
}

static int eze_env_has(EzeEnv *e, const char *k) {
    if (eze_env_has_local(e, k)) return 1;
    if (e->parent) return eze_env_has_local(e->parent, k);
    return 0;
}

static void eze_env_set_local(EzeEnv *e, const char *k, EzeVal *v) {
    for (int i = 0; i < e->len; i++) {
        if (strcmp(e->entries[i].key, k) == 0) { e->entries[i].val = v; return; }
    }
    if (e->len == e->cap) {
        e->cap = e->cap ? e->cap * 2 : 16;
        e->entries = (EzeEntry*)realloc(e->entries, e->cap * sizeof(EzeEntry));
    }
    e->entries[e->len].key = eze_strdup(k);
    e->entries[e->len].val = v;
    e->len++;
}

static void eze_env_set(EzeEnv *e, const char *k, EzeVal *v) {
    if (eze_env_has_local(e, k)) { eze_env_set_local(e, k, v); return; }
    if (e->parent && eze_env_has_local(e->parent, k)) { eze_env_set_local(e->parent, k, v); return; }
    eze_env_set_local(e, k, v);
}

static EzeVal* eze_env_get(EzeEnv *e, const char *k, int line) {
    for (int i = 0; i < e->len; i++) if (strcmp(e->entries[i].key, k) == 0) return e->entries[i].val;
    if (e->parent) {
        for (int i = 0; i < e->parent->len; i++) if (strcmp(e->parent->entries[i].key, k) == 0) return e->parent->entries[i].val;
    }
    snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Variable '%s' is not defined.", line, k);
    eze_raise_kind(3);
    return eze_none();
}

static EzeVal* eze_word_or_var(EzeEnv *e, const char *w) {
    if (eze_env_has(e, w)) return eze_env_get(e, w, 0);
    return eze_text(w);
}

static void eze_list_push(EzeVal *v, EzeVal *item, const char *name, int line) {
    if (v->type != VAL_LIST) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] '%s' is not a list.", line, name);
        eze_raise_kind(3);
    }
    if (v->list->len == v->list->cap) {
        v->list->cap = v->list->cap ? v->list->cap * 2 : 8;
        v->list->items = (EzeVal**)realloc(v->list->items, v->list->cap * sizeof(EzeVal*));
    }
    v->list->items[v->list->len++] = item;
}

static EzeVal* eze_list_get(EzeVal *v, EzeVal *idx, int line) {
    if (v->type != VAL_LIST || idx->type != VAL_INT) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Invalid list access.", line);
        eze_raise_kind(3);
    }
    if (idx->num < 1 || idx->num > v->list->len) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] List index %lld out of range.", line, idx->num);
        eze_raise_kind(3);
    }
    return v->list->items[idx->num - 1];
}

static void eze_list_remove(EzeVal *v, EzeVal *idx, const char *name, int line) {
    if (v->type != VAL_LIST) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] '%s' is not a list.", line, name);
        eze_raise_kind(3);
    }
    if (idx->type != VAL_INT || idx->num < 1 || idx->num > v->list->len) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] List index out of range.", line);
        eze_raise_kind(3);
    }
    int pos = (int)(idx->num - 1);
    for (int i = pos; i < v->list->len - 1; i++) v->list->items[i] = v->list->items[i + 1];
    v->list->len--;
}

static void eze_list_replace(EzeVal *v, EzeVal *idx, EzeVal *val, const char *name, int line) {
    if (v->type != VAL_LIST) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] '%s' is not a list.", line, name);
        eze_raise_kind(3);
    }
    if (idx->type != VAL_INT || idx->num < 1 || idx->num > v->list->len) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] List index out of range.", line);
        eze_raise_kind(3);
    }
    v->list->items[idx->num - 1] = val;
}

static void eze_obj_set(EzeVal *v, const char *field, EzeVal *val, const char *name, int line) {
    if (v->type != VAL_OBJ) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] '%s' is not an object.", line, name);
        eze_raise_kind(3);
    }
    for (int i = 0; i < v->obj->len; i++) {
        if (strcmp(v->obj->entries[i].key, field) == 0) { v->obj->entries[i].val = val; return; }
    }
    if (v->obj->len == v->obj->cap) {
        v->obj->cap = v->obj->cap ? v->obj->cap * 2 : 8;
        v->obj->entries = (EzeEntry*)realloc(v->obj->entries, v->obj->cap * sizeof(EzeEntry));
    }
    v->obj->entries[v->obj->len].key = eze_strdup(field);
    v->obj->entries[v->obj->len].val = val;
    v->obj->len++;
}

static void eze_obj_set_dyn(EzeVal *v, EzeVal *key_v, EzeVal *val, int line) {
    char *k = eze_to_str(key_v);
    eze_obj_set(v, k, val, "object", line);
    free(k);
}

static EzeVal* eze_obj_keys(EzeVal *v, int line) {
    if (v->type != VAL_OBJ) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] 'keys of' requires an object.", line);
        eze_raise_kind(3);
    }
    EzeVal *lst = eze_list_new();
    for (int i = 0; i < v->obj->len; i++) {
        eze_list_push(lst, eze_text(v->obj->entries[i].key), "keys", line);
    }
    for (int i = 1; i < lst->list->len; i++) {
        EzeVal *key_item = lst->list->items[i];
        int j = i - 1;
        while (j >= 0 && strcmp(lst->list->items[j]->text, key_item->text) > 0) {
            lst->list->items[j + 1] = lst->list->items[j];
            j--;
        }
        lst->list->items[j + 1] = key_item;
    }
    return lst;
}

static EzeVal* eze_prop_val(EzeVal *v, const char *prop, int line) {
    if (eze_streq_ci(prop, "length")) {
        if (v->type == VAL_TEXT) return eze_int((long long)strlen(v->text));
        if (v->type == VAL_LIST) return eze_int(v->list->len);
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Cannot measure length.", line);
        eze_raise_kind(3);
    }
    if (eze_streq_ci(prop, "keys")) return eze_obj_keys(v, line);
    if (v->type == VAL_LIST && eze_streq_ci(prop, "size")) return eze_int(v->list->len);
    if (v->type == VAL_OBJ) {
        for (int i = 0; i < v->obj->len; i++) {
            if (strcmp(v->obj->entries[i].key, prop) == 0) return v->obj->entries[i].val;
        }
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Object has no property '%s'.", line, prop);
        eze_raise_kind(3);
    }
    snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Cannot read '%s'.", line, prop);
    eze_raise_kind(3);
    return eze_none();
}

static EzeVal* eze_prop_dyn(EzeVal *v, EzeVal *key_v, int line) {
    char *k = eze_to_str(key_v);
    EzeVal *res = eze_prop_val(v, k, line);
    free(k);
    return res;
}

static int eze_obj_has(EzeVal *v, EzeVal *key_v, int line) {
    if (v->type != VAL_OBJ) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] 'has' requires an object.", line);
        eze_raise_kind(3);
    }
    char *k = eze_to_str(key_v);
    int found = 0;
    for (int i = 0; i < v->obj->len; i++) {
        if (strcmp(v->obj->entries[i].key, k) == 0) { found = 1; break; }
    }
    free(k);
    return found;
}

static void eze_change_case(EzeEnv *e, const char *name, int upper, int line) {
    EzeVal *v = eze_env_get(e, name, line);
    if (v->type != VAL_TEXT) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] '%s' must be text.", line, name);
        eze_raise_kind(3);
    }
    char *s = eze_strdup(v->text);
    for (int i = 0; s[i]; i++) s[i] = upper ? (char)toupper((unsigned char)s[i]) : (char)tolower((unsigned char)s[i]);
    eze_env_set(e, name, eze_text(s));
    free(s);
}

static EzeVal* eze_split(EzeVal *src, EzeVal *sep, int line) {
    if (src->type != VAL_TEXT || sep->type != VAL_TEXT) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] 'Split' requires text values.", line);
        eze_raise_kind(3);
    }
    EzeVal *lst = eze_list_new();
    const char *s = src->text;
    size_t sep_len = strlen(sep->text);
    if (sep_len == 0) {
        for (size_t i = 0; s[i]; i++) {
            char ch[2] = { s[i], '\0' };
            eze_list_push(lst, eze_text(ch), "split", line);
        }
        return lst;
    }
    const char *pos;
    while ((pos = strstr(s, sep->text)) != NULL) {
        size_t part_len = (size_t)(pos - s);
        char *part = (char*)malloc(part_len + 1);
        memcpy(part, s, part_len);
        part[part_len] = '\0';
        eze_list_push(lst, eze_text(part), "split", line);
        free(part);
        s = pos + sep_len;
    }
    eze_list_push(lst, eze_text(s), "split", line);
    return lst;
}

typedef struct { char *data; size_t len; size_t cap; } EzeStrBuf;
static void sb_init(EzeStrBuf *sb) { sb->cap = 128; sb->len = 0; sb->data = (char*)malloc(sb->cap); sb->data[0] = '\0'; }
static void sb_add_n(EzeStrBuf *sb, const char *s, size_t n) {
    while (sb->len + n + 1 > sb->cap) { sb->cap *= 2; sb->data = (char*)realloc(sb->data, sb->cap); }
    memcpy(sb->data + sb->len, s, n);
    sb->len += n;
    sb->data[sb->len] = '\0';
}
static void sb_add(EzeStrBuf *sb, const char *s) { sb_add_n(sb, s, strlen(s)); }
static void sb_add_json_str(EzeStrBuf *sb, const char *s) {
    sb_add(sb, "\"");
    for (size_t i = 0; s[i]; i++) {
        char c = s[i];
        if (c == '\\') sb_add(sb, "\\\\");
        else if (c == '"') sb_add(sb, "\\\"");
        else if (c == '\n') sb_add(sb, "\\n");
        else if (c == '\r') sb_add(sb, "\\r");
        else if (c == '\t') sb_add(sb, "\\t");
        else sb_add_n(sb, &c, 1);
    }
    sb_add(sb, "\"");
}

static void eze_write_json(EzeVal *v, EzeStrBuf *sb) {
    if (v->type == VAL_NONE) sb_add(sb, "null");
    else if (v->type == VAL_INT) { char b[64]; snprintf(b, sizeof(b), "%lld", v->num); sb_add(sb, b); }
    else if (v->type == VAL_FLOAT) { char b[64]; snprintf(b, sizeof(b), "%g", v->fnum); sb_add(sb, b); }
    else if (v->type == VAL_TEXT) sb_add_json_str(sb, v->text);
    else if (v->type == VAL_LIST) {
        sb_add(sb, "[");
        for (int i = 0; i < v->list->len; i++) {
            if (i > 0) sb_add(sb, ", ");
            eze_write_json(v->list->items[i], sb);
        }
        sb_add(sb, "]");
    } else if (v->type == VAL_OBJ) {
        int n = v->obj->len;
        int *ord = (int*)malloc((size_t)(n > 0 ? n : 1) * sizeof(int));
        for (int i = 0; i < n; i++) ord[i] = i;
        for (int i = 1; i < n; i++) {
            int cur = ord[i], j = i - 1;
            while (j >= 0 && strcmp(v->obj->entries[ord[j]].key, v->obj->entries[cur].key) > 0) {
                ord[j + 1] = ord[j];
                j--;
            }
            ord[j + 1] = cur;
        }
        sb_add(sb, "{");
        for (int i = 0; i < n; i++) {
            if (i > 0) sb_add(sb, ", ");
            sb_add_json_str(sb, v->obj->entries[ord[i]].key);
            sb_add(sb, ": ");
            eze_write_json(v->obj->entries[ord[i]].val, sb);
        }
        sb_add(sb, "}");
        free(ord);
    }
}

static EzeVal* eze_make_json(EzeVal *v) {
    EzeStrBuf sb;
    sb_init(&sb);
    eze_write_json(v, &sb);
    EzeVal *res = eze_text(sb.data);
    free(sb.data);
    return res;
}

static int eze_is_num(EzeVal *v) { return v->type == VAL_INT || v->type == VAL_FLOAT; }
static double eze_as_d(EzeVal *v) { return v->type == VAL_INT ? (double)v->num : v->fnum; }

static EzeVal* eze_add(EzeVal *a, EzeVal *b) {
    if (a->type == VAL_INT && b->type == VAL_INT) return eze_int(a->num + b->num);
    if (eze_is_num(a) && eze_is_num(b)) return eze_float(eze_as_d(a) + eze_as_d(b));
    char *sa = eze_to_str(a), *sb = eze_to_str(b);
    char *res = (char*)malloc(strlen(sa) + strlen(sb) + 2);
    sprintf(res, "%s %s", sa, sb);
    EzeVal *out = eze_text(res);
    free(sa); free(sb); free(res);
    return out;
}

static EzeVal* eze_add_num(EzeVal *a, EzeVal *b, int line) {
    if (!eze_is_num(a) || !eze_is_num(b)) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] 'Add' requires numbers.", line);
        eze_raise_kind(2);
    }
    return eze_add(a, b);
}

static EzeVal* eze_sub(EzeVal *a, EzeVal *b, int line) {
    if (a->type == VAL_INT && b->type == VAL_INT) return eze_int(a->num - b->num);
    if (eze_is_num(a) && eze_is_num(b)) return eze_float(eze_as_d(a) - eze_as_d(b));
    snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Subtraction requires numbers.", line);
    eze_raise_kind(2);
    return eze_none();
}

static EzeVal* eze_mul(EzeVal *a, EzeVal *b, int line) {
    if (a->type == VAL_INT && b->type == VAL_INT) return eze_int(a->num * b->num);
    if (eze_is_num(a) && eze_is_num(b)) return eze_float(eze_as_d(a) * eze_as_d(b));
    snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Multiplication requires numbers.", line);
    eze_raise_kind(2);
    return eze_none();
}

static EzeVal* eze_div(EzeVal *a, EzeVal *b, int line) {
    if (!eze_is_num(a) || !eze_is_num(b)) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Division requires numbers.", line);
        eze_raise_kind(2);
    }
    if (eze_as_d(b) == 0.0) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Cannot divide by zero.", line);
        eze_raise_kind(2);
    }
    if (a->type == VAL_INT && b->type == VAL_INT && a->num % b->num == 0) return eze_int(a->num / b->num);
    return eze_float(eze_as_d(a) / eze_as_d(b));
}

static int eze_eq(EzeVal *a, EzeVal *b) {
    if (eze_is_num(a) && eze_is_num(b)) return eze_as_d(a) == eze_as_d(b);
    if (a->type != b->type) return 0;
    if (a->type == VAL_NONE) return 1;
    if (a->type == VAL_TEXT) return strcmp(a->text, b->text) == 0;
    return a == b;
}

static int eze_gt(EzeVal *a, EzeVal *b, int line) {
    if (!eze_is_num(a) || !eze_is_num(b)) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Comparison requires numbers.", line);
        eze_raise_kind(2);
    }
    return eze_as_d(a) > eze_as_d(b);
}

static int eze_lt(EzeVal *a, EzeVal *b, int line) {
    if (!eze_is_num(a) || !eze_is_num(b)) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Comparison requires numbers.", line);
        eze_raise_kind(2);
    }
    return eze_as_d(a) < eze_as_d(b);
}

static int eze_contains(EzeVal *a, EzeVal *b, int line) {
    if (a->type == VAL_TEXT && b->type == VAL_TEXT) return strstr(a->text, b->text) != NULL;
    if (a->type == VAL_LIST) {
        for (int i = 0; i < a->list->len; i++) if (eze_eq(a->list->items[i], b)) return 1;
        return 0;
    }
    snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] 'contains' requires text or a list.", line);
    eze_raise_kind(3);
    return 0;
}

static EzeVal* eze_parse_input(const char *buf) {
    size_t n = strlen(buf);
    if (n > 0) {
        char *ep = NULL;
        long long iv = strtoll(buf, &ep, 10);
        if (*ep == '\0') return eze_int(iv);
        double fv = strtod(buf, &ep);
        if (*ep == '\0') return eze_float(fv);
    }
    return eze_text(buf);
}

static EzeVal* eze_ask(void) {
    printf("> "); fflush(stdout);
    char buf[4096];
    if (!fgets(buf, sizeof(buf), stdin)) return eze_text("");
    size_t n = strlen(buf);
    while (n > 0 && (buf[n-1]=='\n'||buf[n-1]=='\r'||buf[n-1]==' '||buf[n-1]=='\t')) buf[--n] = '\0';
    return eze_parse_input(buf);
}

static EzeVal* eze_ask_num(void) {
    while (1) {
        printf("> "); fflush(stdout);
        char buf[4096];
        if (!fgets(buf, sizeof(buf), stdin)) return eze_int(0);
        size_t n = strlen(buf);
        while (n > 0 && (buf[n-1]=='\n'||buf[n-1]=='\r'||buf[n-1]==' '||buf[n-1]=='\t')) buf[--n] = '\0';
        EzeVal *v = eze_parse_input(buf);
        if (eze_is_num(v)) return v;
        printf("Please enter a valid number.\n");
    }
}

static EzeVal* eze_rand(EzeVal *lo, EzeVal *hi, int line) {
    if (lo->type != VAL_INT || hi->type != VAL_INT || lo->num > hi->num) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] 'Pick random' needs valid min and max numbers.", line);
        eze_raise_kind(2);
    }
    return eze_int(lo->num + (rand() % (hi->num - lo->num + 1)));
}

static void eze_wait(EzeVal *v, int line) {
    if (!eze_is_num(v) || eze_as_d(v) < 0.0) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] 'Wait' requires a non-negative number.", line);
        eze_raise_kind(2);
    }
    double secs = eze_as_d(v);
#ifdef _WIN32
    Sleep((DWORD)(secs * 1000.0));
#else
    struct timespec ts;
    ts.tv_sec = (time_t)secs;
    ts.tv_nsec = (long)((secs - (double)ts.tv_sec) * 1e9);
    nanosleep(&ts, NULL);
#endif
}

static void eze_clear_screen(void) {
    printf("\033[2J\033[1;1H");
    fflush(stdout);
}

static EzeVal* eze_fetch(const char *url, int line) {
    char cmd[2048];
#ifdef _WIN32
    snprintf(cmd, sizeof(cmd), "curl.exe -sSfL --max-time 10 \"%s\"", url);
#else
    snprintf(cmd, sizeof(cmd), "curl -sSfL --max-time 10 \"%s\"", url);
#endif
    FILE *fp = EZE_POPEN(cmd, "r");
    if (!fp) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Failed to run curl.", line);
        eze_raise_kind(4);
    }
    size_t cap = 4096, len = 0;
    char *buf = (char*)malloc(cap);
    size_t n;
    while ((n = fread(buf + len, 1, cap - len - 1, fp)) > 0) {
        len += n;
        if (cap - len - 1 == 0) {
            cap *= 2;
            buf = (char*)realloc(buf, cap);
        }
    }
    int rc = EZE_PCLOSE(fp);
    if (rc != 0) {
        free(buf);
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Network fetch failed for '%s'.", line, url);
        eze_raise_kind(4);
    }
    buf[len] = '\0';
    while (len > 0 && (buf[len-1]=='\n'||buf[len-1]=='\r'||buf[len-1]==' '||buf[len-1]=='\t')) buf[--len] = '\0';
    EzeVal *v = eze_text(buf);
    free(buf);
    return v;
}

static void json_ws(const char **p) {
    while (**p == ' ' || **p == '\t' || **p == '\n' || **p == '\r') (*p)++;
}

static EzeVal* json_val(const char **p, int line);

static char* json_str(const char **p, int line) {
    if (**p != '"') {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Invalid JSON: expected string.", line);
        eze_raise_kind(3);
    }
    (*p)++;
    size_t cap = 64, len = 0;
    char *out = (char*)malloc(cap);
    while (**p && **p != '"') {
        unsigned char c = (unsigned char)*(*p)++;
        if (c == '\\') {
            char esc = *(*p)++;
            if (!esc) { free(out); snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Invalid JSON escape.", line); eze_raise_kind(3); }
            if (esc == 'n') c = '\n';
            else if (esc == 'r') c = '\r';
            else if (esc == 't') c = '\t';
            else if (esc == 'b') c = '\b';
            else if (esc == 'f') c = '\f';
            else if (esc == 'u') {
                unsigned int code = 0;
                for (int k = 0; k < 4 && **p; k++) {
                    char h = *(*p)++;
                    code <<= 4;
                    if (h >= '0' && h <= '9') code |= (unsigned int)(h - '0');
                    else if (h >= 'a' && h <= 'f') code |= (unsigned int)(h - 'a' + 10);
                    else if (h >= 'A' && h <= 'F') code |= (unsigned int)(h - 'A' + 10);
                }
                c = (unsigned char)(code < 128 ? code : '?');
            } else {
                c = (unsigned char)esc;
            }
        }
        if (len + 2 >= cap) { cap *= 2; out = (char*)realloc(out, cap); }
        out[len++] = (char)c;
    }
    if (**p != '"') {
        free(out);
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Invalid JSON: unterminated string.", line);
        eze_raise_kind(3);
    }
    (*p)++;
    out[len] = '\0';
    return out;
}

static EzeVal* json_val(const char **p, int line) {
    json_ws(p);
    char c = **p;
    if (c == '{') {
        (*p)++;
        EzeVal *obj = eze_obj_new();
        json_ws(p);
        if (**p == '}') { (*p)++; return obj; }
        while (1) {
            json_ws(p);
            char *key = json_str(p, line);
            json_ws(p);
            if (**p != ':') { free(key); snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Invalid JSON: expected ':'.", line); eze_raise_kind(3); }
            (*p)++;
            EzeVal *val = json_val(p, line);
            eze_obj_set(obj, key, val, "json", line);
            free(key);
            json_ws(p);
            if (**p == ',') { (*p)++; continue; }
            if (**p == '}') { (*p)++; return obj; }
            snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Invalid JSON object.", line);
            eze_raise_kind(3);
        }
    }
    if (c == '[') {
        (*p)++;
        EzeVal *arr = eze_list_new();
        json_ws(p);
        if (**p == ']') { (*p)++; return arr; }
        while (1) {
            EzeVal *item = json_val(p, line);
            eze_list_push(arr, item, "json", line);
            json_ws(p);
            if (**p == ',') { (*p)++; continue; }
            if (**p == ']') { (*p)++; return arr; }
            snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Invalid JSON array.", line);
            eze_raise_kind(3);
        }
    }
    if (c == '"') {
        char *s = json_str(p, line);
        EzeVal *v = eze_text(s);
        free(s);
        return v;
    }
    if (strncmp(*p, "true", 4) == 0) { *p += 4; return eze_text("true"); }
    if (strncmp(*p, "false", 5) == 0) { *p += 5; return eze_text("false"); }
    if (strncmp(*p, "null", 4) == 0) { *p += 4; return eze_none(); }
    if (c == '-' || isdigit((unsigned char)c)) {
        const char *start = *p;
        int is_float = 0;
        if (**p == '-') (*p)++;
        while (isdigit((unsigned char)**p) || **p == '.' || **p == 'e' || **p == 'E' || **p == '+' || (**p == '-' && *p > start)) {
            if (**p == '.' || **p == 'e' || **p == 'E') is_float = 1;
            (*p)++;
        }
        size_t len = (size_t)(*p - start);
        char *num_s = (char*)malloc(len + 1);
        memcpy(num_s, start, len);
        num_s[len] = '\0';
        EzeVal *v = is_float ? eze_float(strtod(num_s, NULL)) : eze_int(strtoll(num_s, NULL, 10));
        free(num_s);
        return v;
    }
    snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Invalid JSON value.", line);
    eze_raise_kind(3);
    return eze_none();
}

static EzeVal* eze_parse_json(EzeVal *src, int line) {
    if (src->type != VAL_TEXT) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Input must be text to parse JSON.", line);
        eze_raise_kind(3);
    }
    const char *p = src->text;
    EzeVal *v = json_val(&p, line);
    json_ws(&p);
    if (*p != '\0') {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Trailing characters in JSON.", line);
        eze_raise_kind(3);
    }
    return v;
}

typedef enum { GUI_LABEL, GUI_INPUT, GUI_BUTTON, GUI_CANVAS } GuiKind;
typedef struct {
    GuiKind kind;
    char *id;
    char *text;
    int w;
    int h;
    EzeVal* (*cb)(EzeEnv*);
} GuiWidget;

typedef struct { char *kind; long long x; long long y; } GuiSprite;

static char g_gui_title[256] = "EZE App";
static int g_gui_w = 440, g_gui_h = 520;
static GuiWidget g_widgets[128];
static int g_widget_cnt = 0;
static GuiSprite g_sprites[512];
static int g_sprite_cnt = 0;
static EzeVal* (*g_tick_fn)(EzeEnv*) = NULL;

static void eze_gui_clear_canvas(void) {
    for (int i = 0; i < g_sprite_cnt; i++) free(g_sprites[i].kind);
    g_sprite_cnt = 0;
}

static void eze_gui_open(EzeVal *title_v, long long w, long long h) {
    char *ts = eze_to_str(title_v);
    snprintf(g_gui_title, sizeof(g_gui_title), "%s", ts);
    free(ts);
    g_gui_w = w >= 200 ? (int)w : 440;
    g_gui_h = h >= 150 ? (int)h : 520;
    for (int i = 0; i < g_widget_cnt; i++) {
        free(g_widgets[i].id);
        free(g_widgets[i].text);
    }
    g_widget_cnt = 0;
    eze_gui_clear_canvas();
    g_gui_labels = eze_obj_new();
    g_tick_fn = NULL;
}

static void eze_gui_add_label(const char *id, EzeVal *txt_v) {
    char *s = eze_to_str(txt_v);
    if (!g_gui_labels) g_gui_labels = eze_obj_new();
    eze_obj_set(g_gui_labels, id, eze_text(s), "gui", 0);
    if (g_widget_cnt < 128) {
        g_widgets[g_widget_cnt].kind = GUI_LABEL;
        g_widgets[g_widget_cnt].id = eze_strdup(id);
        g_widgets[g_widget_cnt].text = eze_strdup(s);
        g_widgets[g_widget_cnt].cb = NULL;
        g_widget_cnt++;
    }
    free(s);
}

static void eze_gui_set_label(const char *id, EzeVal *txt_v) {
    char *s = eze_to_str(txt_v);
    if (!g_gui_labels) g_gui_labels = eze_obj_new();
    eze_obj_set(g_gui_labels, id, eze_text(s), "gui", 0);
    free(s);
}

static void eze_gui_add_input(EzeEnv *env, const char *var, EzeVal *ph_v) {
    char *ph = eze_to_str(ph_v);
    if (!eze_env_has(env, var)) eze_env_set(env, var, eze_text(""));
    if (g_widget_cnt < 128) {
        g_widgets[g_widget_cnt].kind = GUI_INPUT;
        g_widgets[g_widget_cnt].id = eze_strdup(var);
        g_widgets[g_widget_cnt].text = eze_strdup(ph);
        g_widgets[g_widget_cnt].cb = NULL;
        g_widget_cnt++;
    }
    free(ph);
}

static void eze_gui_add_button(EzeVal *lbl_v, EzeVal* (*cb)(EzeEnv*)) {
    char *s = eze_to_str(lbl_v);
    if (g_widget_cnt < 128) {
        g_widgets[g_widget_cnt].kind = GUI_BUTTON;
        g_widgets[g_widget_cnt].id = eze_strdup("");
        g_widgets[g_widget_cnt].text = eze_strdup(s);
        g_widgets[g_widget_cnt].cb = cb;
        g_widget_cnt++;
    }
    free(s);
}

static void eze_gui_add_canvas(const char *id, long long w, long long h) {
    if (g_widget_cnt < 128) {
        g_widgets[g_widget_cnt].kind = GUI_CANVAS;
        g_widgets[g_widget_cnt].id = eze_strdup(id);
        g_widgets[g_widget_cnt].text = eze_strdup("");
        g_widgets[g_widget_cnt].w = w >= 100 ? (int)w : 420;
        g_widgets[g_widget_cnt].h = h >= 100 ? (int)h : 320;
        g_widgets[g_widget_cnt].cb = NULL;
        g_widget_cnt++;
    }
}

static void eze_gui_draw(const char *kind, EzeVal *xv, EzeVal *yv, int line) {
    if (!eze_is_num(xv) || !eze_is_num(yv)) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Coordinates must be numbers.", line);
        eze_raise_kind(2);
    }
    if (g_sprite_cnt < 512) {
        g_sprites[g_sprite_cnt].kind = eze_strdup(kind);
        g_sprites[g_sprite_cnt].x = (long long)eze_as_d(xv);
        g_sprites[g_sprite_cnt].y = (long long)eze_as_d(yv);
        g_sprite_cnt++;
    }
}

static void eze_popup(int is_err, EzeVal *msg_v) {
    char *msg = eze_to_str(msg_v);
#ifdef _WIN32
    MessageBoxA(NULL, msg, "EZE", is_err ? MB_ICONERROR : MB_ICONINFORMATION);
#else
    char cmd[2048];
    snprintf(cmd, sizeof(cmd), "zenity %s --title=\"EZE\" --text=\"%s\" >/dev/null 2>&1",
        is_err ? "--error" : "--info", msg);
    int rc = system(cmd); (void)rc;
#endif
    free(msg);
}

static EzeVal* eze_popup_ask(EzeVal *prompt_v) {
    char *pr = eze_to_str(prompt_v);
#ifdef _WIN32
    printf("%s ", pr); fflush(stdout);
    free(pr);
    return eze_ask();
#else
    char cmd[2048];
    snprintf(cmd, sizeof(cmd), "zenity --entry --title=\"EZE\" --text=\"%s\" 2>/dev/null", pr);
    free(pr);
    FILE *fp = EZE_POPEN(cmd, "r");
    if (!fp) return eze_text("");
    char buf[4096]; size_t n = fread(buf, 1, sizeof(buf) - 1, fp);
    EZE_PCLOSE(fp);
    buf[n] = '\0';
    while (n > 0 && (buf[n-1]=='\n'||buf[n-1]=='\r'||buf[n-1]==' ')) buf[--n] = '\0';
    return eze_parse_input(buf);
#endif
}

static void sb_add_html_esc(EzeStrBuf *sb, const char *s) {
    for (size_t i = 0; s[i]; i++) {
        if (s[i] == '&') sb_add(sb, "&amp;");
        else if (s[i] == '<') sb_add(sb, "&lt;");
        else if (s[i] == '>') sb_add(sb, "&gt;");
        else if (s[i] == '"') sb_add(sb, "&quot;");
        else sb_add_n(sb, &s[i], 1);
    }
}

static char* eze_gui_state_json(const char *err_msg) {
    EzeStrBuf sb; sb_init(&sb);
    sb_add(&sb, "{\"labels\": ");
    if (g_gui_labels) eze_write_json(g_gui_labels, &sb);
    else sb_add(&sb, "{}");
    sb_add(&sb, ", \"sprites\": [");
    for (int i = 0; i < g_sprite_cnt; i++) {
        char buf[128];
        if (i > 0) sb_add(&sb, ", ");
        sb_add(&sb, "{\"kind\": ");
        sb_add_json_str(&sb, g_sprites[i].kind);
        snprintf(buf, sizeof(buf), ", \"x\": %lld, \"y\": %lld}", g_sprites[i].x, g_sprites[i].y);
        sb_add(&sb, buf);
    }
    sb_add(&sb, "]");
    if (err_msg && err_msg[0]) {
        sb_add(&sb, ", \"error\": ");
        sb_add_json_str(&sb, err_msg);
    }
    sb_add(&sb, "}");
    return sb.data;
}

static char* eze_gui_render_html(EzeEnv *env) {
    EzeStrBuf sb; sb_init(&sb);
    sb_add(&sb, "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>");
    sb_add_html_esc(&sb, g_gui_title);
    sb_add(&sb, "</title><style>"
        "*{box-sizing:border-box;margin:0;padding:0;}"
        "body{font-family:system-ui,-apple-system,sans-serif;background:#0b1120;color:#f8fafc;padding:20px;display:flex;justify-content:center;align-items:flex-start;min-height:100vh;}"
        ".app{width:100%;max-width:480px;background:#1e293b;border:1px solid #334155;border-radius:16px;padding:20px;box-shadow:0 20px 40px rgba(0,0,0,0.45);display:flex;flex-direction:column;gap:12px;}"
        ".title{font-size:20px;font-weight:700;color:#38bdf8;text-align:center;}"
        ".eze-lbl{font-size:15px;font-weight:600;color:#e2e8f0;background:#0f172a;padding:10px 14px;border-radius:10px;border:1px solid #334155;text-align:center;word-break:break-word;}"
        ".eze-inp{width:100%;padding:11px 14px;border-radius:10px;border:1px solid #475569;background:#0f172a;color:#fff;font-size:15px;outline:none;}"
        ".eze-inp:focus{border-color:#38bdf8;}"
        ".eze-btn-row{display:flex;gap:10px;width:100%;}"
        ".eze-btn{flex:1;padding:12px;border:none;border-radius:10px;background:linear-gradient(135deg,#0284c7,#2563eb);color:#fff;font-size:15px;font-weight:700;cursor:pointer;user-select:none;}"
        ".eze-btn:hover{opacity:0.92;} .eze-btn:active{transform:scale(0.97);}"
        "canvas{width:100%;border-radius:12px;border:2px solid #334155;background:#020617;display:block;}"
        ".hint{font-size:12px;color:#94a3b8;text-align:center;}"
        "</style></head><body><div class=\"app\"><div class=\"title\">");
    sb_add_html_esc(&sb, g_gui_title);
    sb_add(&sb, "</div>");

    int in_row = 0;
    for (int i = 0; i < g_widget_cnt; i++) {
        if (g_widgets[i].kind == GUI_BUTTON) {
            if (!in_row) { sb_add(&sb, "<div class=\"eze-btn-row\">"); in_row = 1; }
            char idx_s[32]; snprintf(idx_s, sizeof(idx_s), "%d", i);
            sb_add(&sb, "<button class=\"eze-btn\"");
            if (strstr(g_widgets[i].text, "Left") || strstr(g_widgets[i].text, "left")) sb_add(&sb, " data-dir=\"left\"");
            else if (strstr(g_widgets[i].text, "Right") || strstr(g_widgets[i].text, "right")) sb_add(&sb, " data-dir=\"right\"");
            sb_add(&sb, " onclick=\"clickBtn("); sb_add(&sb, idx_s); sb_add(&sb, ")\">");
            sb_add_html_esc(&sb, g_widgets[i].text);
            sb_add(&sb, "</button>");
        } else {
            if (in_row) { sb_add(&sb, "</div>"); in_row = 0; }
            if (g_widgets[i].kind == GUI_LABEL) {
                sb_add(&sb, "<div class=\"eze-lbl\" id=\"lbl_");
                sb_add_html_esc(&sb, g_widgets[i].id);
                sb_add(&sb, "\">");
                if (g_gui_labels) {
                    char *lt = eze_to_str(eze_prop_val(g_gui_labels, g_widgets[i].id, 0));
                    sb_add_html_esc(&sb, lt);
                    free(lt);
                }
                sb_add(&sb, "</div>");
            } else if (g_widgets[i].kind == GUI_INPUT) {
                sb_add(&sb, "<input class=\"eze-inp\" data-var=\"");
                sb_add_html_esc(&sb, g_widgets[i].id);
                sb_add(&sb, "\" value=\"");
                if (eze_env_has(env, g_widgets[i].id)) {
                    char *iv = eze_to_str(eze_env_get(env, g_widgets[i].id, 0));
                    sb_add_html_esc(&sb, iv);
                    free(iv);
                }
                sb_add(&sb, "\" placeholder=\"");
                sb_add_html_esc(&sb, g_widgets[i].text);
                sb_add(&sb, "\" />");
            } else if (g_widgets[i].kind == GUI_CANVAS) {
                char wh[128]; snprintf(wh, sizeof(wh), "\" width=\"%d\" height=\"%d\"></canvas>", g_widgets[i].w, g_widgets[i].h);
                sb_add(&sb, "<canvas id=\"eze_canvas\" data-id=\"");
                sb_add_html_esc(&sb, g_widgets[i].id);
                sb_add(&sb, wh);
            }
        }
    }
    if (in_row) sb_add(&sb, "</div>");

    sb_add(&sb, "<div class=\"hint\">Tip: Use Left / Right buttons or Keyboard Arrow Keys</div></div><script>"
        "const HAS_TICK=");
    sb_add(&sb, g_tick_fn ? "true" : "false");
    sb_add(&sb, ";let busy=false;"
        "function drawSprites(sprites){const cv=document.getElementById('eze_canvas');if(!cv)return;const ctx=cv.getContext('2d');"
        "const grad=ctx.createLinearGradient(0,0,0,cv.height);grad.addColorStop(0,'#020617');grad.addColorStop(1,'#0f172a');ctx.fillStyle=grad;ctx.fillRect(0,0,cv.width,cv.height);"
        "ctx.fillStyle='rgba(255,255,255,0.22)';for(let i=0;i<24;i++)ctx.fillRect((i*73)%cv.width,(i*47)%cv.height,2,2);"
        "for(const sp of sprites){if(sp.kind==='hero'){ctx.save();ctx.translate(sp.x,sp.y);ctx.fillStyle='#38bdf8';ctx.beginPath();ctx.arc(0,0,18,0,Math.PI*2);ctx.fill();"
        "ctx.fillStyle='#0284c7';ctx.fillRect(-14,10,8,10);ctx.fillRect(6,10,8,10);ctx.fillStyle='#0f172a';ctx.beginPath();ctx.roundRect(-12,-8,24,12,6);ctx.fill();"
        "ctx.fillStyle='#fef08a';ctx.beginPath();ctx.arc(-5,-2,3,0,Math.PI*2);ctx.arc(5,-2,3,0,Math.PI*2);ctx.fill();ctx.restore();}"
        "else if(sp.kind==='star'){ctx.save();ctx.translate(sp.x,sp.y);ctx.fillStyle='#fbbf24';ctx.beginPath();"
        "for(let i=0;i<5;i++){const a1=(i*2*Math.PI)/5-Math.PI/2,a2=a1+Math.PI/5;ctx.lineTo(Math.cos(a1)*14,Math.sin(a1)*14);ctx.lineTo(Math.cos(a2)*6,Math.sin(a2)*6);}"
        "ctx.closePath();ctx.fill();ctx.restore();}"
        "else if(sp.kind==='bomb'){ctx.save();ctx.translate(sp.x,sp.y);ctx.fillStyle='#ef4444';ctx.beginPath();ctx.arc(0,0,12,0,Math.PI*2);ctx.fill();"
        "ctx.fillStyle='#fca5a5';ctx.beginPath();ctx.arc(-4,-4,3.5,0,Math.PI*2);ctx.fill();ctx.strokeStyle='#fbbf24';ctx.lineWidth=2;ctx.beginPath();ctx.moveTo(0,-12);ctx.lineTo(5,-18);ctx.stroke();ctx.restore();}}}"
        "function applyState(out){if(out.labels){for(const[k,v]of Object.entries(out.labels)){const el=document.getElementById('lbl_'+k);if(el)el.textContent=v;}}"
        "if(out.sprites)drawSprites(out.sprites);if(out.error)alert(out.error);}"
        "async function clickBtn(idx){const data={};document.querySelectorAll('input[data-var]').forEach(el=>{data[el.dataset.var]=el.value;});"
        "const res=await fetch('/click/'+idx,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(data)});applyState(await res.json());}"
        "document.addEventListener('keydown',(e)=>{if(e.key==='ArrowLeft'||e.key==='a'||e.key==='A'){const b=document.querySelector('button[data-dir=\"left\"]');if(b)b.click();}"
        "else if(e.key==='ArrowRight'||e.key==='d'||e.key==='D'){const b=document.querySelector('button[data-dir=\"right\"]');if(b)b.click();}});"
        "drawSprites(");
    char *init_st = eze_gui_state_json(NULL);
    sb_add(&sb, init_st);
    free(init_st);
    sb_add(&sb, ".sprites);if(HAS_TICK){setInterval(async()=>{if(busy)return;busy=true;try{const res=await fetch('/tick',{method:'POST'});applyState(await res.json());}catch(_){}busy=false;},60);}"
        "window.addEventListener('beforeunload',()=>{navigator.sendBeacon('/quit');});</script></body></html>");
    return sb.data;
}

static int eze_gui_read_http(int cli, char **out_first, char **out_body) {
    size_t cap = 8192, len = 0;
    char *raw = (char*)malloc(cap);
    size_t hend = 0;
    while (len < 1048576) {
        fd_set fds; struct timeval tv = {0, 800000};
        FD_ZERO(&fds); FD_SET(cli, &fds);
        if (select(cli + 1, &fds, NULL, NULL, &tv) <= 0) break;
        if (len + 4096 >= cap) { cap *= 2; raw = (char*)realloc(raw, cap); }
        int n = (int)recv(cli, raw + len, 4096, 0);
        if (n <= 0) break;
        len += (size_t)n;
        raw[len] = '\0';
        char *sep = strstr(raw, "\r\n\r\n");
        if (sep) { hend = (size_t)(sep - raw) + 4; break; }
    }
    if (!hend) { free(raw); return 0; }
    size_t clen = 0;
    for (size_t i = 0; i < hend; i++) {
        if (i == 0 || raw[i - 1] == '\n') {
            if (strncmp(raw + i, "Content-Length:", 15) == 0 || strncmp(raw + i, "content-length:", 15) == 0) {
                clen = (size_t)strtoul(raw + i + 15, NULL, 10);
            }
        }
    }
    while (len < hend + clen) {
        fd_set fds; struct timeval tv = {0, 800000};
        FD_ZERO(&fds); FD_SET(cli, &fds);
        if (select(cli + 1, &fds, NULL, NULL, &tv) <= 0) break;
        if (len + 4096 >= cap) { cap *= 2; raw = (char*)realloc(raw, cap); }
        int n = (int)recv(cli, raw + len, 4096, 0);
        if (n <= 0) break;
        len += (size_t)n;
        raw[len] = '\0';
    }
    char *nl = strchr(raw, '\r');
    size_t flen = nl ? (size_t)(nl - raw) : hend;
    *out_first = (char*)malloc(flen + 1);
    memcpy(*out_first, raw, flen);
    (*out_first)[flen] = '\0';
    size_t blen = len > hend ? (len - hend) : 0;
    *out_body = (char*)malloc(blen + 1);
    if (blen > 0) memcpy(*out_body, raw + hend, blen);
    (*out_body)[blen] = '\0';
    free(raw);
    return 1;
}

static void eze_gui_launch_browser(const char *url, int w, int h) {
#ifdef _WIN32
    char arg[1024];
    snprintf(arg, sizeof(arg), "--app=%s --window-size=%d,%d --new-window", url, w, h);
    if ((intptr_t)ShellExecuteA(NULL, "open", "msedge.exe", arg, NULL, SW_SHOWNORMAL) <= 32) {
        if ((intptr_t)ShellExecuteA(NULL, "open", "chrome.exe", arg, NULL, SW_SHOWNORMAL) <= 32) {
            ShellExecuteA(NULL, "open", url, NULL, NULL, SW_SHOWNORMAL);
        }
    }
#else
    const char *browsers[] = {"brave-browser", "google-chrome", "chromium", "chromium-browser", "opera", NULL};
    int launched = 0;
    for (int i = 0; browsers[i]; i++) {
        char chk[256];
        snprintf(chk, sizeof(chk), "command -v %s >/dev/null 2>&1", browsers[i]);
        if (system(chk) == 0) {
            char cmd[1024];
            snprintf(cmd, sizeof(cmd), "%s --app=\"%s\" --window-size=%d,%d --new-window >/dev/null 2>&1 &", browsers[i], url, w, h);
            int rc = system(cmd); (void)rc;
            launched = 1;
            break;
        }
    }
    if (!launched) {
        char cmd[1024];
        snprintf(cmd, sizeof(cmd), "xdg-open \"%s\" >/dev/null 2>&1 &", url);
        int rc = system(cmd); (void)rc;
    }
#endif
}

static void eze_gui_show(EzeEnv *g_env, int line) {
    if (g_tick_fn) {
        int pj = eze_jmp_depth, pr = gc_root_cnt;
        if (eze_jmp_depth < 64 && setjmp(eze_jmp_stack[eze_jmp_depth++]) == 0) {
            g_tick_fn(g_env);
        }
        eze_jmp_depth = pj; gc_root_cnt = pr;
    }
    int srv = (int)socket(AF_INET, SOCK_STREAM, 0);
    int opt = 1; setsockopt(srv, SOL_SOCKET, SO_REUSEADDR, (const char*)&opt, sizeof(opt));
    struct sockaddr_in addr; memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET; addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK); addr.sin_port = 0;
    if (bind(srv, (struct sockaddr*)&addr, sizeof(addr)) < 0 || listen(srv, 16) < 0) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Cannot start GUI window.", line);
        eze_raise_kind(3);
    }
    socklen_t alen = sizeof(addr);
    getsockname(srv, (struct sockaddr*)&addr, &alen);
    int port = ntohs(addr.sin_port);
    char url[128]; snprintf(url, sizeof(url), "http://127.0.0.1:%d", port);
    printf("EZE GUI Window launched at %s\n", url); fflush(stdout);
    eze_gui_launch_browser(url, g_gui_w, g_gui_h);

    while (1) {
        int cli = (int)accept(srv, NULL, NULL);
        if (cli < 0) continue;
        char *first = NULL, *body = NULL;
        if (!eze_gui_read_http(cli, &first, &body)) { close_sock(cli); continue; }

        if (strncmp(first, "POST /quit", 10) == 0) {
            const char *ok = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
            send(cli, ok, (int)strlen(ok), 0);
            free(first); free(body); close_sock(cli);
            break;
        } else if (strncmp(first, "POST /tick", 10) == 0) {
            const char *err_p = NULL;
            if (g_tick_fn) {
                int pj = eze_jmp_depth, pr = gc_root_cnt;
                if (eze_jmp_depth < 64 && setjmp(eze_jmp_stack[eze_jmp_depth++]) == 0) {
                    g_tick_fn(g_env);
                    eze_jmp_depth = pj;
                } else {
                    eze_jmp_depth = pj; gc_root_cnt = pr;
                    err_p = eze_last_err;
                }
            }
            char *json = eze_gui_state_json(err_p);
            char *resp = (char*)malloc(strlen(json) + 256);
            sprintf(resp, "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n%s", strlen(json), json);
            send(cli, resp, (int)strlen(resp), 0);
            free(json); free(resp);
        } else if (strncmp(first, "POST /click/", 12) == 0) {
            int idx = atoi(first + 12);
            const char *err_p = NULL;
            if (body && body[0] == '{') {
                int pj = eze_jmp_depth, pr = gc_root_cnt;
                if (eze_jmp_depth < 64 && setjmp(eze_jmp_stack[eze_jmp_depth++]) == 0) {
                    const char *jp = body;
                    EzeVal *inp_obj = json_val(&jp, line);
                    if (inp_obj->type == VAL_OBJ) {
                        for (int i = 0; i < inp_obj->obj->len; i++) {
                            EzeVal *iv = inp_obj->obj->entries[i].val;
                            if (iv->type == VAL_TEXT) iv = eze_parse_input(iv->text);
                            eze_env_set(g_env, inp_obj->obj->entries[i].key, iv);
                        }
                    }
                    eze_jmp_depth = pj;
                } else { eze_jmp_depth = pj; gc_root_cnt = pr; }
            }
            if (idx >= 0 && idx < g_widget_cnt && g_widgets[idx].kind == GUI_BUTTON && g_widgets[idx].cb) {
                int pj = eze_jmp_depth, pr = gc_root_cnt;
                if (eze_jmp_depth < 64 && setjmp(eze_jmp_stack[eze_jmp_depth++]) == 0) {
                    g_widgets[idx].cb(g_env);
                    eze_jmp_depth = pj;
                } else {
                    eze_jmp_depth = pj; gc_root_cnt = pr;
                    err_p = eze_last_err;
                }
            }
            char *json = eze_gui_state_json(err_p);
            char *resp = (char*)malloc(strlen(json) + 256);
            sprintf(resp, "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n%s", strlen(json), json);
            send(cli, resp, (int)strlen(resp), 0);
            free(json); free(resp);
        } else {
            char *html = eze_gui_render_html(g_env);
            char *resp = (char*)malloc(strlen(html) + 256);
            sprintf(resp, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n%s", strlen(html), html);
            send(cli, resp, (int)strlen(resp), 0);
            free(html); free(resp);
        }
        free(first); free(body);
        close_sock(cli);
        eze_gc_maybe();
    }
    close_sock(srv);
}

static void eze_send_http(int cli, const char *body_text) {
    size_t blen = strlen(body_text);
    char *html;
    if (strncmp(body_text, "<!DOCTYPE", 9) == 0 || strncmp(body_text, "<html", 5) == 0) {
        html = eze_strdup(body_text);
    } else {
        html = (char*)malloc(blen + 512);
        sprintf(html,
            "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>EZE Web Server</title></head>"
            "<body style=\"font-family:sans-serif;text-align:center;margin-top:80px;background:#0f172a;color:#f8fafc;\">"
            "<h1 style=\"color:#38bdf8;\">%s</h1>"
            "<p style=\"color:#94a3b8;\">Powered by EZE Native Web Server</p>"
            "</body></html>", body_text);
    }
    size_t hlen = strlen(html);
    char *resp = (char*)malloc(hlen + 256);
    sprintf(resp,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n%s",
        hlen, html);
    send(cli, resp, (int)strlen(resp), 0);
    free(html);
    free(resp);
}

static int eze_bind_server(long long port, int line) {
    if (port < 1 || port > 65535) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Invalid port number.", line);
        eze_raise_kind(4);
    }
    int srv = (int)socket(AF_INET, SOCK_STREAM, 0);
    int opt = 1;
    setsockopt(srv, SOL_SOCKET, SO_REUSEADDR, (const char*)&opt, sizeof(opt));
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = htons((uint16_t)port);
    if (bind(srv, (struct sockaddr*)&addr, sizeof(addr)) < 0 || listen(srv, 16) < 0) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Cannot start server on port %lld.", line, port);
        eze_raise_kind(4);
    }
    printf("EZE Web Server running at http://127.0.0.1:%lld (Press Ctrl+C to stop)\n", port);
    fflush(stdout);
    return srv;
}

static void eze_serve_static(EzeVal *port_v, EzeVal *msg_v, int line) {
    long long port = port_v->type == VAL_INT ? port_v->num : -1;
    int srv = eze_bind_server(port, line);
    char *msg = eze_to_str(msg_v);
    while (1) {
        int cli = (int)accept(srv, NULL, NULL);
        if (cli < 0) continue;
        char req[2048];
        int n = (int)recv(cli, req, sizeof(req) - 1, 0);
        if (n > 0) {
            req[n] = '\0';
            if (strncmp(req, "GET /favicon.ico", 16) == 0) {
                const char *nf = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                send(cli, nf, (int)strlen(nf), 0);
                close_sock(cli);
                continue;
            }
        }
        eze_send_http(cli, msg);
        close_sock(cli);
    }
}

static void eze_serve_fn(EzeVal *port_v, EzeEnv *g_env, EzeVal* (*handler)(EzeEnv*), int line) {
    long long port = port_v->type == VAL_INT ? port_v->num : -1;
    int srv = eze_bind_server(port, line);
    while (1) {
        int cli = (int)accept(srv, NULL, NULL);
        if (cli < 0) continue;
        char req[2048];
        int n = (int)recv(cli, req, sizeof(req) - 1, 0);
        if (n > 0) {
            req[n] = '\0';
            if (strncmp(req, "GET /favicon.ico", 16) == 0) {
                const char *nf = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                send(cli, nf, (int)strlen(nf), 0);
                close_sock(cli);
                continue;
            }
        }
        EzeVal *res = handler(g_env);
        char *body = eze_to_str(res);
        eze_send_http(cli, body);
        free(body);
        close_sock(cli);
        eze_gc_maybe();
    }
}

static void eze_serialize(EzeVal *v, FILE *f) {
    if (v->type == VAL_NONE) fprintf(f, "N\n");
    else if (v->type == VAL_INT) fprintf(f, "I %lld\n", v->num);
    else if (v->type == VAL_FLOAT) fprintf(f, "F %g\n", v->fnum);
    else if (v->type == VAL_TEXT) {
        fprintf(f, "T ");
        for (size_t i = 0; v->text[i]; i++) {
            if (v->text[i] == '\n') fputs("\\n", f);
            else if (v->text[i] == '\\') fputs("\\\\", f);
            else fputc(v->text[i], f);
        }
        fputc('\n', f);
    } else if (v->type == VAL_LIST) {
        fprintf(f, "L %d\n", v->list->len);
        for (int i = 0; i < v->list->len; i++) eze_serialize(v->list->items[i], f);
    } else if (v->type == VAL_OBJ) {
        fprintf(f, "O %d\n", v->obj->len);
        for (int i = 0; i < v->obj->len; i++) {
            fprintf(f, "%s\n", v->obj->entries[i].key);
            eze_serialize(v->obj->entries[i].val, f);
        }
    }
}

static int eze_read_line(FILE *f, char *buf, size_t sz) {
    if (!fgets(buf, (int)sz, f)) return 0;
    size_t n = strlen(buf);
    while (n > 0 && (buf[n-1] == '\n' || buf[n-1] == '\r')) buf[--n] = '\0';
    return 1;
}

static EzeVal* eze_deserialize(FILE *f, int line) {
    char buf[4096];
    if (!eze_read_line(f, buf, sizeof(buf))) {
        snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Corrupted EZE data file.", line);
        eze_raise_kind(1);
    }
    if (strcmp(buf, "N") == 0) return eze_none();
    if (strncmp(buf, "I ", 2) == 0) return eze_int(strtoll(buf + 2, NULL, 10));
    if (strncmp(buf, "F ", 2) == 0) return eze_float(strtod(buf + 2, NULL));
    if (strncmp(buf, "T ", 2) == 0) {
        char *src = buf + 2;
        char *dst = (char*)malloc(strlen(src) + 1);
        size_t j = 0;
        for (size_t i = 0; src[i]; i++) {
            if (src[i] == '\\' && src[i + 1]) {
                i++;
                dst[j++] = (src[i] == 'n') ? '\n' : src[i];
            } else {
                dst[j++] = src[i];
            }
        }
        dst[j] = '\0';
        EzeVal *v = eze_text(dst);
        free(dst);
        return v;
    }
    if (strncmp(buf, "L ", 2) == 0) {
        int count = atoi(buf + 2);
        EzeVal *lst = eze_list_new();
        for (int i = 0; i < count; i++) eze_list_push(lst, eze_deserialize(f, line), "file", line);
        return lst;
    }
    if (strncmp(buf, "O ", 2) == 0) {
        int count = atoi(buf + 2);
        EzeVal *obj = eze_obj_new();
        char key[1024];
        for (int i = 0; i < count; i++) {
            if (!eze_read_line(f, key, sizeof(key))) {
                snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Corrupted object in file.", line);
                eze_raise_kind(1);
            }
            eze_obj_set(obj, key, eze_deserialize(f, line), "file", line);
        }
        return obj;
    }
    snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Unknown data tag in file.", line);
    eze_raise_kind(1);
    return eze_none();
}

static void eze_save(EzeVal *v, const char *fname, int line) {
    char path[1024]; snprintf(path, sizeof(path), "%s.txt", fname);
    FILE *f = fopen(path, "w");
    if (!f) { snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] Cannot write file '%s'.", line, path); eze_raise_kind(1); }
    if (v->type == VAL_LIST || v->type == VAL_OBJ) {
        fprintf(f, "@EZE_DATA\n");
        eze_serialize(v, f);
    } else {
        char *s = eze_to_str(v); fputs(s, f); free(s);
    }
    fclose(f);
}

static EzeVal* eze_load(const char *fname, int line) {
    char path[1024]; snprintf(path, sizeof(path), "%s.txt", fname);
    FILE *f = fopen(path, "r");
    if (!f) { snprintf(eze_last_err, sizeof(eze_last_err), "[Line %d] File '%s' not found.", line, path); eze_raise_kind(1); }
    char head[64];
    if (eze_read_line(f, head, sizeof(head)) && strcmp(head, "@EZE_DATA") == 0) {
        EzeVal *res = eze_deserialize(f, line);
        fclose(f);
        return res;
    }
    rewind(f);
    char buf[4096]; size_t n = fread(buf, 1, sizeof(buf) - 1, f); fclose(f); buf[n] = '\0';
    while (n > 0 && (buf[n-1]=='\n'||buf[n-1]=='\r'||buf[n-1]==' '||buf[n-1]=='\t')) buf[--n] = '\0';
    return eze_parse_input(buf);
}
"#;

struct FnDef {
    c_name: String,
    params: Vec<String>,
    body: Vec<Stmt>,
    owner_mod: Option<String>,
}

struct Compiler {
    out: String,
    tmp_id: usize,
    global_funcs: HashMap<String, (String, usize)>,
    mod_funcs: HashMap<(String, String), (String, usize)>,
    current_mod: Option<String>,
    in_function: bool,
}

impl Compiler {
    fn new() -> Self {
        Self {
            out: String::from(C_RUNTIME),
            tmp_id: 0,
            global_funcs: HashMap::new(),
            mod_funcs: HashMap::new(),
            current_mod: None,
            in_function: false,
        }
    }

    fn next_id(&mut self) -> usize {
        self.tmp_id += 1;
        self.tmp_id
    }

    fn c_escape(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                _ => out.push(c),
            }
        }
        out
    }

    fn collect_program(
        path: &Path,
        owner_mod: Option<String>,
        loaded: &mut HashSet<PathBuf>,
    ) -> Result<(Vec<FnDef>, Vec<(Option<String>, Stmt)>), String> {
        let abs = fs::canonicalize(path)
            .map_err(|_| format!("File '{}' not found.", path.display()))?;
        let base_dir = abs.parent().unwrap_or_else(|| Path::new("."));
        let code = fs::read_to_string(&abs).map_err(|e| e.to_string())?;
        let sentences = tokenize(&code)?;
        let (ast, _) = parse_block(&sentences, 0, &[])?;

        let mut defs = Vec::new();
        let mut stmts = Vec::new();

        for stmt in ast {
            if let Stmt::Simple { ref tokens, line } = stmt {
                if tokens.len() == 2 && !tokens[0].is_quoted && tokens[0].value.eq_ignore_ascii_case("use") {
                    let mod_name = tokens[1].value.clone();
                    let mod_path = base_dir.join(format!("{}.eze", mod_name));
                    let mod_abs = fs::canonicalize(&mod_path).map_err(|_| {
                        format!("[Line {}] Module '{}.eze' not found.", line, mod_name)
                    })?;
                    if !loaded.contains(&mod_abs) {
                        loaded.insert(mod_abs.clone());
                        let (m_defs, m_stmts) =
                            Self::collect_program(&mod_abs, Some(mod_name), loaded)?;
                        defs.extend(m_defs);
                        stmts.extend(m_stmts);
                    }
                    continue;
                }
            }
            if let Stmt::Define {
                name, params, body, ..
            } = stmt
            {
                let c_name = match &owner_mod {
                    Some(m) => format!("eze_mod_{}__{}", m, name),
                    None => format!("eze_fn_{}", name),
                };
                defs.push(FnDef {
                    c_name,
                    params,
                    body,
                    owner_mod: owner_mod.clone(),
                });
            } else {
                stmts.push((owner_mod.clone(), stmt));
            }
        }
        Ok((defs, stmts))
    }

    fn strip_outer_group<'a>(tokens: &'a [Token], line: usize) -> Result<Option<&'a [Token]>, String> {
        if tokens.len() >= 2 && !tokens[0].is_quoted && tokens[0].value.eq_ignore_ascii_case("group") {
            let mut depth = 0i32;
            for (i, t) in tokens.iter().enumerate() {
                if !t.is_quoted && t.value.eq_ignore_ascii_case("group") {
                    depth += 1;
                } else if !t.is_quoted && t.value.eq_ignore_ascii_case("ungroup") {
                    depth -= 1;
                    if depth < 0 {
                        return Err(format!("[Line {}] Unexpected 'ungroup'.", line));
                    }
                    if depth == 0 {
                        if i == tokens.len() - 1 {
                            return Ok(Some(&tokens[1..tokens.len() - 1]));
                        }
                        return Ok(None);
                    }
                }
            }
            return Err(format!("[Line {}] Missing 'ungroup' for 'group'.", line));
        }
        Ok(None)
    }

    fn is_prev_op(tokens: &[Token], idx: usize) -> bool {
        if idx == 0 || tokens[idx - 1].is_quoted {
            return false;
        }
        let p = tokens[idx - 1].value.to_lowercase();
        if matches!(p.as_str(), "plus" | "minus" | "times") {
            return true;
        }
        idx >= 2
            && !tokens[idx - 2].is_quoted
            && tokens[idx - 2].value.eq_ignore_ascii_case("divided")
            && p == "by"
    }

    fn gen_expr(&self, tokens: &[Token], line: usize) -> Result<String, String> {
        if tokens.is_empty() {
            return Ok(String::from("eze_text(\"\")"));
        }
        if tokens.len() == 1 && tokens[0].is_quoted {
            return Ok(format!("eze_text(\"{}\")", Self::c_escape(&tokens[0].value)));
        }
        if !tokens[0].is_quoted && tokens[0].value.eq_ignore_ascii_case("text") && tokens.len() >= 2 {
            let joined: Vec<&str> = tokens[1..].iter().map(|t| t.value.as_str()).collect();
            return Ok(format!("eze_text(\"{}\")", Self::c_escape(&joined.join(" "))));
        }
        if let Some(inner) = Self::strip_outer_group(tokens, line)? {
            return self.gen_expr(inner, line);
        }

        let mut depth = 0i32;
        for i in (1..tokens.len()).rev() {
            if tokens[i].is_quoted {
                continue;
            }
            let w = tokens[i].value.to_lowercase();
            if w == "ungroup" {
                depth += 1;
                continue;
            }
            if w == "group" {
                depth -= 1;
                continue;
            }
            if depth == 0
                && matches!(w.as_str(), "plus" | "minus")
                && i + 1 < tokens.len()
                && !Self::is_prev_op(tokens, i)
            {
                let l = self.gen_expr(&tokens[..i], line)?;
                let r = self.gen_expr(&tokens[i + 1..], line)?;
                return Ok(match w.as_str() {
                    "plus" => format!("eze_add({}, {})", l, r),
                    "minus" => format!("eze_sub({}, {}, {})", l, r, line),
                    _ => unreachable!(),
                });
            }
        }

        depth = 0;
        for i in (1..tokens.len()).rev() {
            if tokens[i].is_quoted {
                continue;
            }
            let w = tokens[i].value.to_lowercase();
            if w == "ungroup" {
                depth += 1;
                continue;
            }
            if w == "group" {
                depth -= 1;
                continue;
            }
            if depth == 0 && w == "times" && i + 1 < tokens.len() && !Self::is_prev_op(tokens, i) {
                let l = self.gen_expr(&tokens[..i], line)?;
                let r = self.gen_expr(&tokens[i + 1..], line)?;
                return Ok(format!("eze_mul({}, {}, {})", l, r, line));
            }
            if depth == 0
                && w == "divided"
                && i + 2 < tokens.len()
                && !tokens[i + 1].is_quoted
                && tokens[i + 1].value.eq_ignore_ascii_case("by")
                && !Self::is_prev_op(tokens, i)
            {
                let l = self.gen_expr(&tokens[..i], line)?;
                let r = self.gen_expr(&tokens[i + 2..], line)?;
                return Ok(format!("eze_div({}, {}, {})", l, r, line));
            }
        }

        if tokens.len() >= 2 && !tokens[0].is_quoted && tokens[0].value.eq_ignore_ascii_case("minus") {
            let inner = self.gen_expr(&tokens[1..], line)?;
            return Ok(format!("eze_neg({}, {})", inner, line));
        }
        if tokens.len() == 3
            && !tokens[0].is_quoted
            && !tokens[1].is_quoted
            && !tokens[2].is_quoted
            && tokens[1].value.eq_ignore_ascii_case("point")
            && tokens[0].value.chars().all(|c| c.is_ascii_digit())
            && tokens[2].value.chars().all(|c| c.is_ascii_digit())
        {
            if let Ok(f) = format!("{}.{}", tokens[0].value, tokens[2].value).parse::<f64>() {
                return Ok(format!("eze_float({:?})", f));
            }
        }
        if tokens.len() == 3
            && !tokens[0].is_quoted
            && !tokens[1].is_quoted
            && tokens[0].value.eq_ignore_ascii_case("value")
            && tokens[1].value.eq_ignore_ascii_case("of")
        {
            return Ok(format!("eze_env_get(env, \"{}\", {})", Self::c_escape(&tokens[2].value), line));
        }
        if tokens.len() >= 4
            && !tokens[0].is_quoted
            && !tokens[2].is_quoted
            && tokens[0].value.eq_ignore_ascii_case("item")
            && tokens[2].value.eq_ignore_ascii_case("of")
        {
            let idx = self.gen_expr(&tokens[1..2], line)?;
            let target = self.gen_expr(&tokens[3..], line)?;
            return Ok(format!("eze_list_get({}, {}, {})", target, idx, line));
        }
        if tokens.len() >= 3
            && !tokens[0].is_quoted
            && !tokens[1].is_quoted
            && tokens[1].value.eq_ignore_ascii_case("of")
        {
            let target = self.gen_expr(&tokens[2..], line)?;
            return Ok(format!("eze_prop_val({}, \"{}\", {})", target, Self::c_escape(&tokens[0].value), line));
        }
        if tokens.len() == 1 {
            let w = &tokens[0].value;
            if w.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(n) = w.parse::<i64>() {
                    return Ok(format!("eze_int({}LL)", n));
                }
            }
            return Ok(format!("eze_word_or_var(env, \"{}\")", Self::c_escape(w)));
        }
        let joined: Vec<&str> = tokens.iter().map(|t| t.value.as_str()).collect();
        Ok(format!("eze_text(\"{}\")", Self::c_escape(&joined.join(" "))))
    }

    fn split_tokens_top(tokens: &[Token], sep: &str, line: usize) -> Result<Vec<Vec<Token>>, String> {
        let mut groups = Vec::new();
        let mut current = Vec::new();
        let mut depth = 0i32;
        for t in tokens {
            if !t.is_quoted && t.value.eq_ignore_ascii_case("group") {
                depth += 1;
                current.push(t.clone());
            } else if !t.is_quoted && t.value.eq_ignore_ascii_case("ungroup") {
                depth -= 1;
                if depth < 0 {
                    return Err(format!("[Line {}] Unexpected 'ungroup'.", line));
                }
                current.push(t.clone());
            } else if depth == 0 && !t.is_quoted && t.value.eq_ignore_ascii_case(sep) {
                groups.push(current);
                current = Vec::new();
            } else {
                current.push(t.clone());
            }
        }
        if depth != 0 {
            return Err(format!("[Line {}] Missing 'ungroup' for 'group'.", line));
        }
        groups.push(current);
        Ok(groups)
    }

    fn split_tokens(tokens: &[Token], sep: &str) -> Vec<Vec<Token>> {
        let mut groups = Vec::new();
        let mut current = Vec::new();
        for t in tokens {
            if !t.is_quoted && t.value.eq_ignore_ascii_case(sep) {
                groups.push(current);
                current = Vec::new();
            } else {
                current.push(t.clone());
            }
        }
        groups.push(current);
        groups
    }

    fn gen_single_cond(&self, tokens: &[Token], line: usize) -> Result<String, String> {
        let mut found: Option<(usize, usize, &str)> = None;
        for i in 1..tokens.len() {
            if tokens[i].is_quoted {
                continue;
            }
            if i + 3 < tokens.len() && !tokens[i + 1].is_quoted && !tokens[i + 2].is_quoted {
                let a = tokens[i].value.to_lowercase();
                let b = tokens[i + 1].value.to_lowercase();
                let c = tokens[i + 2].value.to_lowercase();
                if a == "is" && b == "greater" && c == "than" {
                    found = Some((i, 3, "gt"));
                    break;
                }
                if a == "is" && b == "less" && c == "than" {
                    found = Some((i, 3, "lt"));
                    break;
                }
                if a == "is" && b == "equal" && c == "to" {
                    found = Some((i, 3, "eq"));
                    break;
                }
            }
            if i + 2 < tokens.len()
                && !tokens[i + 1].is_quoted
                && tokens[i].value.eq_ignore_ascii_case("is")
                && tokens[i + 1].value.eq_ignore_ascii_case("not")
            {
                found = Some((i, 2, "ne"));
                break;
            }
            if i + 1 < tokens.len() && tokens[i].value.eq_ignore_ascii_case("contains") {
                found = Some((i, 1, "contains"));
                break;
            }
            if i + 1 < tokens.len() && tokens[i].value.eq_ignore_ascii_case("has") {
                found = Some((i, 1, "has"));
                break;
            }
            if i + 1 < tokens.len() && tokens[i].value.eq_ignore_ascii_case("is") {
                found = Some((i, 1, "eq"));
                break;
            }
        }
        let Some((idx, op_len, op)) = found else {
            let joined: Vec<&str> = tokens.iter().map(|t| t.value.as_str()).collect();
            return Err(format!("[Line {}] Invalid condition '{}'.", line, joined.join(" ")));
        };
        let l = self.gen_expr(&tokens[..idx], line)?;
        let r = self.gen_expr(&tokens[idx + op_len..], line)?;
        Ok(match op {
            "gt" => format!("eze_gt({}, {}, {})", l, r, line),
            "lt" => format!("eze_lt({}, {}, {})", l, r, line),
            "eq" => format!("eze_eq({}, {})", l, r),
            "ne" => format!("(!eze_eq({}, {}))", l, r),
            "contains" => format!("eze_contains({}, {}, {})", l, r, line),
            "has" => format!("eze_obj_has({}, {}, {})", l, r, line),
            _ => unreachable!(),
        })
    }

    fn gen_cond_tokens(&self, tokens: &[Token], line: usize) -> Result<String, String> {
        if let Some(inner) = Self::strip_outer_group(tokens, line)? {
            return self.gen_cond_tokens(inner, line);
        }
        let or_groups = Self::split_tokens_top(tokens, "or", line)?;
        if or_groups.len() > 1 {
            let mut parts = Vec::new();
            for grp in or_groups {
                parts.push(self.gen_cond_tokens(&grp, line)?);
            }
            return Ok(format!("({})", parts.join(" || ")));
        }
        let and_groups = Self::split_tokens_top(tokens, "and", line)?;
        if and_groups.len() > 1 {
            let mut parts = Vec::new();
            for grp in and_groups {
                parts.push(self.gen_cond_tokens(&grp, line)?);
            }
            return Ok(format!("({})", parts.join(" && ")));
        }
        self.gen_single_cond(tokens, line)
    }

    fn gen_nested_obj_expr(&self, chain: &[Token], line: usize) -> Result<(String, String), String> {
        let mut parts = Vec::new();
        let mut i = 0;
        while i < chain.len() {
            parts.push(chain[i].value.clone());
            if i + 1 < chain.len() {
                if chain[i + 1].is_quoted || !chain[i + 1].value.eq_ignore_ascii_case("of") {
                    return Err(format!("[Line {}] Invalid property chain.", line));
                }
                i += 2;
            } else {
                break;
            }
        }
        let root = parts.pop().ok_or_else(|| format!("[Line {}] Missing object.", line))?;
        let mut expr = format!("eze_env_get(env, \"{}\", {})", Self::c_escape(&root), line);
        let mut last_name = root;
        for key in parts.iter().rev() {
            expr = format!("eze_prop_val({}, \"{}\", {})", expr, Self::c_escape(key), line);
            last_name = key.clone();
        }
        Ok((expr, last_name))
    }

    fn gen_block(&mut self, stmts: &[Stmt], indent: &str) -> Result<(), String> {
        for stmt in stmts {
            match stmt {
                Stmt::If {
                    cond,
                    then_body,
                    else_body,
                    line,
                } => {
                    let c = self.gen_cond_tokens(cond, *line)?;
                    self.out.push_str(&format!("{}if ({}) {{\n", indent, c));
                    let inner = format!("{}    ", indent);
                    self.gen_block(then_body, &inner)?;
                    if !else_body.is_empty() {
                        self.out.push_str(&format!("{}}} else {{\n", indent));
                        self.gen_block(else_body, &inner)?;
                    }
                    self.out.push_str(&format!("{}}}\n", indent));
                }
                Stmt::Try {
                    try_body,
                    catches,
                    ..
                } => {
                    let id = self.next_id();
                    self.out.push_str(&format!(
                        "{}int _prev_jmp_{} = eze_jmp_depth;\n{}int _prev_root_{} = gc_root_cnt;\n{}if (eze_jmp_depth < 64 && setjmp(eze_jmp_stack[eze_jmp_depth++]) == 0) {{\n",
                        indent, id, indent, id, indent
                    ));
                    let inner = format!("{}    ", indent);
                    self.gen_block(try_body, &inner)?;
                    self.out.push_str(&format!(
                        "{}    eze_jmp_depth = _prev_jmp_{};\n{}}} else {{\n{}    eze_jmp_depth = _prev_jmp_{};\n{}    gc_root_cnt = _prev_root_{};\n",
                        indent, id, indent, indent, id, indent, id
                    ));
                    if catches.is_empty() {
                        self.out.push_str(&format!("{}    /* no catch */\n", indent));
                    } else {
                        for (idx, (kind, cbody)) in catches.iter().enumerate() {
                            let cond_str = match kind.as_deref() {
                                None => String::from("1"),
                                Some("file") => String::from("eze_err_kind == 1"),
                                Some("math") => String::from("eze_err_kind == 2"),
                                Some("runtime") => String::from("eze_err_kind == 3"),
                                Some("net") => String::from("eze_err_kind == 4"),
                                Some(_) => String::from("0"),
                            };
                            let prefix = if idx == 0 { "if" } else { "} else if" };
                            self.out.push_str(&format!(
                                "{}    {} ({}) {{\n{}        eze_env_set(env, \"last_error\", eze_text(eze_last_err));\n",
                                indent, prefix, cond_str, indent
                            ));
                            let cinner = format!("{}        ", indent);
                            self.gen_block(cbody, &cinner)?;
                        }
                        self.out.push_str(&format!(
                            "{}    }} else {{\n{}        eze_raise_kind(eze_err_kind);\n{}    }}\n",
                            indent, indent, indent
                        ));
                    }
                    self.out.push_str(&format!("{}}}\n", indent));
                }
                Stmt::Repeat { count, body, line } => {
                    let id = self.next_id();
                    let c_expr = self.gen_expr(count, *line)?;
                    self.out.push_str(&format!(
                        "{}EzeVal *_cnt_{} = {};\n{}if (_cnt_{}->type != VAL_INT || _cnt_{}->num < 0) {{ snprintf(eze_last_err, sizeof(eze_last_err), \"[Line {}] Repeat count must be a non-negative number.\"); eze_raise_kind(2); }}\n{}long long _lim_{} = _cnt_{}->num;\n{}for (long long _i_{} = 0; _i_{} < _lim_{}; _i_{}++) {{\n{}    eze_gc_maybe();\n",
                        indent, id, c_expr, indent, id, id, line, indent, id, id, indent, id, id, id, id, indent
                    ));
                    let inner = format!("{}    ", indent);
                    self.gen_block(body, &inner)?;
                    self.out.push_str(&format!("{}}}\n", indent));
                }
                Stmt::ForEach {
                    var,
                    list_expr,
                    body,
                    line,
                } => {
                    let id = self.next_id();
                    let l_code = self.gen_expr(list_expr, *line)?;
                    self.out.push_str(&format!(
                        "{}EzeVal *_lst_{} = {};\n{}if (_lst_{}->type != VAL_LIST) {{ snprintf(eze_last_err, sizeof(eze_last_err), \"[Line {}] 'For each' requires a list.\"); eze_raise_kind(3); }}\n{}int _prev_rc_{} = gc_root_cnt;\n{}if (gc_root_cnt < 128) gc_roots[gc_root_cnt++] = _lst_{};\n{}for (int _fi_{} = 0; _fi_{} < _lst_{}->list->len; _fi_{}++) {{\n{}    eze_gc_maybe();\n{}    eze_env_set(env, \"{}\", _lst_{}->list->items[_fi_{}]);\n",
                        indent, id, l_code, indent, id, line, indent, id, indent, id, indent, id, id, id, id, indent, indent, Self::c_escape(var), id, id
                    ));
                    let inner = format!("{}    ", indent);
                    self.gen_block(body, &inner)?;
                    self.out.push_str(&format!("{}}}\n{}gc_root_cnt = _prev_rc_{};\n", indent, indent, id));
                }
                Stmt::While { cond, body, line } => {
                    let c = self.gen_cond_tokens(cond, *line)?;
                    self.out.push_str(&format!("{}while ({}) {{\n{}    eze_gc_maybe();\n", indent, c, indent));
                    let inner = format!("{}    ", indent);
                    self.gen_block(body, &inner)?;
                    self.out.push_str(&format!("{}}}\n", indent));
                }
                Stmt::Define { line, .. } => {
                    return Err(format!(
                        "[Line {}] Nested 'Define' is not supported in compiled mode.",
                        line
                    ));
                }
                Stmt::Simple { tokens, line } => {
                    self.gen_stmt(tokens, *line, indent)?;
                }
            }
        }
        Ok(())
    }

    fn gen_stmt(&mut self, tokens: &[Token], line: usize, indent: &str) -> Result<(), String> {
        if tokens[0].is_quoted {
            return Err(format!(
                "[Line {}] Statement cannot start with quoted text.",
                line
            ));
        }
        let cmd = tokens[0].value.to_lowercase();

        if cmd == "popup" && tokens.len() >= 3 {
            if tokens[1].value.eq_ignore_ascii_case("info") || tokens[1].value.eq_ignore_ascii_case("error") {
                let is_err = if tokens[1].value.eq_ignore_ascii_case("error") { 1 } else { 0 };
                let msg = self.gen_expr(&tokens[2..], line)?;
                self.out.push_str(&format!("{}eze_popup({}, {});\n", indent, is_err, msg));
            } else if tokens[1].value.eq_ignore_ascii_case("ask")
                && tokens.len() >= 5
                && !tokens[tokens.len() - 2].is_quoted
                && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("into")
            {
                let prompt = self.gen_expr(&tokens[2..tokens.len() - 2], line)?;
                let target = Self::c_escape(&tokens[tokens.len() - 1].value);
                self.out.push_str(&format!("{}eze_env_set(env, \"{}\", eze_popup_ask({}));\n", indent, target, prompt));
            } else {
                return Err(format!("[Line {}] Invalid Popup syntax.", line));
            }
            return Ok(());
        } else if cmd == "open" && tokens.len() >= 3 && tokens[1].value.eq_ignore_ascii_case("window") {
            let mut size_idx = None;
            for i in 2..tokens.len() {
                if !tokens[i].is_quoted && tokens[i].value.eq_ignore_ascii_case("size") {
                    size_idx = Some(i);
                    break;
                }
            }
            match size_idx {
                Some(si) if si + 3 < tokens.len() && tokens[si + 2].value.eq_ignore_ascii_case("by") => {
                    let t = self.gen_expr(&tokens[2..si], line)?;
                    let w = tokens[si + 1].value.parse::<i64>().unwrap_or(440);
                    let h = tokens[si + 3].value.parse::<i64>().unwrap_or(520);
                    self.out.push_str(&format!("{}eze_gui_open({}, {}LL, {}LL);\n", indent, t, w, h));
                }
                _ => {
                    let t = self.gen_expr(&tokens[2..], line)?;
                    self.out.push_str(&format!("{}eze_gui_open({}, 440LL, 520LL);\n", indent, t));
                }
            }
            return Ok(());
        } else if cmd == "show" && tokens.len() == 2 && !tokens[1].is_quoted && tokens[1].value.eq_ignore_ascii_case("window") {
            self.out.push_str(&format!("{}eze_gui_show(g_env, {});\n", indent, line));
            return Ok(());
        } else if cmd == "add" && tokens.len() >= 5 && tokens[1].value.eq_ignore_ascii_case("label") && !tokens[3].is_quoted && tokens[3].value.eq_ignore_ascii_case("saying") {
            let id = Self::c_escape(&tokens[2].value);
            let txt = self.gen_expr(&tokens[4..], line)?;
            self.out.push_str(&format!("{}eze_gui_add_label(\"{}\", {});\n", indent, id, txt));
            return Ok(());
        } else if cmd == "add" && tokens.len() >= 3 && tokens[1].value.eq_ignore_ascii_case("input") {
            let var = Self::c_escape(&tokens[2].value);
            let ph = if tokens.len() >= 5 && !tokens[3].is_quoted && tokens[3].value.eq_ignore_ascii_case("placeholder") {
                self.gen_expr(&tokens[4..], line)?
            } else {
                format!("eze_text(\"{}\")", var)
            };
            self.out.push_str(&format!("{}eze_gui_add_input(env, \"{}\", {});\n", indent, var, ph));
            return Ok(());
        } else if cmd == "add" && tokens.len() >= 5 && tokens[1].value.eq_ignore_ascii_case("button") && !tokens[tokens.len() - 2].is_quoted && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("calling") {
            let lbl = self.gen_expr(&tokens[2..tokens.len() - 2], line)?;
            let fname = &tokens[tokens.len() - 1].value;
            let (c_fn, arity) = self.global_funcs.get(fname).cloned().ok_or_else(|| {
                format!("[Line {}] Function '{}' is not defined.", line, fname)
            })?;
            if arity != 0 {
                return Err(format!("[Line {}] Button handler '{}' must not require parameters.", line, fname));
            }
            self.out.push_str(&format!("{}eze_gui_add_button({}, {});\n", indent, lbl, c_fn));
            return Ok(());
        } else if cmd == "add" && tokens.len() == 7 && tokens[1].value.eq_ignore_ascii_case("canvas") && tokens[3].value.eq_ignore_ascii_case("size") && tokens[5].value.eq_ignore_ascii_case("by") {
            let id = Self::c_escape(&tokens[2].value);
            let w = tokens[4].value.parse::<i64>().unwrap_or(420);
            let h = tokens[6].value.parse::<i64>().unwrap_or(320);
            self.out.push_str(&format!("{}eze_gui_add_canvas(\"{}\", {}LL, {}LL);\n", indent, id, w, h));
            return Ok(());
        } else if cmd == "set" && tokens.len() >= 5 && !tokens[1].is_quoted && tokens[1].value.eq_ignore_ascii_case("label") && !tokens[3].is_quoted && tokens[3].value.eq_ignore_ascii_case("to") {
            let id = Self::c_escape(&tokens[2].value);
            let val = self.gen_expr(&tokens[4..], line)?;
            self.out.push_str(&format!("{}eze_gui_set_label(\"{}\", {});\n", indent, id, val));
            return Ok(());
        } else if cmd == "clear" && tokens.len() == 2 && tokens[1].value.eq_ignore_ascii_case("canvas") {
            self.out.push_str(&format!("{}eze_gui_clear_canvas();\n", indent));
            return Ok(());
        } else if cmd == "on" && tokens.len() == 4 && tokens[1].value.eq_ignore_ascii_case("tick") && tokens[2].value.eq_ignore_ascii_case("calling") {
            let fname = &tokens[3].value;
            let (c_fn, arity) = self.global_funcs.get(fname).cloned().ok_or_else(|| {
                format!("[Line {}] Function '{}' is not defined.", line, fname)
            })?;
            if arity != 0 {
                return Err(format!("[Line {}] Tick handler '{}' must not require parameters.", line, fname));
            }
            self.out.push_str(&format!("{}g_tick_fn = {};\n", indent, c_fn));
            return Ok(());
        } else if cmd == "draw" && tokens.len() >= 6 && tokens[2].value.eq_ignore_ascii_case("at") {
            let kind = Self::c_escape(&tokens[1].value.to_lowercase());
            let mut and_idx = None;
            for i in 3..tokens.len() - 1 {
                if !tokens[i].is_quoted && tokens[i].value.eq_ignore_ascii_case("and") {
                    and_idx = Some(i);
                    break;
                }
            }
            let Some(ai) = and_idx else {
                return Err(format!("[Line {}] Use: Draw <kind> at <x> and <y>.", line));
            };
            let xe = self.gen_expr(&tokens[3..ai], line)?;
            let ye = self.gen_expr(&tokens[ai + 1..], line)?;
            self.out.push_str(&format!("{}eze_gui_draw(\"{}\", {}, {}, {});\n", indent, kind, xe, ye, line));
            return Ok(());
        }

        if cmd == "stop" && tokens.len() == 2 && tokens[1].value.eq_ignore_ascii_case("loop") {
            self.out.push_str(&format!("{}break;\n", indent));
        } else if cmd == "skip" && tokens.len() == 1 {
            self.out.push_str(&format!("{}continue;\n", indent));
        } else if cmd == "clear" && tokens.len() == 2 && tokens[1].value.eq_ignore_ascii_case("screen") {
            self.out.push_str(&format!("{}eze_clear_screen();\n", indent));
        } else if cmd == "wait"
            && tokens.len() >= 3
            && (tokens.last().unwrap().value.eq_ignore_ascii_case("seconds")
                || tokens.last().unwrap().value.eq_ignore_ascii_case("second"))
        {
            let dur = self.gen_expr(&tokens[1..tokens.len() - 1], line)?;
            self.out.push_str(&format!("{}eze_wait({}, {});\n", indent, dur, line));
        } else if cmd == "get"
            && tokens.len() == 4
            && tokens[1].value.eq_ignore_ascii_case("time")
            && tokens[2].value.eq_ignore_ascii_case("into")
        {
            self.out.push_str(&format!(
                "{}eze_env_set(env, \"{}\", eze_int((long long)time(NULL)));\n",
                indent, Self::c_escape(&tokens[3].value)
            ));
        } else if cmd == "get"
            && tokens.len() >= 7
            && tokens[1].value.eq_ignore_ascii_case("property")
            && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("into")
        {
            let mut of_idx = None;
            for i in 2..tokens.len() - 2 {
                if !tokens[i].is_quoted && tokens[i].value.eq_ignore_ascii_case("of") {
                    of_idx = Some(i);
                    break;
                }
            }
            let Some(oi) = of_idx else {
                return Err(format!("[Line {}] Use: Get property <key> of <obj> into <var>.", line));
            };
            let key_expr = self.gen_expr(&tokens[2..oi], line)?;
            let obj_expr = self.gen_expr(&tokens[oi + 1..tokens.len() - 2], line)?;
            let target = &tokens[tokens.len() - 1].value;
            self.out.push_str(&format!(
                "{}eze_env_set(env, \"{}\", eze_prop_dyn({}, {}, {}));\n",
                indent, Self::c_escape(target), obj_expr, key_expr, line
            ));
        } else if cmd == "fetch"
            && tokens.len() >= 5
            && !tokens[tokens.len() - 2].is_quoted
            && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("into")
        {
            let target = &tokens[tokens.len() - 1].value;
            let body = &tokens[1..tokens.len() - 2];
            if !body[0].is_quoted && body[0].value.eq_ignore_ascii_case("site") && body.len() >= 2 {
                let mut path_idx = None;
                for (i, t) in body.iter().enumerate().skip(1) {
                    if !t.is_quoted && t.value.eq_ignore_ascii_case("path") {
                        path_idx = Some(i);
                        break;
                    }
                }
                let url = match path_idx {
                    Some(pi) => {
                        let d: Vec<&str> = body[1..pi].iter().map(|t| t.value.as_str()).collect();
                        let p: Vec<&str> = body[pi + 1..].iter().map(|t| t.value.as_str()).collect();
                        format!("https://{}/{}", d.join("."), p.join("/"))
                    }
                    None => {
                        let d: Vec<&str> = body[1..].iter().map(|t| t.value.as_str()).collect();
                        format!("https://{}", d.join("."))
                    }
                };
                self.out.push_str(&format!(
                    "{}eze_env_set(env, \"{}\", eze_fetch(\"{}\", {}));\n",
                    indent, Self::c_escape(target), Self::c_escape(&url), line
                ));
            } else if !body[0].is_quoted && body[0].value.eq_ignore_ascii_case("local") && body.len() >= 2 {
                let id = self.next_id();
                let port_expr = self.gen_expr(&body[1..2], line)?;
                let sub_path = if body.len() >= 4 && !body[2].is_quoted && body[2].value.eq_ignore_ascii_case("path") {
                    let p: Vec<&str> = body[3..].iter().map(|t| t.value.as_str()).collect();
                    p.join("/")
                } else {
                    String::new()
                };
                self.out.push_str(&format!(
                    "{}EzeVal *_lp_{} = {};\n{}if (_lp_{}->type != VAL_INT) {{ snprintf(eze_last_err, sizeof(eze_last_err), \"[Line {}] Invalid local port.\"); eze_raise_kind(3); }}\n{}char _url_{}[512];\n{}snprintf(_url_{}, sizeof(_url_{}), \"http://127.0.0.1:%lld/{}\", _lp_{}->num);\n{}eze_env_set(env, \"{}\", eze_fetch(_url_{}, {}));\n",
                    indent, id, port_expr, indent, id, line, indent, id, indent, id, id, Self::c_escape(&sub_path), id, indent, Self::c_escape(target), id, line
                ));
            } else {
                return Err(format!("[Line {}] Invalid Fetch syntax.", line));
            }
        } else if cmd == "parse"
            && tokens.len() == 5
            && tokens[1].value.eq_ignore_ascii_case("json")
            && tokens[3].value.eq_ignore_ascii_case("into")
        {
            self.out.push_str(&format!(
                "{}eze_env_set(env, \"{}\", eze_parse_json(eze_env_get(env, \"{}\", {}), {}));\n",
                indent, Self::c_escape(&tokens[4].value), Self::c_escape(&tokens[2].value), line, line
            ));
        } else if cmd == "make"
            && tokens.len() >= 5
            && !tokens[1].is_quoted
            && tokens[1].value.eq_ignore_ascii_case("json")
            && !tokens[2].is_quoted
            && tokens[2].value.eq_ignore_ascii_case("from")
            && !tokens[tokens.len() - 2].is_quoted
            && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("into")
        {
            let expr = self.gen_expr(&tokens[3..tokens.len() - 2], line)?;
            let target = &tokens[tokens.len() - 1].value;
            self.out.push_str(&format!(
                "{}eze_env_set(env, \"{}\", eze_make_json({}));\n",
                indent, Self::c_escape(target), expr
            ));
        } else if cmd == "split"
            && tokens.len() >= 6
            && !tokens[tokens.len() - 2].is_quoted
            && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("into")
        {
            let mut by_idx = None;
            for i in 2..tokens.len() - 2 {
                if !tokens[i].is_quoted && tokens[i].value.eq_ignore_ascii_case("by") {
                    by_idx = Some(i);
                    break;
                }
            }
            let Some(bi) = by_idx else {
                return Err(format!("[Line {}] Use: Split <text> by <sep> into <list>.", line));
            };
            let src = self.gen_expr(&tokens[1..bi], line)?;
            let sep = self.gen_expr(&tokens[bi + 1..tokens.len() - 2], line)?;
            let target = &tokens[tokens.len() - 1].value;
            self.out.push_str(&format!(
                "{}eze_env_set(env, \"{}\", eze_split({}, {}, {}));\n",
                indent, Self::c_escape(target), src, sep, line
            ));
        } else if cmd == "start"
            && tokens.len() >= 7
            && tokens[1].value.eq_ignore_ascii_case("server")
            && tokens[2].value.eq_ignore_ascii_case("on")
            && tokens[3].value.eq_ignore_ascii_case("port")
        {
            let port_expr = self.gen_expr(&tokens[4..5], line)?;
            if tokens[5].value.eq_ignore_ascii_case("saying") {
                let msg_expr = self.gen_expr(&tokens[6..], line)?;
                self.out.push_str(&format!(
                    "{}eze_serve_static({}, {}, {});\n",
                    indent, port_expr, msg_expr, line
                ));
            } else if tokens[5].value.eq_ignore_ascii_case("using") && tokens.len() == 7 {
                let fname = &tokens[6].value;
                let (c_fn, arity) = self.global_funcs.get(fname).cloned().ok_or_else(|| {
                    format!("[Line {}] Function '{}' is not defined.", line, fname)
                })?;
                if arity != 0 {
                    return Err(format!(
                        "[Line {}] Web handler '{}' must not require parameters.",
                        line, fname
                    ));
                }
                self.out.push_str(&format!(
                    "{}eze_serve_fn({}, g_env, {}, {});\n",
                    indent, port_expr, c_fn, line
                ));
            } else {
                return Err(format!("[Line {}] Invalid Start server syntax.", line));
            }
        } else if cmd == "say" {
            let parts: Vec<&str> = tokens[1..].iter().map(|t| t.value.as_str()).collect();
            self.out.push_str(&format!(
                "{}printf(\"%s\\n\", \"{}\");\n",
                indent,
                Self::c_escape(&parts.join(" "))
            ));
        } else if cmd == "show" {
            let ew = &tokens[1..];
            if ew.len() == 1 && !ew[0].is_quoted && !ew[0].value.chars().all(|c| c.is_ascii_digit()) {
                self.out.push_str(&format!(
                    "{}eze_print(eze_env_get(env, \"{}\", {}));\n",
                    indent, Self::c_escape(&ew[0].value), line
                ));
            } else {
                let expr = self.gen_expr(ew, line)?;
                self.out.push_str(&format!("{}eze_print({});\n", indent, expr));
            }
        } else if cmd == "ask" {
            if tokens.len() == 2 {
                self.out.push_str(&format!(
                    "{}eze_env_set(env, \"{}\", eze_ask());\n",
                    indent, Self::c_escape(&tokens[1].value)
                ));
            } else if tokens.len() == 3 && tokens[1].value.eq_ignore_ascii_case("number") {
                self.out.push_str(&format!(
                    "{}eze_env_set(env, \"{}\", eze_ask_num());\n",
                    indent, Self::c_escape(&tokens[2].value)
                ));
            } else {
                return Err(format!("[Line {}] Invalid Ask syntax.", line));
            }
        } else if cmd == "set" {
            if tokens.len() >= 7 && !tokens[1].is_quoted && tokens[1].value.eq_ignore_ascii_case("property") {
                let mut of_idx = None;
                let mut to_idx = None;
                for i in 2..tokens.len() {
                    if of_idx.is_none() && !tokens[i].is_quoted && tokens[i].value.eq_ignore_ascii_case("of") {
                        of_idx = Some(i);
                    } else if of_idx.is_some() && !tokens[i].is_quoted && tokens[i].value.eq_ignore_ascii_case("to") {
                        to_idx = Some(i);
                        break;
                    }
                }
                let (Some(oi), Some(ti)) = (of_idx, to_idx) else {
                    return Err(format!("[Line {}] Invalid Set property syntax.", line));
                };
                let key_expr = self.gen_expr(&tokens[2..oi], line)?;
                let (obj_expr, _) = self.gen_nested_obj_expr(&tokens[oi + 1..ti], line)?;
                let val_expr = self.gen_expr(&tokens[ti + 1..], line)?;
                self.out.push_str(&format!(
                    "{}eze_obj_set_dyn({}, {}, {}, {});\n",
                    indent, obj_expr, key_expr, val_expr, line
                ));
            } else if tokens.len() >= 6 && !tokens[2].is_quoted && tokens[2].value.eq_ignore_ascii_case("of") {
                let mut to_idx = None;
                for i in 4..tokens.len() {
                    if !tokens[i].is_quoted && tokens[i].value.eq_ignore_ascii_case("to") {
                        to_idx = Some(i);
                        break;
                    }
                }
                let Some(ti) = to_idx else {
                    return Err(format!("[Line {}] Expected 'to' in Set.", line));
                };
                let (obj_expr, obj_name) = self.gen_nested_obj_expr(&tokens[3..ti], line)?;
                let val = self.gen_expr(&tokens[ti + 1..], line)?;
                self.out.push_str(&format!(
                    "{}eze_obj_set({}, \"{}\", {}, \"{}\", {});\n",
                    indent, obj_expr, Self::c_escape(&tokens[1].value), val, Self::c_escape(&obj_name), line
                ));
            } else if tokens.len() >= 4 && !tokens[2].is_quoted && tokens[2].value.eq_ignore_ascii_case("to") {
                let val = self.gen_expr(&tokens[3..], line)?;
                self.out.push_str(&format!(
                    "{}eze_env_set(env, \"{}\", {});\n",
                    indent, Self::c_escape(&tokens[1].value), val
                ));
            } else {
                return Err(format!("[Line {}] Invalid Set syntax.", line));
            }
        } else if cmd == "make"
            && tokens.len() == 3
            && (tokens[2].value.eq_ignore_ascii_case("uppercase")
                || tokens[2].value.eq_ignore_ascii_case("lowercase"))
        {
            let upper = if tokens[2].value.eq_ignore_ascii_case("uppercase") { 1 } else { 0 };
            self.out.push_str(&format!(
                "{}eze_change_case(env, \"{}\", {}, {});\n",
                indent, Self::c_escape(&tokens[1].value), upper, line
            ));
        } else if cmd == "add"
            && tokens.len() >= 4
            && !tokens[tokens.len() - 2].is_quoted
            && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("to")
        {
            let val = self.gen_expr(&tokens[1..tokens.len() - 2], line)?;
            let vn = &tokens[tokens.len() - 1].value;
            self.out.push_str(&format!(
                "{}eze_env_set(env, \"{}\", eze_add_num(eze_env_get(env, \"{}\", {}), {}, {}));\n",
                indent, Self::c_escape(vn), Self::c_escape(vn), line, val, line
            ));
        } else if cmd == "subtract"
            && tokens.len() >= 4
            && !tokens[tokens.len() - 2].is_quoted
            && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("from")
        {
            let val = self.gen_expr(&tokens[1..tokens.len() - 2], line)?;
            let vn = &tokens[tokens.len() - 1].value;
            self.out.push_str(&format!(
                "{}eze_env_set(env, \"{}\", eze_sub(eze_env_get(env, \"{}\", {}), {}, {}));\n",
                indent, Self::c_escape(vn), Self::c_escape(vn), line, val, line
            ));
        } else if cmd == "multiply"
            && tokens.len() >= 4
            && !tokens[2].is_quoted
            && tokens[2].value.eq_ignore_ascii_case("by")
        {
            let val = self.gen_expr(&tokens[3..], line)?;
            let vn = &tokens[1].value;
            self.out.push_str(&format!(
                "{}eze_env_set(env, \"{}\", eze_mul(eze_env_get(env, \"{}\", {}), {}, {}));\n",
                indent, Self::c_escape(vn), Self::c_escape(vn), line, val, line
            ));
        } else if cmd == "divide"
            && tokens.len() >= 4
            && !tokens[2].is_quoted
            && tokens[2].value.eq_ignore_ascii_case("by")
        {
            let val = self.gen_expr(&tokens[3..], line)?;
            let vn = &tokens[1].value;
            self.out.push_str(&format!(
                "{}eze_env_set(env, \"{}\", eze_div(eze_env_get(env, \"{}\", {}), {}, {}));\n",
                indent, Self::c_escape(vn), Self::c_escape(vn), line, val, line
            ));
        } else if cmd == "create" && tokens.len() >= 3 && !tokens[1].is_quoted && tokens[1].value.eq_ignore_ascii_case("list") {
            let list_var = Self::c_escape(&tokens[2].value);
            self.out.push_str(&format!("{}eze_env_set(env, \"{}\", eze_list_new());\n", indent, list_var));
            if tokens.len() >= 5 && !tokens[3].is_quoted && tokens[3].value.eq_ignore_ascii_case("with") {
                for raw in Self::split_tokens(&tokens[4..], "and") {
                    let item_expr = self.gen_expr(&raw, line)?;
                    self.out.push_str(&format!(
                        "{}eze_list_push(eze_env_get(env, \"{}\", {}), {}, \"{}\", {});\n",
                        indent, list_var, line, item_expr, list_var, line
                    ));
                }
            } else if tokens.len() != 3 {
                return Err(format!("[Line {}] Use: Create list <name> [with a and b].", line));
            }
        } else if cmd == "create" && tokens.len() == 3 && tokens[1].value.eq_ignore_ascii_case("object") {
            self.out.push_str(&format!(
                "{}eze_env_set(env, \"{}\", eze_obj_new());\n",
                indent, Self::c_escape(&tokens[2].value)
            ));
        } else if cmd == "put"
            && tokens.len() >= 4
            && !tokens[tokens.len() - 2].is_quoted
            && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("into")
        {
            let val = self.gen_expr(&tokens[1..tokens.len() - 2], line)?;
            let ln = &tokens[tokens.len() - 1].value;
            self.out.push_str(&format!(
                "{}eze_list_push(eze_env_get(env, \"{}\", {}), {}, \"{}\", {});\n",
                indent, Self::c_escape(ln), line, val, Self::c_escape(ln), line
            ));
        } else if cmd == "remove"
            && tokens.len() == 5
            && tokens[1].value.eq_ignore_ascii_case("item")
            && tokens[3].value.eq_ignore_ascii_case("from")
        {
            let idx = self.gen_expr(&tokens[2..3], line)?;
            let ln = &tokens[4].value;
            self.out.push_str(&format!(
                "{}eze_list_remove(eze_env_get(env, \"{}\", {}), {}, \"{}\", {});\n",
                indent, Self::c_escape(ln), line, idx, Self::c_escape(ln), line
            ));
        } else if cmd == "replace"
            && tokens.len() >= 7
            && tokens[1].value.eq_ignore_ascii_case("item")
            && tokens[3].value.eq_ignore_ascii_case("of")
            && tokens[5].value.eq_ignore_ascii_case("with")
        {
            let idx = self.gen_expr(&tokens[2..3], line)?;
            let val = self.gen_expr(&tokens[6..], line)?;
            let ln = &tokens[4].value;
            self.out.push_str(&format!(
                "{}eze_list_replace(eze_env_get(env, \"{}\", {}), {}, {}, \"{}\", {});\n",
                indent, Self::c_escape(ln), line, idx, val, Self::c_escape(ln), line
            ));
        } else if cmd == "pick"
            && tokens.len() == 8
            && tokens[1].value.eq_ignore_ascii_case("random")
            && tokens[2].value.eq_ignore_ascii_case("from")
            && tokens[4].value.eq_ignore_ascii_case("to")
            && tokens[6].value.eq_ignore_ascii_case("into")
        {
            let lo = self.gen_expr(&tokens[3..4], line)?;
            let hi = self.gen_expr(&tokens[5..6], line)?;
            self.out.push_str(&format!(
                "{}eze_env_set(env, \"{}\", eze_rand({}, {}, {}));\n",
                indent, Self::c_escape(&tokens[7].value), lo, hi, line
            ));
        } else if cmd == "give" && tokens.len() >= 3 && tokens[1].value.eq_ignore_ascii_case("back") {
            let expr = self.gen_expr(&tokens[2..], line)?;
            if self.in_function {
                self.out.push_str(&format!(
                    "{}EzeVal *_ret = {};\n{}gc_env_depth = _fn_env_base;\n{}gc_root_cnt = _fn_root_base;\n{}eze_jmp_depth = _fn_jmp_base;\n{}eze_env_free(env);\n{}return _ret;\n",
                    indent, expr, indent, indent, indent, indent, indent
                ));
            } else {
                self.out.push_str(&format!("{}return {};\n", indent, expr));
            }
        } else if cmd == "call" && tokens.len() >= 2 {
            let mut target_var: Option<String> = None;
            let mut end = tokens.len();
            if tokens.len() >= 4
                && !tokens[tokens.len() - 2].is_quoted
                && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("into")
            {
                target_var = Some(tokens[tokens.len() - 1].value.clone());
                end -= 2;
            }
            let cw = &tokens[..end];
            let fname = &cw[1].value;

            let (c_fn, expected, arg_start) = if cw.len() >= 4
                && !cw[2].is_quoted
                && cw[2].value.eq_ignore_ascii_case("from")
            {
                let mname = &cw[3].value;
                let (cfn, exp) = self
                    .mod_funcs
                    .get(&(mname.clone(), fname.clone()))
                    .cloned()
                    .ok_or_else(|| {
                        format!(
                            "[Line {}] Function '{}' not found in module '{}'.",
                            line, fname, mname
                        )
                    })?;
                (cfn, exp, 4)
            } else if let Some(ref cur_m) = self.current_mod {
                if let Some((cfn, exp)) = self.mod_funcs.get(&(cur_m.clone(), fname.clone())).cloned() {
                    (cfn, exp, 2)
                } else {
                    let (cfn, exp) = self.global_funcs.get(fname).cloned().ok_or_else(|| {
                        format!("[Line {}] Function '{}' is not defined.", line, fname)
                    })?;
                    (cfn, exp, 2)
                }
            } else {
                let (cfn, exp) = self.global_funcs.get(fname).cloned().ok_or_else(|| {
                    format!("[Line {}] Function '{}' is not defined.", line, fname)
                })?;
                (cfn, exp, 2)
            };

            let mut arg_exprs = vec![String::from("g_env")];
            if cw.len() > arg_start {
                if cw[arg_start].is_quoted || !cw[arg_start].value.eq_ignore_ascii_case("with") {
                    return Err(format!("[Line {}] Expected 'with' in Call.", line));
                }
                for a in Self::split_tokens(&cw[arg_start + 1..], "and") {
                    arg_exprs.push(self.gen_expr(&a, line)?);
                }
            }
            if arg_exprs.len() - 1 != expected {
                return Err(format!(
                    "[Line {}] Function '{}' expects {} arguments, got {}.",
                    line,
                    fname,
                    expected,
                    arg_exprs.len() - 1
                ));
            }
            let call_code = format!("{}({})", c_fn, arg_exprs.join(", "));
            if let Some(tv) = target_var {
                self.out.push_str(&format!(
                    "{}eze_env_set(env, \"{}\", {});\n",
                    indent, Self::c_escape(&tv), call_code
                ));
            } else {
                self.out.push_str(&format!("{}{};\n", indent, call_code));
            }
        } else if cmd == "save"
            && tokens.len() == 5
            && tokens[2].value.eq_ignore_ascii_case("to")
            && tokens[3].value.eq_ignore_ascii_case("file")
        {
            self.out.push_str(&format!(
                "{}eze_save(eze_env_get(env, \"{}\", {}), \"{}\", {});\n",
                indent, Self::c_escape(&tokens[1].value), line, Self::c_escape(&tokens[4].value), line
            ));
        } else if cmd == "load"
            && tokens.len() == 5
            && tokens[1].value.eq_ignore_ascii_case("file")
            && tokens[3].value.eq_ignore_ascii_case("into")
        {
            self.out.push_str(&format!(
                "{}eze_env_set(env, \"{}\", eze_load(\"{}\", {}));\n",
                indent, Self::c_escape(&tokens[4].value), Self::c_escape(&tokens[2].value), line
            ));
        } else {
            let joined: Vec<&str> = tokens.iter().map(|t| t.value.as_str()).collect();
            return Err(format!(
                "[Line {}] Unknown statement: '{}.'",
                line,
                joined.join(" ")
            ));
        }
        Ok(())
    }
}

pub fn compile_file(entry: &Path, out_bin: &Path, windows: bool) -> Result<(), String> {
    let mut loaded = HashSet::new();
    let (defs, main_stmts) = Compiler::collect_program(entry, None, &mut loaded)?;
    let mut comp = Compiler::new();

    for def in &defs {
        let short_name = def
            .c_name
            .rsplit("__")
            .next()
            .unwrap_or(&def.c_name)
            .strip_prefix("eze_fn_")
            .unwrap_or_else(|| def.c_name.rsplit("__").next().unwrap_or(&def.c_name))
            .to_string();
        if let Some(ref m) = def.owner_mod {
            comp.mod_funcs
                .insert((m.clone(), short_name.clone()), (def.c_name.clone(), def.params.len()));
            comp.global_funcs
                .entry(short_name)
                .or_insert((def.c_name.clone(), def.params.len()));
        } else {
            comp.global_funcs
                .insert(short_name, (def.c_name.clone(), def.params.len()));
        }
    }

    for def in &defs {
        let mut sig = vec![String::from("EzeEnv *g_env")];
        for i in 0..def.params.len() {
            sig.push(format!("EzeVal *_p{}", i));
        }
        comp.out
            .push_str(&format!("static EzeVal* {}({});\n", def.c_name, sig.join(", ")));
    }
    comp.out.push('\n');

    comp.in_function = true;
    for def in defs {
        comp.current_mod = def.owner_mod;
        let mut sig = vec![String::from("EzeEnv *g_env")];
        for i in 0..def.params.len() {
            sig.push(format!("EzeVal *_p{}", i));
        }
        comp.out.push_str(&format!(
            "static EzeVal* {}({}) {{\n    int _fn_jmp_base = eze_jmp_depth;\n    int _fn_env_base = gc_env_depth;\n    int _fn_root_base = gc_root_cnt;\n    EzeEnv *env = eze_env_new(g_env);\n    eze_gc_push_env(env);\n",
            def.c_name,
            sig.join(", ")
        ));
        for (i, p) in def.params.iter().enumerate() {
            comp.out
                .push_str(&format!("    eze_env_set_local(env, \"{}\", _p{});\n", Compiler::c_escape(p), i));
        }
        comp.gen_block(&def.body, "    ")?;
        comp.out.push_str("    gc_env_depth = _fn_env_base;\n    gc_root_cnt = _fn_root_base;\n    eze_jmp_depth = _fn_jmp_base;\n    eze_env_free(env);\n    return eze_none();\n}\n\n");
    }
    comp.in_function = false;
    comp.current_mod = None;

    comp.out.push_str(
        "int main(void) {\n#ifdef _WIN32\n    WSADATA wsa; WSAStartup(MAKEWORD(2, 2), &wsa);\n#endif\n    srand((unsigned int)time(NULL));\n    EzeEnv *g_env = eze_env_new(NULL);\n    eze_gc_push_env(g_env);\n    EzeEnv *env = g_env;\n",
    );
    for (owner_mod, stmt) in main_stmts {
        comp.current_mod = owner_mod;
        comp.gen_block(&[stmt], "    ")?;
    }
    comp.current_mod = None;
    comp.out.push_str("    return 0;\n}\n");

    let tmp_c = std::env::temp_dir().join(format!("eze_build_{}.c", std::process::id()));
    fs::write(&tmp_c, &comp.out).map_err(|e| e.to_string())?;

    let mut cmd = if windows {
        let mut c = Command::new("x86_64-w64-mingw32-gcc");
        c.arg("-O2").arg(&tmp_c).arg("-o").arg(out_bin).arg("-lws2_32").arg("-lshell32");
        c
    } else {
        let mut c = Command::new("gcc");
        c.arg("-O2").arg(&tmp_c).arg("-o").arg(out_bin);
        c
    };

    let status = cmd.output().map_err(|e| {
        let _ = fs::remove_file(&tmp_c);
        if windows && e.kind() == ErrorKind::NotFound {
            String::from("Windows cross-compiler not found. Install it with: sudo apt install -y mingw-w64")
        } else {
            format!("Failed to launch compiler: {}", e)
        }
    })?;

    let _ = fs::remove_file(&tmp_c);
    if !status.status.success() {
        return Err(format!(
            "C compiler error:\n{}",
            String::from_utf8_lossy(&status.stderr)
        ));
    }
    Ok(())
}
