use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::lexer::{tokenize, Token};
use crate::parser::{parse_block, Stmt};

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Int(i64),
    Float(f64),
    Text(String),
    List(Vec<Value>),
    Object(HashMap<String, Value>),
    None,
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Int(n) => write!(f, "{}", n),
            Value::Float(n) => {
                if n.fract() == 0.0 {
                    write!(f, "{:.1}", n)
                } else {
                    write!(f, "{}", n)
                }
            }
            Value::Text(s) => write!(f, "{}", s),
            Value::List(items) => {
                let parts: Vec<String> = items.iter().map(|v| v.to_string()).collect();
                write!(f, "[{}]", parts.join(", "))
            }
            Value::Object(map) => write!(f, "<object with {} fields>", map.len()),
            Value::None => write!(f, ""),
        }
    }
}

pub enum Flow {
    Continue,
    Break,
    Skip,
    Return(Value),
}

struct RunErr {
    kind: &'static str,
    msg: String,
}

struct JsonParser {
    chars: Vec<char>,
    pos: usize,
    line: usize,
}

impl JsonParser {
    fn parse(input: &str, line: usize) -> Result<Value, RunErr> {
        let mut p = Self {
            chars: input.chars().collect(),
            pos: 0,
            line,
        };
        p.skip_ws();
        let val = p.parse_val()?;
        p.skip_ws();
        if p.pos < p.chars.len() {
            return Err(RunErr {
                kind: "runtime",
                msg: format!("[Line {}] Trailing characters in JSON.", line),
            });
        }
        Ok(val)
    }

    fn err(&self, m: &str) -> RunErr {
        RunErr {
            kind: "runtime",
            msg: format!("[Line {}] Invalid JSON: {}", self.line, m),
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.chars.len() && self.chars[self.pos].is_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn parse_val(&mut self) -> Result<Value, RunErr> {
        self.skip_ws();
        match self.peek() {
            Some('{') => self.parse_obj(),
            Some('[') => self.parse_arr(),
            Some('"') => Ok(Value::Text(self.parse_str()?)),
            Some('t') => {
                self.expect_lit("true")?;
                Ok(Value::Text(String::from("true")))
            }
            Some('f') => {
                self.expect_lit("false")?;
                Ok(Value::Text(String::from("false")))
            }
            Some('n') => {
                self.expect_lit("null")?;
                Ok(Value::None)
            }
            Some(c) if c == '-' || c.is_ascii_digit() => self.parse_num(),
            _ => Err(self.err("unexpected token")),
        }
    }

    fn expect_lit(&mut self, lit: &str) -> Result<(), RunErr> {
        for ch in lit.chars() {
            if self.peek() != Some(ch) {
                return Err(self.err("invalid literal"));
            }
            self.pos += 1;
        }
        Ok(())
    }

    fn parse_str(&mut self) -> Result<String, RunErr> {
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.chars.len() {
            let c = self.chars[self.pos];
            self.pos += 1;
            if c == '"' {
                return Ok(out);
            }
            if c == '\\' {
                let esc = self.chars.get(self.pos).copied().ok_or_else(|| self.err("unterminated escape"))?;
                self.pos += 1;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000C}'),
                    'u' => {
                        if self.pos + 4 > self.chars.len() {
                            return Err(self.err("invalid unicode escape"));
                        }
                        let hex: String = self.chars[self.pos..self.pos + 4].iter().collect();
                        self.pos += 4;
                        let code = u32::from_str_radix(&hex, 16).map_err(|_| self.err("bad unicode"))?;
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                    other => out.push(other),
                }
            } else {
                out.push(c);
            }
        }
        Err(self.err("unterminated string"))
    }

    fn parse_num(&mut self) -> Result<Value, RunErr> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.pos += 1;
        }
        let mut is_float = false;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                self.pos += 1;
            } else if c == '.' || c == 'e' || c == 'E' || c == '+' || (c == '-' && self.pos > start) {
                if c == '.' || c == 'e' || c == 'E' {
                    is_float = true;
                }
                self.pos += 1;
            } else {
                break;
            }
        }
        let s: String = self.chars[start..self.pos].iter().collect();
        if is_float {
            let f = s.parse::<f64>().map_err(|_| self.err("invalid float"))?;
            Ok(Value::Float(f))
        } else {
            let n = s.parse::<i64>().map_err(|_| self.err("invalid integer"))?;
            Ok(Value::Int(n))
        }
    }

    fn parse_arr(&mut self) -> Result<Value, RunErr> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(']') {
            self.pos += 1;
            return Ok(Value::List(items));
        }
        loop {
            items.push(self.parse_val()?);
            self.skip_ws();
            match self.peek() {
                Some(',') => self.pos += 1,
                Some(']') => {
                    self.pos += 1;
                    return Ok(Value::List(items));
                }
                _ => return Err(self.err("expected ',' or ']'")),
            }
        }
    }

    fn parse_obj(&mut self) -> Result<Value, RunErr> {
        self.pos += 1;
        let mut map = HashMap::new();
        self.skip_ws();
        if self.peek() == Some('}') {
            self.pos += 1;
            return Ok(Value::Object(map));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some('"') {
                return Err(self.err("expected string key"));
            }
            let k = self.parse_str()?;
            self.skip_ws();
            if self.peek() != Some(':') {
                return Err(self.err("expected ':'"));
            }
            self.pos += 1;
            let v = self.parse_val()?;
            map.insert(k, v);
            self.skip_ws();
            match self.peek() {
                Some(',') => self.pos += 1,
                Some('}') => {
                    self.pos += 1;
                    return Ok(Value::Object(map));
                }
                _ => return Err(self.err("expected ',' or '}'")),
            }
        }
    }
}

#[derive(Debug, Clone)]
enum GuiWidget {
    Label { id: String, #[allow(dead_code)] text: String },
    Input { var: String, placeholder: String, masked: bool },
    Button { label: String, func_name: String },
    Canvas { id: String, w: u16, h: u16 },
    Canvas3D { id: String, w: u16, h: u16 },
}

#[derive(Debug, Clone)]
struct Sprite {
    kind: String,
    x: i64,
    y: i64,
}

#[derive(Debug, Clone)]
struct Box3D {
    x: f64,
    y: f64,
    z: f64,
    w: f64,
    h: f64,
    d: f64,
    color: String,
}

#[derive(Debug, Clone)]
struct GuiState {
    title: String,
    width: u16,
    height: u16,
    theme: String,
    widgets: Vec<GuiWidget>,
    labels: HashMap<String, String>,
    sprites: Vec<Sprite>,
    boxes3d: Vec<Box3D>,
    cam_x: f64,
    cam_y: f64,
    cam_z: f64,
    cam_yaw: f64,
    tick_fn: Option<String>,
    dirty: bool,
}

impl GuiState {
    fn new() -> Self {
        Self {
            title: String::from("EZE App"),
            width: 440,
            height: 520,
            theme: String::from("sky"),
            widgets: Vec::new(),
            labels: HashMap::new(),
            sprites: Vec::new(),
            boxes3d: Vec::new(),
            cam_x: 0.0,
            cam_y: 80.0,
            cam_z: -200.0,
            cam_yaw: 0.0,
            tick_fn: None,
            dirty: false,
        }
    }
}

pub struct Interpreter {
    scopes: Vec<HashMap<String, Value>>,
    functions: HashMap<String, (Vec<String>, Vec<Stmt>)>,
    modules: HashMap<String, HashMap<String, (Vec<String>, Vec<Stmt>)>>,
    pub base_dir: PathBuf,
    loaded_modules: HashSet<PathBuf>,
    rng_state: u64,
    gui: GuiState,
}

impl Interpreter {
    pub fn new(base_dir: PathBuf) -> Self {
        Self {
            scopes: vec![HashMap::new()],
            functions: HashMap::new(),
            modules: HashMap::new(),
            base_dir,
            loaded_modules: HashSet::new(),
            rng_state: 0,
            gui: GuiState::new(),
        }
    }

    fn err_file(msg: String) -> RunErr { RunErr { kind: "file", msg } }
    fn err_math(msg: String) -> RunErr { RunErr { kind: "math", msg } }
    fn err_net(msg: String) -> RunErr { RunErr { kind: "net", msg } }
    fn err_rt(msg: String) -> RunErr { RunErr { kind: "runtime", msg } }

    fn has_var(&self, name: &str) -> bool {
        if self.scopes.len() > 1 && self.scopes.last().unwrap().contains_key(name) {
            return true;
        }
        self.scopes[0].contains_key(name)
    }

    fn get_var(&self, name: &str, line: usize) -> Result<Value, RunErr> {
        if self.scopes.len() > 1 {
            if let Some(val) = self.scopes.last().unwrap().get(name) {
                return Ok(val.clone());
            }
        }
        if let Some(val) = self.scopes[0].get(name) {
            return Ok(val.clone());
        }
        Err(Self::err_rt(format!("[Line {}] Variable '{}' is not defined.", line, name)))
    }

    fn get_var_mut(&mut self, name: &str, line: usize) -> Result<&mut Value, RunErr> {
        if self.scopes.len() > 1 && self.scopes.last().unwrap().contains_key(name) {
            return Ok(self.scopes.last_mut().unwrap().get_mut(name).unwrap());
        }
        if self.scopes[0].contains_key(name) {
            return Ok(self.scopes[0].get_mut(name).unwrap());
        }
        Err(Self::err_rt(format!("[Line {}] Variable '{}' is not defined.", line, name)))
    }

    fn set_var(&mut self, name: &str, value: Value) {
        if self.scopes.len() > 1 {
            if self.scopes.last().unwrap().contains_key(name) {
                self.scopes.last_mut().unwrap().insert(name.to_string(), value);
                return;
            }
            if self.scopes[0].contains_key(name) {
                self.scopes[0].insert(name.to_string(), value);
                return;
            }
            self.scopes.last_mut().unwrap().insert(name.to_string(), value);
        } else {
            self.scopes[0].insert(name.to_string(), value);
        }
    }

    fn set_nested_prop(&mut self, chain: &[Token], field: &str, val: Value, line: usize) -> Result<(), RunErr> {
        let mut parts = Vec::new();
        let mut i = 0;
        while i < chain.len() {
            parts.push(chain[i].value.clone());
            if i + 1 < chain.len() {
                if chain[i + 1].is_quoted || !chain[i + 1].value.eq_ignore_ascii_case("of") {
                    return Err(Self::err_rt(format!("[Line {}] Invalid property chain.", line)));
                }
                i += 2;
            } else {
                break;
            }
        }
        let root = parts.pop().ok_or_else(|| Self::err_rt(format!("[Line {}] Missing object.", line)))?;
        let mut cur = self.get_var_mut(&root, line)?;
        for key in parts.iter().rev() {
            match cur {
                Value::Object(map) => {
                    cur = map.get_mut(key).ok_or_else(|| {
                        Self::err_rt(format!("[Line {}] Property '{}' not found.", line, key))
                    })?;
                }
                _ => return Err(Self::err_rt(format!("[Line {}] '{}' is not an object.", line, key))),
            }
        }
        match cur {
            Value::Object(map) => {
                map.insert(field.to_string(), val);
                Ok(())
            }
            _ => Err(Self::err_rt(format!("[Line {}] Target is not an object.", line))),
        }
    }

    fn next_random(&mut self) -> u64 {
        if self.rng_state == 0 {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(88172645463325252);
            self.rng_state = nanos ^ 0x9E3779B97F4A7C15;
            if self.rng_state == 0 {
                self.rng_state = 1;
            }
        }
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        x
    }

    fn as_f64(v: &Value) -> Option<f64> {
        match v {
            Value::Int(n) => Some(*n as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }

    fn values_equal(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Int(x), Value::Float(y)) | (Value::Float(y), Value::Int(x)) => (*x as f64) == *y,
            _ => a == b,
        }
    }

    fn json_escape(s: &str) -> String {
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

    fn to_json(v: &Value) -> String {
        match v {
            Value::None => String::from("null"),
            Value::Int(n) => n.to_string(),
            Value::Float(f) => format!("{}", f),
            Value::Text(s) => format!("\"{}\"", Self::json_escape(s)),
            Value::List(lst) => {
                let parts: Vec<String> = lst.iter().map(Self::to_json).collect();
                format!("[{}]", parts.join(", "))
            }
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                let parts: Vec<String> = keys
                    .into_iter()
                    .map(|k| format!("\"{}\": {}", Self::json_escape(k), Self::to_json(&map[k])))
                    .collect();
                format!("{{{}}}", parts.join(", "))
            }
        }
    }

    fn escape_text(s: &str) -> String {
        s.replace('\\', "\\\\").replace('\n', "\\n")
    }

    fn unescape_text(s: &str) -> String {
        let mut out = String::new();
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('\\') => out.push('\\'),
                    Some(other) => out.push(other),
                    None => {}
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    fn serialize_value(v: &Value, out: &mut String) {
        match v {
            Value::None => out.push_str("N\n"),
            Value::Int(n) => out.push_str(&format!("I {}\n", n)),
            Value::Float(f) => out.push_str(&format!("F {}\n", f)),
            Value::Text(s) => out.push_str(&format!("T {}\n", Self::escape_text(s))),
            Value::List(lst) => {
                out.push_str(&format!("L {}\n", lst.len()));
                for item in lst {
                    Self::serialize_value(item, out);
                }
            }
            Value::Object(map) => {
                out.push_str(&format!("O {}\n", map.len()));
                for (k, val) in map {
                    out.push_str(&format!("{}\n", k));
                    Self::serialize_value(val, out);
                }
            }
        }
    }

    fn deserialize_value(lines: &[&str], idx: &mut usize, line_no: usize) -> Result<Value, RunErr> {
        if *idx >= lines.len() {
            return Err(Self::err_file(format!("[Line {}] Corrupted EZE data file.", line_no)));
        }
        let cur = lines[*idx];
        *idx += 1;

        if cur == "N" {
            return Ok(Value::None);
        }
        if let Some(rest) = cur.strip_prefix("I ") {
            let n = rest.parse::<i64>().map_err(|_| Self::err_file(format!("[Line {}] Invalid int in file.", line_no)))?;
            return Ok(Value::Int(n));
        }
        if let Some(rest) = cur.strip_prefix("F ") {
            let f = rest.parse::<f64>().map_err(|_| Self::err_file(format!("[Line {}] Invalid float in file.", line_no)))?;
            return Ok(Value::Float(f));
        }
        if let Some(rest) = cur.strip_prefix("T ") {
            return Ok(Value::Text(Self::unescape_text(rest)));
        }
        if let Some(rest) = cur.strip_prefix("L ") {
            let count = rest.parse::<usize>().map_err(|_| Self::err_file(format!("[Line {}] Invalid list in file.", line_no)))?;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(Self::deserialize_value(lines, idx, line_no)?);
            }
            return Ok(Value::List(items));
        }
        if let Some(rest) = cur.strip_prefix("O ") {
            let count = rest.parse::<usize>().map_err(|_| Self::err_file(format!("[Line {}] Invalid object in file.", line_no)))?;
            let mut map = HashMap::new();
            for _ in 0..count {
                if *idx >= lines.len() {
                    return Err(Self::err_file(format!("[Line {}] Corrupted object in file.", line_no)));
                }
                let k = lines[*idx].to_string();
                *idx += 1;
                let v = Self::deserialize_value(lines, idx, line_no)?;
                map.insert(k, v);
            }
            return Ok(Value::Object(map));
        }
        Err(Self::err_file(format!("[Line {}] Unknown data tag in file.", line_no)))
    }

    fn math_add(left: Value, right: Value) -> Value {
        match (left, right) {
            (Value::Int(a), Value::Int(b)) => Value::Int(a + b),
            (Value::Int(a), Value::Float(b)) => Value::Float(a as f64 + b),
            (Value::Float(a), Value::Int(b)) => Value::Float(a + b as f64),
            (Value::Float(a), Value::Float(b)) => Value::Float(a + b),
            (a, b) => Value::Text(format!("{} {}", a, b)),
        }
    }

    fn math_sub(left: Value, right: Value, line: usize) -> Result<Value, RunErr> {
        match (left, right) {
            (Value::Int(a), Value::Int(b)) => Ok(Value::Int(a - b)),
            (a, b) => match (Self::as_f64(&a), Self::as_f64(&b)) {
                (Some(x), Some(y)) => Ok(Value::Float(x - y)),
                _ => Err(Self::err_math(format!("[Line {}] Subtraction requires numbers.", line))),
            },
        }
    }

    fn math_mul(left: Value, right: Value, line: usize) -> Result<Value, RunErr> {
        match (left, right) {
            (Value::Int(a), Value::Int(b)) => Ok(Value::Int(a * b)),
            (a, b) => match (Self::as_f64(&a), Self::as_f64(&b)) {
                (Some(x), Some(y)) => Ok(Value::Float(x * y)),
                _ => Err(Self::err_math(format!("[Line {}] Multiplication requires numbers.", line))),
            },
        }
    }

    fn math_div(left: Value, right: Value, line: usize) -> Result<Value, RunErr> {
        match (left, right) {
            (Value::Int(_), Value::Int(0)) => Err(Self::err_math(format!("[Line {}] Cannot divide by zero.", line))),
            (Value::Int(a), Value::Int(b)) => {
                if a % b == 0 {
                    Ok(Value::Int(a / b))
                } else {
                    Ok(Value::Float(a as f64 / b as f64))
                }
            }
            (a, b) => match (Self::as_f64(&a), Self::as_f64(&b)) {
                (Some(_), Some(y)) if y == 0.0 => Err(Self::err_math(format!("[Line {}] Cannot divide by zero.", line))),
                (Some(x), Some(y)) => Ok(Value::Float(x / y)),
                _ => Err(Self::err_math(format!("[Line {}] Division requires numbers.", line))),
            },
        }
    }

    fn strip_outer_group<'a>(tokens: &'a [Token], line: usize) -> Result<Option<&'a [Token]>, RunErr> {
        if tokens.len() >= 2 && !tokens[0].is_quoted && tokens[0].value.eq_ignore_ascii_case("group") {
            let mut depth = 0i32;
            for (i, t) in tokens.iter().enumerate() {
                if !t.is_quoted && t.value.eq_ignore_ascii_case("group") {
                    depth += 1;
                } else if !t.is_quoted && t.value.eq_ignore_ascii_case("ungroup") {
                    depth -= 1;
                    if depth < 0 {
                        return Err(Self::err_rt(format!("[Line {}] Unexpected 'ungroup'.", line)));
                    }
                    if depth == 0 {
                        if i == tokens.len() - 1 {
                            return Ok(Some(&tokens[1..tokens.len() - 1]));
                        }
                        return Ok(None);
                    }
                }
            }
            return Err(Self::err_rt(format!("[Line {}] Missing 'ungroup' for 'group'.", line)));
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

    fn eval_expr(&self, tokens: &[Token], line: usize) -> Result<Value, RunErr> {
        if tokens.is_empty() {
            return Ok(Value::Text(String::new()));
        }

        if tokens.len() == 1 && tokens[0].is_quoted {
            return Ok(Value::Text(tokens[0].value.clone()));
        }

        if !tokens[0].is_quoted && tokens[0].value.eq_ignore_ascii_case("text") && tokens.len() >= 2 {
            let joined: Vec<&str> = tokens[1..].iter().map(|t| t.value.as_str()).collect();
            return Ok(Value::Text(joined.join(" ")));
        }

        if let Some(inner) = Self::strip_outer_group(tokens, line)? {
            return self.eval_expr(inner, line);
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
                let left = self.eval_expr(&tokens[..i], line)?;
                let right = self.eval_expr(&tokens[i + 1..], line)?;
                return match w.as_str() {
                    "plus" => Ok(Self::math_add(left, right)),
                    "minus" => Self::math_sub(left, right, line),
                    _ => unreachable!(),
                };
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
                let left = self.eval_expr(&tokens[..i], line)?;
                let right = self.eval_expr(&tokens[i + 1..], line)?;
                return Self::math_mul(left, right, line);
            }
            if depth == 0 && w == "modulo" && i + 1 < tokens.len() && !Self::is_prev_op(tokens, i) {
                let left = self.eval_expr(&tokens[..i], line)?;
                let right = self.eval_expr(&tokens[i + 1..], line)?;
                return match (left, right) {
                    (Value::Int(_), Value::Int(0)) => Err(Self::err_math(format!("[Line {}] Cannot modulo by zero.", line))),
                    (Value::Int(a), Value::Int(b)) => Ok(Value::Int(a % b)),
                    _ => Err(Self::err_math(format!("[Line {}] 'modulo' requires integers.", line))),
                };
            }
            if depth == 0
                && w == "divided"
                && i + 2 < tokens.len()
                && !tokens[i + 1].is_quoted
                && tokens[i + 1].value.eq_ignore_ascii_case("by")
                && !Self::is_prev_op(tokens, i)
            {
                let left = self.eval_expr(&tokens[..i], line)?;
                let right = self.eval_expr(&tokens[i + 2..], line)?;
                return Self::math_div(left, right, line);
            }
        }

        if tokens.len() >= 2 && !tokens[0].is_quoted && tokens[0].value.eq_ignore_ascii_case("minus") {
            return match self.eval_expr(&tokens[1..], line)? {
                Value::Int(n) => Ok(Value::Int(-n)),
                Value::Float(f) => Ok(Value::Float(-f)),
                _ => Err(Self::err_math(format!("[Line {}] 'minus' requires a number.", line))),
            };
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
                return Ok(Value::Float(f));
            }
        }

        if tokens.len() == 3
            && !tokens[0].is_quoted
            && !tokens[1].is_quoted
            && tokens[0].value.eq_ignore_ascii_case("value")
            && tokens[1].value.eq_ignore_ascii_case("of")
        {
            return self.get_var(&tokens[2].value, line);
        }

        if tokens.len() >= 4
            && !tokens[0].is_quoted
            && !tokens[2].is_quoted
            && tokens[0].value.eq_ignore_ascii_case("item")
            && tokens[2].value.eq_ignore_ascii_case("of")
        {
            let idx_val = self.eval_expr(&tokens[1..2], line)?;
            let lst_val = self.eval_expr(&tokens[3..], line)?;
            return match (idx_val, lst_val) {
                (Value::Int(idx), Value::List(lst)) => {
                    if idx < 1 || (idx as usize) > lst.len() {
                        return Err(Self::err_rt(format!("[Line {}] List index {} out of range.", line, idx)));
                    }
                    Ok(lst[(idx - 1) as usize].clone())
                }
                _ => Err(Self::err_rt(format!("[Line {}] Invalid list access.", line))),
            };
        }

        if tokens.len() >= 3 && !tokens[0].is_quoted && !tokens[1].is_quoted && tokens[1].value.eq_ignore_ascii_case("of") {
            let prop = &tokens[0].value;
            let target = self.eval_expr(&tokens[2..], line)?;
            if prop.eq_ignore_ascii_case("length") {
                return match target {
                    Value::Text(s) => Ok(Value::Int(s.chars().count() as i64)),
                    Value::List(lst) => Ok(Value::Int(lst.len() as i64)),
                    _ => Err(Self::err_rt(format!("[Line {}] Cannot measure length.", line))),
                };
            }
            if prop.eq_ignore_ascii_case("keys") {
                return match target {
                    Value::Object(map) => {
                        let mut keys: Vec<String> = map.keys().cloned().collect();
                        keys.sort();
                        Ok(Value::List(keys.into_iter().map(Value::Text).collect()))
                    }
                    _ => Err(Self::err_rt(format!("[Line {}] 'keys of' requires an object.", line))),
                };
            }
            return match target {
                Value::List(lst) if prop.eq_ignore_ascii_case("size") => {
                    Ok(Value::Int(lst.len() as i64))
                }
                Value::Object(map) => map.get(prop).cloned().ok_or_else(|| {
                    Self::err_rt(format!("[Line {}] Object has no property '{}'.", line, prop))
                }),
                _ => Err(Self::err_rt(format!("[Line {}] Cannot read '{}'.", line, prop))),
            };
        }

        if tokens.len() == 1 {
            let w = &tokens[0].value;
            if w.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(num) = w.parse::<i64>() {
                    return Ok(Value::Int(num));
                }
            }
            if self.has_var(w) {
                return self.get_var(w, line);
            }
            return Ok(Value::Text(w.clone()));
        }

        let joined: Vec<&str> = tokens.iter().map(|t| t.value.as_str()).collect();
        Ok(Value::Text(joined.join(" ")))
    }

    fn eval_single_cond(&self, tokens: &[Token], line: usize) -> Result<bool, RunErr> {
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
            return Err(Self::err_rt(format!("[Line {}] Invalid condition '{}'.", line, joined.join(" "))));
        };

        let left_val = self.eval_expr(&tokens[..idx], line)?;
        let right_val = self.eval_expr(&tokens[idx + op_len..], line)?;

        match op {
            "gt" => match (Self::as_f64(&left_val), Self::as_f64(&right_val)) {
                (Some(a), Some(b)) => Ok(a > b),
                _ => Err(Self::err_math(format!(
                    "[Line {}] Cannot compare '{}' and '{}' using 'is greater than'. Numbers required.",
                    line, left_val, right_val
                ))),
            },
            "lt" => match (Self::as_f64(&left_val), Self::as_f64(&right_val)) {
                (Some(a), Some(b)) => Ok(a < b),
                _ => Err(Self::err_math(format!(
                    "[Line {}] Cannot compare '{}' and '{}' using 'is less than'. Numbers required.",
                    line, left_val, right_val
                ))),
            },
            "eq" => Ok(Self::values_equal(&left_val, &right_val)),
            "ne" => Ok(!Self::values_equal(&left_val, &right_val)),
            "contains" => match (&left_val, &right_val) {
                (Value::Text(hay), Value::Text(needle)) => Ok(hay.contains(needle)),
                (Value::List(lst), val) => Ok(lst.iter().any(|item| Self::values_equal(item, val))),
                _ => Err(Self::err_rt(format!("[Line {}] 'contains' requires text or a list.", line))),
            },
            "has" => match &left_val {
                Value::Object(map) => Ok(map.contains_key(&right_val.to_string())),
                _ => Err(Self::err_rt(format!("[Line {}] 'has' requires an object.", line))),
            },
            _ => unreachable!(),
        }
    }

    fn split_tokens_top(tokens: &[Token], sep: &str, line: usize) -> Result<Vec<Vec<Token>>, RunErr> {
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
                    return Err(Self::err_rt(format!("[Line {}] Unexpected 'ungroup'.", line)));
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
            return Err(Self::err_rt(format!("[Line {}] Missing 'ungroup' for 'group'.", line)));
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

    fn eval_cond_tokens(&self, tokens: &[Token], line: usize) -> Result<bool, RunErr> {
        if let Some(inner) = Self::strip_outer_group(tokens, line)? {
            return self.eval_cond_tokens(inner, line);
        }
        let or_groups = Self::split_tokens_top(tokens, "or", line)?;
        if or_groups.len() > 1 {
            for grp in or_groups {
                if self.eval_cond_tokens(&grp, line)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        let and_groups = Self::split_tokens_top(tokens, "and", line)?;
        if and_groups.len() > 1 {
            for grp in and_groups {
                if !self.eval_cond_tokens(&grp, line)? {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        self.eval_single_cond(tokens, line)
    }

    fn html_escape(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    }

    fn read_http_request(stream: &mut TcpStream) -> Option<(String, String)> {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let mut header_end = None;

        while raw.len() < 1048576 {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        break;
                    }
                }
                Err(_) => break,
            }
        }

        let hend = header_end?;
        let header_str = String::from_utf8_lossy(&raw[..hend]).to_string();
        let first_line = header_str.lines().next().unwrap_or("").to_string();
        let mut content_len = 0usize;
        for line in header_str.lines() {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }

        while raw.len() < hend + content_len {
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => raw.extend_from_slice(&buf[..n]),
            }
        }

        let body_end = (hend + content_len).min(raw.len());
        let body = String::from_utf8_lossy(&raw[hend..body_end]).to_string();
        Some((first_line, body))
    }

    fn sprites_to_value(&self) -> Value {
        let mut lst = Vec::new();
        for sp in &self.gui.sprites {
            let mut m = HashMap::new();
            m.insert(String::from("kind"), Value::Text(sp.kind.clone()));
            m.insert(String::from("x"), Value::Int(sp.x));
            m.insert(String::from("y"), Value::Int(sp.y));
            lst.push(Value::Object(m));
        }
        Value::List(lst)
    }

    fn boxes3d_to_value(&self) -> Value {
        let mut lst = Vec::new();
        for b in &self.gui.boxes3d {
            let mut m = HashMap::new();
            m.insert(String::from("x"), Value::Float(b.x));
            m.insert(String::from("y"), Value::Float(b.y));
            m.insert(String::from("z"), Value::Float(b.z));
            m.insert(String::from("w"), Value::Float(b.w));
            m.insert(String::from("h"), Value::Float(b.h));
            m.insert(String::from("d"), Value::Float(b.d));
            m.insert(String::from("color"), Value::Text(b.color.clone()));
            lst.push(Value::Object(m));
        }
        Value::List(lst)
    }

    fn gui_state_json(&self, err_msg: Option<String>, include_ui: bool) -> String {
        let mut lbl_map = HashMap::new();
        for (k, v) in &self.gui.labels {
            lbl_map.insert(k.clone(), Value::Text(v.clone()));
        }
        let mut cam_map = HashMap::new();
        cam_map.insert(String::from("x"), Value::Float(self.gui.cam_x));
        cam_map.insert(String::from("y"), Value::Float(self.gui.cam_y));
        cam_map.insert(String::from("z"), Value::Float(self.gui.cam_z));
        cam_map.insert(String::from("yaw"), Value::Float(self.gui.cam_yaw));

        let mut resp_obj = HashMap::new();
        resp_obj.insert(String::from("labels"), Value::Object(lbl_map));
        resp_obj.insert(String::from("sprites"), self.sprites_to_value());
        resp_obj.insert(String::from("boxes3d"), self.boxes3d_to_value());
        resp_obj.insert(String::from("cam3d"), Value::Object(cam_map));
        resp_obj.insert(String::from("theme"), Value::Text(self.gui.theme.clone()));
        if include_ui {
            resp_obj.insert(String::from("ui_html"), Value::Text(self.render_inner_html()));
            resp_obj.insert(String::from("has_tick"), Value::Int(if self.gui.tick_fn.is_some() { 1 } else { 0 }));
        }
        if let Some(em) = err_msg {
            resp_obj.insert(String::from("error"), Value::Text(em));
        }
        Self::to_json(&Value::Object(resp_obj))
    }

    fn render_inner_html(&self) -> String {
        let mut body_html = format!("<div class=\"title\">{}</div>\n", Self::html_escape(&self.gui.title));
        let mut in_btn_row = false;
        for (idx, w) in self.gui.widgets.iter().enumerate() {
            match w {
                GuiWidget::Button { label, .. } => {
                    if !in_btn_row {
                        body_html.push_str("<div class=\"eze-btn-row\">\n");
                        in_btn_row = true;
                    }
                    let low = label.to_lowercase();
                    let dir_attr = if low.contains("left") {
                        " data-dir=\"left\""
                    } else if low.contains("right") {
                        " data-dir=\"right\""
                    } else if low.contains("jump") {
                        " data-dir=\"jump\""
                    } else if low.contains("forward") {
                        " data-dir=\"forward\""
                    } else if low.contains("backward") {
                        " data-dir=\"backward\""
                    } else {
                        ""
                    };
                    body_html.push_str(&format!(
                        "<button class=\"eze-btn\"{} data-idx=\"{}\" onclick=\"clickBtn({})\">{}</button>\n",
                        dir_attr,
                        idx,
                        idx,
                        Self::html_escape(label)
                    ));
                }
                other => {
                    if in_btn_row {
                        body_html.push_str("</div>\n");
                        in_btn_row = false;
                    }
                    match other {
                        GuiWidget::Label { id, .. } => {
                            let txt = self.gui.labels.get(id).map(|s| s.as_str()).unwrap_or("");
                            body_html.push_str(&format!(
                                "<div class=\"eze-lbl\" id=\"lbl_{}\">{}</div>\n",
                                Self::html_escape(id),
                                Self::html_escape(txt)
                            ));
                        }
                        GuiWidget::Input { var, placeholder, masked } => {
                            let cur_val = if self.has_var(var) {
                                self.get_var(var, 0).map(|v| v.to_string()).unwrap_or_default()
                            } else {
                                String::new()
                            };
                            let itype = if *masked { "password" } else { "text" };
                            body_html.push_str(&format!(
                                "<input type=\"{}\" class=\"eze-inp\" data-var=\"{}\" value=\"{}\" placeholder=\"{}\" />\n",
                                itype,
                                Self::html_escape(var),
                                Self::html_escape(&cur_val),
                                Self::html_escape(placeholder)
                            ));
                        }
                        GuiWidget::Canvas { id, w, h } => {
                            body_html.push_str(&format!(
                                "<canvas id=\"eze_canvas\" data-id=\"{}\" width=\"{}\" height=\"{}\"></canvas>\n",
                                Self::html_escape(id),
                                w,
                                h
                            ));
                        }
                        GuiWidget::Canvas3D { id, w, h } => {
                            body_html.push_str(&format!(
                                "<canvas id=\"eze_canvas3d\" data-id=\"{}\" width=\"{}\" height=\"{}\"></canvas>\n",
                                Self::html_escape(id),
                                w,
                                h
                            ));
                        }
                        GuiWidget::Button { .. } => {}
                    }
                }
            }
        }
        if in_btn_row {
            body_html.push_str("</div>\n");
        }
        body_html
    }

    fn render_gui_html(&self) -> String {
        let inner_html = self.render_inner_html();
        let has_tick = if self.gui.tick_fn.is_some() { "true" } else { "false" };
        let init_sprites = Self::to_json(&self.sprites_to_value());
        let tmpl = r###"<!DOCTYPE html><html><head><meta charset="utf-8"><title>__TITLE__</title><style>
*{box-sizing:border-box;margin:0;padding:0;}
body{font-family:system-ui,-apple-system,sans-serif;background:#0b1120;color:#f8fafc;padding:16px;display:flex;justify-content:center;align-items:flex-start;min-height:100vh;}
.app{width:100%;max-width:520px;background:#1e293b;border:1px solid #334155;border-radius:16px;padding:18px;box-shadow:0 20px 40px rgba(0,0,0,0.45);display:flex;flex-direction:column;gap:10px;}
.title{font-size:20px;font-weight:800;color:#38bdf8;text-align:center;}
.eze-lbl{font-size:14px;font-weight:600;color:#e2e8f0;background:#0f172a;padding:9px 12px;border-radius:10px;border:1px solid #334155;text-align:center;word-break:break-word;}
.eze-inp{width:100%;padding:11px 14px;border-radius:10px;border:1px solid #475569;background:#0f172a;color:#fff;font-size:15px;outline:none;}
.eze-inp:focus{border-color:#38bdf8;}
.eze-btn-row{display:flex;gap:8px;width:100%;}
.eze-btn{flex:1;padding:11px 8px;border:none;border-radius:10px;background:linear-gradient(135deg,#0284c7,#2563eb);color:#fff;font-size:14px;font-weight:700;cursor:pointer;user-select:none;}
.eze-btn:hover{opacity:0.92;}
.eze-btn:active{transform:scale(0.97);}
canvas{width:100%;border-radius:12px;border:2px solid #334155;background:#020617;display:block;}
</style></head><body><div class="app" id="eze_app">__INNER__</div>
<script>
let HAS_TICK = __HAS_TICK__;
let CUR_THEME = "__THEME__";
let busy = false;
let heldLeft = false, heldRight = false;

function drawSprites(sprites) {
  const cv = document.getElementById('eze_canvas');
  if (!cv) return;
  const ctx = cv.getContext('2d');
  const grad = ctx.createLinearGradient(0, 0, 0, cv.height);
  if (CUR_THEME === 'sunset') {
    grad.addColorStop(0, '#4c1d95'); grad.addColorStop(0.6, '#db2777'); grad.addColorStop(1, '#f59e0b');
  } else if (CUR_THEME === 'night') {
    grad.addColorStop(0, '#020617'); grad.addColorStop(1, '#1e1b4b');
  } else if (CUR_THEME === 'castle') {
    grad.addColorStop(0, '#18181b'); grad.addColorStop(0.7, '#450a0a'); grad.addColorStop(1, '#991b1b');
  } else {
    grad.addColorStop(0, '#0c4a6e'); grad.addColorStop(0.7, '#0284c7'); grad.addColorStop(1, '#38bdf8');
  }
  ctx.fillStyle = grad;
  ctx.fillRect(0, 0, cv.width, cv.height);

  if (CUR_THEME === 'night' || CUR_THEME === 'castle') {
    ctx.fillStyle = 'rgba(255,255,255,0.5)';
    for (let i = 0; i < 28; i++) ctx.fillRect((i * 79) % cv.width, (i * 53) % (cv.height - 60), 2, 2);
  } else {
    ctx.fillStyle = 'rgba(255,255,255,0.65)';
    for (let i = 0; i < 5; i++) {
      const cx = (i * 125 + 40) % cv.width, cy = 36 + (i % 3) * 26;
      ctx.beginPath(); ctx.arc(cx, cy, 16, 0, Math.PI * 2); ctx.arc(cx + 16, cy - 6, 20, 0, Math.PI * 2); ctx.arc(cx + 34, cy, 15, 0, Math.PI * 2); ctx.fill();
    }
  }

  for (const sp of sprites) {
    ctx.save();
    ctx.translate(sp.x, sp.y);
    if (sp.kind === 'ground') {
      ctx.fillStyle = CUR_THEME === 'castle' ? '#27272a' : '#78350f';
      ctx.fillRect(-32, -18, 64, 36);
      ctx.fillStyle = CUR_THEME === 'castle' ? '#dc2626' : (CUR_THEME === 'night' ? '#0f766e' : '#16a34a');
      ctx.fillRect(-32, -18, 64, 9);
    } else if (sp.kind === 'brick') {
      ctx.fillStyle = CUR_THEME === 'castle' ? '#52525b' : '#b45309';
      ctx.fillRect(-32, -11, 64, 22);
      ctx.strokeStyle = '#18181b'; ctx.lineWidth = 2; ctx.strokeRect(-32, -11, 64, 22);
      ctx.beginPath(); ctx.moveTo(-32, 0); ctx.lineTo(32, 0); ctx.moveTo(0, -11); ctx.lineTo(0, 0); ctx.moveTo(-16, 0); ctx.lineTo(-16, 11); ctx.moveTo(16, 0); ctx.lineTo(16, 11); ctx.stroke();
    } else if (sp.kind === 'pipe') {
      ctx.fillStyle = '#15803d'; ctx.fillRect(-18, -20, 36, 48);
      ctx.fillStyle = '#22c55e'; ctx.fillRect(-22, -28, 44, 12);
      ctx.strokeStyle = '#052e16'; ctx.lineWidth = 2; ctx.strokeRect(-18, -20, 36, 48); ctx.strokeRect(-22, -28, 44, 12);
    } else if (sp.kind === 'flag') {
      ctx.fillStyle = '#cbd5e1'; ctx.fillRect(-3, -60, 6, 120);
      ctx.fillStyle = '#facc15'; ctx.beginPath(); ctx.arc(0, -63, 7, 0, Math.PI * 2); ctx.fill();
      ctx.fillStyle = '#ef4444'; ctx.beginPath(); ctx.moveTo(3, -58); ctx.lineTo(44, -44); ctx.lineTo(3, -28); ctx.closePath(); ctx.fill();
    } else if (sp.kind === 'castle') {
      ctx.fillStyle = '#475569'; ctx.fillRect(-36, -40, 72, 80);
      ctx.fillStyle = '#334155'; ctx.fillRect(-42, -52, 20, 92); ctx.fillRect(22, -52, 20, 92);
      ctx.fillStyle = '#0f172a'; ctx.beginPath(); ctx.arc(0, 22, 16, Math.PI, 0); ctx.lineTo(16, 40); ctx.lineTo(-16, 40); ctx.closePath(); ctx.fill();
    } else if (sp.kind === 'mario') {
      ctx.fillStyle = '#2563eb'; ctx.fillRect(-10, 0, 20, 12);
      ctx.fillStyle = '#78350f'; ctx.fillRect(-11, 11, 9, 5); ctx.fillRect(2, 11, 9, 5);
      ctx.fillStyle = '#fde68a'; ctx.fillRect(-9, -11, 18, 12);
      ctx.fillStyle = '#dc2626'; ctx.fillRect(-11, -16, 22, 7); ctx.fillRect(-8, -12, 18, 3);
      ctx.fillStyle = '#0f172a'; ctx.fillRect(2, -8, 3, 4);
      ctx.fillStyle = '#451a03'; ctx.fillRect(0, -3, 8, 3);
    } else if (sp.kind === 'enemy') {
      ctx.fillStyle = '#92400e'; ctx.beginPath(); ctx.arc(0, -3, 13, Math.PI, 0); ctx.lineTo(13, 5); ctx.lineTo(-13, 5); ctx.closePath(); ctx.fill();
      ctx.fillStyle = '#fde68a'; ctx.fillRect(-8, 4, 16, 6);
      ctx.fillStyle = '#0f172a'; ctx.fillRect(-10, 9, 8, 4); ctx.fillRect(2, 9, 8, 4);
      ctx.fillStyle = '#fff'; ctx.fillRect(-7, -6, 5, 6); ctx.fillRect(2, -6, 5, 6);
      ctx.fillStyle = '#000'; ctx.fillRect(-5, -4, 3, 4); ctx.fillRect(3, -4, 3, 4);
    } else if (sp.kind === 'boss') {
      ctx.fillStyle = '#15803d'; ctx.beginPath(); ctx.arc(0, -4, 24, Math.PI, 0); ctx.lineTo(24, 18); ctx.lineTo(-24, 18); ctx.closePath(); ctx.fill();
      ctx.fillStyle = '#facc15'; ctx.fillRect(-18, 8, 36, 14);
      ctx.fillStyle = '#ef4444'; ctx.beginPath(); ctx.moveTo(-22, -16); ctx.lineTo(-28, -32); ctx.lineTo(-12, -22); ctx.fill();
      ctx.beginPath(); ctx.moveTo(22, -16); ctx.lineTo(28, -32); ctx.lineTo(12, -22); ctx.fill();
      ctx.fillStyle = '#fff'; ctx.fillRect(-12, -10, 8, 8); ctx.fillRect(4, -10, 8, 8);
      ctx.fillStyle = '#dc2626'; ctx.fillRect(-10, -8, 4, 5); ctx.fillRect(6, -8, 4, 5);
    } else if (sp.kind === 'coin' || sp.kind === 'star') {
      ctx.fillStyle = '#facc15'; ctx.beginPath(); ctx.ellipse(0, 0, 9, 12, 0, 0, Math.PI * 2); ctx.fill();
      ctx.strokeStyle = '#ca8a04'; ctx.lineWidth = 2; ctx.stroke();
      ctx.fillStyle = '#fef08a'; ctx.fillRect(-2, -6, 3, 12);
    } else if (sp.kind === 'hero') {
      ctx.fillStyle = '#38bdf8'; ctx.beginPath(); ctx.arc(0, 0, 18, 0, Math.PI * 2); ctx.fill();
      ctx.fillStyle = '#0f172a'; ctx.beginPath(); ctx.roundRect(-12, -8, 24, 12, 6); ctx.fill();
      ctx.fillStyle = '#fef08a'; ctx.beginPath(); ctx.arc(-5, -2, 3, 0, Math.PI * 2); ctx.arc(5, -2, 3, 0, Math.PI * 2); ctx.fill();
    } else if (sp.kind === 'bomb') {
      ctx.fillStyle = '#ef4444'; ctx.beginPath(); ctx.arc(0, 0, 12, 0, Math.PI * 2); ctx.fill();
    }
    ctx.restore();
  }
}

function applyState(out) {
  if (out.theme) CUR_THEME = out.theme;
  if (out.ui_html !== undefined) {
    heldLeft = false; heldRight = false; heldFwd = false; heldBack = false;
    document.getElementById('eze_app').innerHTML = out.ui_html;
    HAS_TICK = !!out.has_tick;
    bindHoldButtons();
  }
  if (out.labels) {
    for (const [k, v] of Object.entries(out.labels)) {
      const el = document.getElementById('lbl_' + k);
      if (el) el.textContent = v;
    }
  }
  if (out.sprites) drawSprites(out.sprites);
  if (out.boxes3d && out.cam3d) drawScene3D(out.boxes3d, out.cam3d);
  if (out.error) alert(out.error);
}

async function clickBtn(idx) {
  const data = {};
  document.querySelectorAll('input[data-var]').forEach(el => { data[el.dataset.var] = el.value; });
  const res = await fetch('/click/' + idx, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(data)
  });
  applyState(await res.json());
}

async function triggerDir(dir) {
  const b = document.querySelector('button[data-dir="' + dir + '"]');
  if (b) await clickBtn(b.getAttribute('data-idx'));
}

function bindHoldButtons() {
  document.querySelectorAll('button[data-dir]').forEach(btn => {
    const dir = btn.dataset.dir;
    if (['left', 'right', 'forward', 'backward'].includes(dir)) {
      const setH = (v) => {
        if (dir === 'left') heldLeft = v;
        else if (dir === 'right') heldRight = v;
        else if (dir === 'forward') heldFwd = v;
        else if (dir === 'backward') heldBack = v;
      };
      btn.addEventListener('mousedown', () => setH(true));
      btn.addEventListener('mouseup', () => setH(false));
      btn.addEventListener('mouseleave', () => setH(false));
      btn.addEventListener('touchstart', (e) => { e.preventDefault(); setH(true); });
      btn.addEventListener('touchend', () => setH(false));
    }
  });
}

bindHoldButtons();

document.addEventListener('keydown', (e) => {
  if (document.activeElement && document.activeElement.tagName === 'INPUT') return;
  const hasFwd = !!document.querySelector('button[data-dir="forward"]');
  if (e.key === 'ArrowLeft' || e.key === 'a' || e.key === 'A') heldLeft = true;
  else if (e.key === 'ArrowRight' || e.key === 'd' || e.key === 'D') heldRight = true;
  else if (hasFwd && (e.key === 'ArrowUp' || e.key === 'w' || e.key === 'W')) { e.preventDefault(); heldFwd = true; }
  else if (hasFwd && (e.key === 'ArrowDown' || e.key === 's' || e.key === 'S')) { e.preventDefault(); heldBack = true; }
  else if (e.key === ' ' || (!hasFwd && (e.key === 'ArrowUp' || e.key === 'w' || e.key === 'W'))) {
    e.preventDefault();
    const b = document.querySelector('button[data-dir="jump"]');
    if (b) b.click();
  }
});
document.addEventListener('keyup', (e) => {
  if (e.key === 'ArrowLeft' || e.key === 'a' || e.key === 'A') heldLeft = false;
  else if (e.key === 'ArrowRight' || e.key === 'd' || e.key === 'D') heldRight = false;
  else if (e.key === 'ArrowUp' || e.key === 'w' || e.key === 'W') heldFwd = false;
  else if (e.key === 'ArrowDown' || e.key === 's' || e.key === 'S') heldBack = false;
});

drawSprites(__INIT_SPRITES__);

setInterval(async () => {
  if (!HAS_TICK || busy) return;
  busy = true;
  try {
    if (heldLeft) await triggerDir('left');
    if (heldRight) await triggerDir('right');
    if (heldFwd) await triggerDir('forward');
    if (heldBack) await triggerDir('backward');
    const res = await fetch('/tick', { method: 'POST' });
    applyState(await res.json());
  } catch (_) {}
  busy = false;
}, 50);

window.addEventListener('beforeunload', () => { navigator.sendBeacon('/quit'); });
</script></body></html>"###;

        tmpl.replace("__TITLE__", &Self::html_escape(&self.gui.title))
            .replace("__INNER__", &inner_html)
            .replace("__HAS_TICK__", has_tick)
            .replace("__THEME__", &self.gui.theme)
            .replace("__INIT_SPRITES__", &init_sprites)
    }

    fn launch_app_window(url: &str, w: u16, h: u16) {
        let browsers = ["brave-browser", "google-chrome", "chromium", "chromium-browser", "opera"];
        for b in browsers {
            if let Ok(_) = Command::new(b)
                .arg(format!("--app={}", url))
                .arg(format!("--window-size={},{}", w, h))
                .arg("--new-window")
                .spawn()
            {
                return;
            }
        }
        let _ = Command::new("xdg-open").arg(url).spawn();
    }

    fn run_gui_window(&mut self, line: usize) -> Result<(), RunErr> {
        if let Some(tfn) = self.gui.tick_fn.clone() {
            let _ = self.call_zero_arg_fn(&tfn, line);
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| Self::err_rt(format!("[Line {}] Cannot start GUI window: {}", line, e)))?;
        let port = listener.local_addr().map_err(|e| Self::err_rt(e.to_string()))?.port();
        let url = format!("http://127.0.0.1:{}", port);
        println!("EZE GUI Window launched at {}", url);
        Self::launch_app_window(&url, self.gui.width, self.gui.height);

        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue; };
            let Some((first_line, body)) = Self::read_http_request(&mut stream) else { continue; };

            if first_line.starts_with("POST /quit") {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
                let _ = stream.flush();
                break;
            } else if first_line.starts_with("POST /tick") {
                let mut err_msg: Option<String> = None;
                self.gui.dirty = false;
                if let Some(tfn) = self.gui.tick_fn.clone() {
                    if let Err(e) = self.call_zero_arg_fn(&tfn, line) {
                        err_msg = Some(e.msg);
                    }
                }
                let json = self.gui_state_json(err_msg, self.gui.dirty);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    json.len(),
                    json
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            } else if first_line.starts_with("POST /click/") {
                let idx_str = first_line
                    .trim_start_matches("POST /click/")
                    .split_whitespace()
                    .next()
                    .unwrap_or("");
                let mut err_msg: Option<String> = None;
                self.gui.dirty = false;
                if let Ok(idx) = idx_str.parse::<usize>() {
                    if let Ok(Value::Object(inputs)) = JsonParser::parse(&body, line) {
                        for (k, v) in inputs {
                            let parsed = match v {
                                Value::Text(ref s) => {
                                    let t = s.trim();
                                    if let Ok(n) = t.parse::<i64>() { Value::Int(n) }
                                    else if let Ok(f) = t.parse::<f64>() { Value::Float(f) }
                                    else { Value::Text(t.to_string()) }
                                }
                                other => other,
                            };
                            self.set_var(&k, parsed);
                        }
                    }
                    if let Some(GuiWidget::Button { func_name, .. }) = self.gui.widgets.get(idx).cloned() {
                        if let Err(e) = self.call_zero_arg_fn(&func_name, line) {
                            err_msg = Some(e.msg);
                        }
                    }
                }
                let json = self.gui_state_json(err_msg, self.gui.dirty);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    json.len(),
                    json
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            } else {
                let html = self.render_gui_html();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html.len(),
                    html
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        }
        Ok(())
    }

    fn send_http_html(stream: &mut std::net::TcpStream, body_text: &str) {
        let trimmed = body_text.trim_start();
        let html = if trimmed.starts_with("<!DOCTYPE") || trimmed.starts_with("<html") {
            trimmed.to_string()
        } else {
            format!(
                "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>EZE Web Server</title></head>\
                 <body style=\"font-family:sans-serif;text-align:center;margin-top:80px;background:#0f172a;color:#f8fafc;\">\
                 <h1 style=\"color:#38bdf8;\">{}</h1>\
                 <p style=\"color:#94a3b8;\">Powered by EZE Native Web Server</p>\
                 </body></html>",
                body_text
            )
        };
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            html.len(),
            html
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.flush();
    }

    fn call_zero_arg_fn(&mut self, func_name: &str, line: usize) -> Result<Value, RunErr> {
        let (params, body) = self.functions.get(func_name).cloned().ok_or_else(|| {
            Self::err_rt(format!("[Line {}] Function '{}' is not defined.", line, func_name))
        })?;
        if !params.is_empty() {
            return Err(Self::err_rt(format!(
                "[Line {}] Web handler '{}' must not require parameters.",
                line, func_name
            )));
        }
        self.scopes.push(HashMap::new());
        let res = self.exec_block_inner(&body);
        self.scopes.pop();
        match res? {
            Flow::Return(v) => Ok(v),
            _ => Ok(Value::None),
        }
    }

    pub fn exec_block(&mut self, block: &[Stmt]) -> Result<Flow, String> {
        self.exec_block_inner(block).map_err(|e| e.msg)
    }

    fn exec_block_inner(&mut self, block: &[Stmt]) -> Result<Flow, RunErr> {
        for stmt in block {
            match stmt {
                Stmt::If {
                    cond,
                    then_body,
                    else_body,
                    line,
                } => {
                    let flow = if self.eval_cond_tokens(cond, *line)? {
                        self.exec_block_inner(then_body)?
                    } else {
                        self.exec_block_inner(else_body)?
                    };
                    if !matches!(flow, Flow::Continue) {
                        return Ok(flow);
                    }
                }
                Stmt::Try {
                    try_body,
                    catches,
                    ..
                } => match self.exec_block_inner(try_body) {
                    Ok(Flow::Continue) => {}
                    Ok(other) => return Ok(other),
                    Err(err) => {
                        let mut handled = false;
                        for (catch_kind, catch_body) in catches {
                            let matches_kind = match catch_kind {
                                None => true,
                                Some(k) => k == err.kind,
                            };
                            if matches_kind {
                                self.set_var("last_error", Value::Text(err.msg.clone()));
                                let flow = self.exec_block_inner(catch_body)?;
                                if !matches!(flow, Flow::Continue) {
                                    return Ok(flow);
                                }
                                handled = true;
                                break;
                            }
                        }
                        if !handled {
                            return Err(err);
                        }
                    }
                },
                Stmt::Repeat { count, body, line } => {
                    let n = match self.eval_expr(count, *line)? {
                        Value::Int(v) if v >= 0 => v,
                        _ => {
                            return Err(Self::err_math(format!(
                                "[Line {}] Repeat count must be a non-negative number.",
                                line
                            )))
                        }
                    };
                    for _ in 0..n {
                        match self.exec_block_inner(body)? {
                            Flow::Continue | Flow::Skip => {}
                            Flow::Break => break,
                            Flow::Return(v) => return Ok(Flow::Return(v)),
                        }
                    }
                }
                Stmt::ForEach {
                    var,
                    list_expr,
                    body,
                    line,
                } => {
                    let items = match self.eval_expr(list_expr, *line)? {
                        Value::List(l) => l,
                        _ => return Err(Self::err_rt(format!("[Line {}] 'For each' requires a list.", line))),
                    };
                    for item in items {
                        self.set_var(var, item);
                        match self.exec_block_inner(body)? {
                            Flow::Continue | Flow::Skip => {}
                            Flow::Break => break,
                            Flow::Return(v) => return Ok(Flow::Return(v)),
                        }
                    }
                }
                Stmt::While { cond, body, line } => {
                    while self.eval_cond_tokens(cond, *line)? {
                        match self.exec_block_inner(body)? {
                            Flow::Continue | Flow::Skip => {}
                            Flow::Break => break,
                            Flow::Return(v) => return Ok(Flow::Return(v)),
                        }
                    }
                }
                Stmt::Define {
                    name, params, body, ..
                } => {
                    self.functions
                        .insert(name.clone(), (params.clone(), body.clone()));
                }
                Stmt::Simple { tokens, line } => {
                    let flow = self.exec_stmt(tokens, *line)?;
                    if !matches!(flow, Flow::Continue) {
                        return Ok(flow);
                    }
                }
            }
        }
        Ok(Flow::Continue)
    }

    fn exec_stmt(&mut self, tokens: &[Token], line: usize) -> Result<Flow, RunErr> {
        let cmd = tokens[0].value.to_lowercase();

        if tokens[0].is_quoted {
            return Err(Self::err_rt(format!(
                "[Line {}] Statement cannot start with quoted text.",
                line
            )));
        }

        if cmd == "popup" && tokens.len() >= 3 {
            if tokens[1].value.eq_ignore_ascii_case("info") || tokens[1].value.eq_ignore_ascii_case("error") {
                let kind = if tokens[1].value.eq_ignore_ascii_case("error") { "--error" } else { "--info" };
                let msg = self.eval_expr(&tokens[2..], line)?.to_string();
                let _ = Command::new("zenity")
                    .args([kind, "--title=EZE", &format!("--text={}", msg)])
                    .status();
            } else if tokens[1].value.eq_ignore_ascii_case("ask")
                && tokens.len() >= 5
                && !tokens[tokens.len() - 2].is_quoted
                && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("into")
            {
                let prompt = self.eval_expr(&tokens[2..tokens.len() - 2], line)?.to_string();
                let target = &tokens[tokens.len() - 1].value;
                let out = Command::new("zenity")
                    .args(["--entry", "--title=EZE", &format!("--text={}", prompt)])
                    .output()
                    .map_err(|e| Self::err_rt(format!("[Line {}] Zenity error: {}", line, e)))?;
                let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
                let val = if let Ok(n) = txt.parse::<i64>() { Value::Int(n) }
                          else if let Ok(f) = txt.parse::<f64>() { Value::Float(f) }
                          else { Value::Text(txt) };
                self.set_var(target, val);
            } else {
                return Err(Self::err_rt(format!("[Line {}] Use: Popup info <text>. | Popup error <text>. | Popup ask <prompt> into <var>.", line)));
            }
            return Ok(Flow::Continue);
        } else if cmd == "open" && tokens.len() >= 3 && tokens[1].value.eq_ignore_ascii_case("window") {
            let mut size_idx = None;
            for i in 2..tokens.len() {
                if !tokens[i].is_quoted && tokens[i].value.eq_ignore_ascii_case("size") {
                    size_idx = Some(i);
                    break;
                }
            }
            let (title, w, h) = match size_idx {
                Some(si) if si + 3 < tokens.len() && tokens[si + 2].value.eq_ignore_ascii_case("by") => {
                    let t = self.eval_expr(&tokens[2..si], line)?.to_string();
                    let wv = match self.eval_expr(&tokens[si + 1..si + 2], line)? {
                        Value::Int(n) if n >= 200 => n as u16,
                        _ => 440,
                    };
                    let hv = match self.eval_expr(&tokens[si + 3..si + 4], line)? {
                        Value::Int(n) if n >= 150 => n as u16,
                        _ => 520,
                    };
                    (t, wv, hv)
                }
                _ => (self.eval_expr(&tokens[2..], line)?.to_string(), 440, 520),
            };
            self.gui = GuiState::new();
            self.gui.title = title;
            self.gui.width = w;
            self.gui.height = h;
            return Ok(Flow::Continue);
        } else if cmd == "show" && tokens.len() == 2 && !tokens[1].is_quoted && tokens[1].value.eq_ignore_ascii_case("window") {
            self.run_gui_window(line)?;
            return Ok(Flow::Continue);
        } else if cmd == "add" && tokens.len() >= 5 && tokens[1].value.eq_ignore_ascii_case("label") && !tokens[3].is_quoted && tokens[3].value.eq_ignore_ascii_case("saying") {
            let id = tokens[2].value.clone();
            let text = self.eval_expr(&tokens[4..], line)?.to_string();
            self.gui.labels.insert(id.clone(), text.clone());
            self.gui.widgets.push(GuiWidget::Label { id, text });
            return Ok(Flow::Continue);
        } else if cmd == "add" && tokens.len() >= 3 && tokens[1].value.eq_ignore_ascii_case("input") {
            let var = tokens[2].value.clone();
            let placeholder = if tokens.len() >= 5 && !tokens[3].is_quoted && tokens[3].value.eq_ignore_ascii_case("placeholder") {
                self.eval_expr(&tokens[4..], line)?.to_string()
            } else {
                var.clone()
            };
            if !self.has_var(&var) {
                self.set_var(&var, Value::Text(String::new()));
            }
            self.gui.widgets.push(GuiWidget::Input { var, placeholder, masked: false });
            return Ok(Flow::Continue);
        } else if cmd == "add" && tokens.len() >= 5 && tokens[1].value.eq_ignore_ascii_case("button") && !tokens[tokens.len() - 2].is_quoted && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("calling") {
            let label = self.eval_expr(&tokens[2..tokens.len() - 2], line)?.to_string();
            let func_name = tokens[tokens.len() - 1].value.clone();
            self.gui.widgets.push(GuiWidget::Button { label, func_name });
            return Ok(Flow::Continue);
        } else if cmd == "set" && tokens.len() >= 5 && !tokens[1].is_quoted && tokens[1].value.eq_ignore_ascii_case("label") && !tokens[3].is_quoted && tokens[3].value.eq_ignore_ascii_case("to") {
            let id = tokens[2].value.clone();
            let val = self.eval_expr(&tokens[4..], line)?.to_string();
            self.gui.labels.insert(id, val);
            return Ok(Flow::Continue);
        } else if cmd == "add" && tokens.len() == 7 && tokens[1].value.eq_ignore_ascii_case("canvas") && tokens[3].value.eq_ignore_ascii_case("size") && tokens[5].value.eq_ignore_ascii_case("by") {
            let id = tokens[2].value.clone();
            let wv = match self.eval_expr(&tokens[4..5], line)? {
                Value::Int(n) if n >= 100 => n as u16,
                _ => 420,
            };
            let hv = match self.eval_expr(&tokens[6..7], line)? {
                Value::Int(n) if n >= 100 => n as u16,
                _ => 320,
            };
            self.gui.widgets.push(GuiWidget::Canvas { id, w: wv, h: hv });
            return Ok(Flow::Continue);
        } else if cmd == "add" && tokens.len() == 7 && tokens[1].value.eq_ignore_ascii_case("canvas3d") && tokens[3].value.eq_ignore_ascii_case("size") && tokens[5].value.eq_ignore_ascii_case("by") {
            let id = tokens[2].value.clone();
            let wv = match self.eval_expr(&tokens[4..5], line)? { Value::Int(n) if n >= 100 => n as u16, _ => 480 };
            let hv = match self.eval_expr(&tokens[6..7], line)? { Value::Int(n) if n >= 100 => n as u16, _ => 340 };
            self.gui.widgets.push(GuiWidget::Canvas3D { id, w: wv, h: hv });
            return Ok(Flow::Continue);
        } else if cmd == "clear" && tokens.len() == 2 && tokens[1].value.eq_ignore_ascii_case("3d") {
            self.gui.boxes3d.clear();
            return Ok(Flow::Continue);
        } else if cmd == "set" && tokens.len() >= 9 && !tokens[1].is_quoted && tokens[1].value.eq_ignore_ascii_case("camera") && tokens[2].value.eq_ignore_ascii_case("at") {
            let and1 = tokens.iter().position(|t| !t.is_quoted && t.value.eq_ignore_ascii_case("and"));
            let ang = tokens.iter().position(|t| !t.is_quoted && t.value.eq_ignore_ascii_case("angle"));
            let (Some(a1), Some(ai)) = (and1, ang) else {
                return Err(Self::err_rt(format!("[Line {}] Use: Set camera at <x> and <y> and <z> angle <deg>.", line)));
            };
            let and2 = tokens[a1 + 1..ai].iter().position(|t| !t.is_quoted && t.value.eq_ignore_ascii_case("and")).map(|p| p + a1 + 1);
            let Some(a2) = and2 else {
                return Err(Self::err_rt(format!("[Line {}] Missing second 'and' in Set camera.", line)));
            };
            self.gui.cam_x = Self::as_f64(&self.eval_expr(&tokens[3..a1], line)?).unwrap_or(0.0);
            self.gui.cam_y = Self::as_f64(&self.eval_expr(&tokens[a1 + 1..a2], line)?).unwrap_or(80.0);
            self.gui.cam_z = Self::as_f64(&self.eval_expr(&tokens[a2 + 1..ai], line)?).unwrap_or(-200.0);
            self.gui.cam_yaw = Self::as_f64(&self.eval_expr(&tokens[ai + 1..], line)?).unwrap_or(0.0);
            return Ok(Flow::Continue);
        } else if cmd == "draw" && tokens.len() >= 15 && tokens[1].value.eq_ignore_ascii_case("box") && tokens[2].value.eq_ignore_ascii_case("at") {
            let sz = tokens.iter().position(|t| !t.is_quoted && t.value.eq_ignore_ascii_case("size"));
            let col = tokens.iter().position(|t| !t.is_quoted && t.value.eq_ignore_ascii_case("color"));
            let (Some(si), Some(ci)) = (sz, col) else {
                return Err(Self::err_rt(format!("[Line {}] Use: Draw box at x and y and z size w and h and d color \"red\".", line)));
            };
            let pos_parts = Self::split_tokens(&tokens[3..si], "and");
            let size_parts = Self::split_tokens(&tokens[si + 1..ci], "and");
            if pos_parts.len() != 3 || size_parts.len() != 3 {
                return Err(Self::err_rt(format!("[Line {}] 'Draw box' needs 3 coordinates and 3 sizes.", line)));
            }
            let x = Self::as_f64(&self.eval_expr(&pos_parts[0], line)?).unwrap_or(0.0);
            let y = Self::as_f64(&self.eval_expr(&pos_parts[1], line)?).unwrap_or(0.0);
            let z = Self::as_f64(&self.eval_expr(&pos_parts[2], line)?).unwrap_or(0.0);
            let w = Self::as_f64(&self.eval_expr(&size_parts[0], line)?).unwrap_or(20.0);
            let h = Self::as_f64(&self.eval_expr(&size_parts[1], line)?).unwrap_or(20.0);
            let d = Self::as_f64(&self.eval_expr(&size_parts[2], line)?).unwrap_or(20.0);
            let color = self.eval_expr(&tokens[ci + 1..], line)?.to_string().to_lowercase();
            self.gui.boxes3d.push(Box3D { x, y, z, w, h, d, color });
            return Ok(Flow::Continue);
        } else if cmd == "step" && tokens.len() >= 8 && tokens[1].value.eq_ignore_ascii_case("forward") && tokens[3].value.eq_ignore_ascii_case("and") {
            let ang = tokens.iter().position(|t| !t.is_quoted && t.value.eq_ignore_ascii_case("angle"));
            let byp = tokens.iter().position(|t| !t.is_quoted && t.value.eq_ignore_ascii_case("by"));
            let (Some(ai), Some(bi)) = (ang, byp) else {
                return Err(Self::err_rt(format!("[Line {}] Use: Step forward xv and zv angle yaw by dist.", line)));
            };
            let xv = &tokens[2].value;
            let zv = &tokens[4].value;
            let yaw = Self::as_f64(&self.eval_expr(&tokens[ai + 1..bi], line)?).unwrap_or(0.0);
            let dist = Self::as_f64(&self.eval_expr(&tokens[bi + 1..], line)?).unwrap_or(0.0);
            let rad = yaw.to_radians();
            let cur_x = Self::as_f64(&self.get_var(xv, line)?).unwrap_or(0.0);
            let cur_z = Self::as_f64(&self.get_var(zv, line)?).unwrap_or(0.0);
            self.set_var(xv, Value::Float(cur_x + dist * rad.sin()));
            self.set_var(zv, Value::Float(cur_z + dist * rad.cos()));
            return Ok(Flow::Continue);
        } else if cmd == "clear" && tokens.len() == 2 && tokens[1].value.eq_ignore_ascii_case("window") {
            self.gui.widgets.clear();
            self.gui.labels.clear();
            self.gui.sprites.clear();
            self.gui.boxes3d.clear();
            self.gui.tick_fn = None;
            self.gui.dirty = true;
            return Ok(Flow::Continue);
        } else if cmd == "set" && tokens.len() >= 3 && !tokens[1].is_quoted && tokens[1].value.eq_ignore_ascii_case("theme") {
            self.gui.theme = self.eval_expr(&tokens[2..], line)?.to_string().to_lowercase();
            self.gui.dirty = true;
            return Ok(Flow::Continue);
        } else if cmd == "add" && tokens.len() >= 3 && tokens[1].value.eq_ignore_ascii_case("password") {
            let var = tokens[2].value.clone();
            let placeholder = if tokens.len() >= 5 && !tokens[3].is_quoted && tokens[3].value.eq_ignore_ascii_case("placeholder") {
                self.eval_expr(&tokens[4..], line)?.to_string()
            } else {
                String::from("Password")
            };
            if !self.has_var(&var) {
                self.set_var(&var, Value::Text(String::new()));
            }
            self.gui.widgets.push(GuiWidget::Input { var, placeholder, masked: true });
            return Ok(Flow::Continue);
        } else if cmd == "clear" && tokens.len() == 2 && tokens[1].value.eq_ignore_ascii_case("canvas") {
            self.gui.sprites.clear();
            return Ok(Flow::Continue);
        } else if cmd == "on" && tokens.len() == 4 && tokens[1].value.eq_ignore_ascii_case("tick") && tokens[2].value.eq_ignore_ascii_case("calling") {
            self.gui.tick_fn = Some(tokens[3].value.clone());
            return Ok(Flow::Continue);
        } else if cmd == "draw" && tokens.len() >= 6 && tokens[2].value.eq_ignore_ascii_case("at") {
            let kind = tokens[1].value.to_lowercase();
            let mut and_idx = None;
            for i in 3..tokens.len() - 1 {
                if !tokens[i].is_quoted && tokens[i].value.eq_ignore_ascii_case("and") {
                    and_idx = Some(i);
                    break;
                }
            }
            let Some(ai) = and_idx else {
                return Err(Self::err_rt(format!("[Line {}] Use: Draw <kind> at <x> and <y>.", line)));
            };
            let xv = Self::as_f64(&self.eval_expr(&tokens[3..ai], line)?).ok_or_else(|| {
                Self::err_math(format!("[Line {}] X coordinate must be a number.", line))
            })? as i64;
            let yv = Self::as_f64(&self.eval_expr(&tokens[ai + 1..], line)?).ok_or_else(|| {
                Self::err_math(format!("[Line {}] Y coordinate must be a number.", line))
            })? as i64;
            self.gui.sprites.push(Sprite { kind, x: xv, y: yv });
            return Ok(Flow::Continue);
        }

        if cmd == "stop" && tokens.len() == 2 && tokens[1].value.eq_ignore_ascii_case("loop") {
            return Ok(Flow::Break);
        } else if cmd == "skip" && tokens.len() == 1 {
            return Ok(Flow::Skip);
        } else if cmd == "clear" && tokens.len() == 2 && tokens[1].value.eq_ignore_ascii_case("screen") {
            print!("\x1B[2J\x1B[1;1H");
            io::stdout().flush().ok();
        } else if cmd == "wait"
            && tokens.len() >= 3
            && (tokens.last().unwrap().value.eq_ignore_ascii_case("seconds")
                || tokens.last().unwrap().value.eq_ignore_ascii_case("second"))
        {
            let val = self.eval_expr(&tokens[1..tokens.len() - 1], line)?;
            match Self::as_f64(&val) {
                Some(secs) if secs >= 0.0 => thread::sleep(Duration::from_secs_f64(secs)),
                _ => return Err(Self::err_math(format!("[Line {}] 'Wait' requires a non-negative number.", line))),
            }
        } else if cmd == "get"
            && tokens.len() == 4
            && tokens[1].value.eq_ignore_ascii_case("time")
            && tokens[2].value.eq_ignore_ascii_case("into")
        {
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            self.set_var(&tokens[3].value, Value::Int(secs));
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
                return Err(Self::err_rt(format!("[Line {}] Use: Get property <key> of <obj> into <var>.", line)));
            };
            let key_val = self.eval_expr(&tokens[2..oi], line)?.to_string();
            let obj_val = self.eval_expr(&tokens[oi + 1..tokens.len() - 2], line)?;
            let target = &tokens[tokens.len() - 1].value;
            match obj_val {
                Value::Object(map) => {
                    let v = map.get(&key_val).cloned().ok_or_else(|| {
                        Self::err_rt(format!("[Line {}] Object has no property '{}'.", line, key_val))
                    })?;
                    self.set_var(target, v);
                }
                _ => return Err(Self::err_rt(format!("[Line {}] Target is not an object.", line))),
            }
        } else if cmd == "fetch"
            && tokens.len() >= 5
            && !tokens[tokens.len() - 2].is_quoted
            && tokens[words_len_minus2(tokens)].value.eq_ignore_ascii_case("into")
        {
            let target = &tokens[tokens.len() - 1].value;
            let body = &tokens[1..tokens.len() - 2];
            let url = if !body[0].is_quoted && body[0].value.eq_ignore_ascii_case("site") && body.len() >= 2 {
                let mut path_idx = None;
                for (i, t) in body.iter().enumerate().skip(1) {
                    if !t.is_quoted && t.value.eq_ignore_ascii_case("path") {
                        path_idx = Some(i);
                        break;
                    }
                }
                match path_idx {
                    Some(pi) => {
                        let domain: Vec<&str> = body[1..pi].iter().map(|t| t.value.as_str()).collect();
                        let path: Vec<&str> = body[pi + 1..].iter().map(|t| t.value.as_str()).collect();
                        format!("https://{}/{}", domain.join("."), path.join("/"))
                    }
                    None => {
                        let domain: Vec<&str> = body[1..].iter().map(|t| t.value.as_str()).collect();
                        format!("https://{}", domain.join("."))
                    }
                }
            } else if !body[0].is_quoted && body[0].value.eq_ignore_ascii_case("local") && body.len() >= 2 {
                let port = match self.eval_expr(&body[1..2], line)? {
                    Value::Int(p) if (1..=65535).contains(&p) => p,
                    _ => return Err(Self::err_rt(format!("[Line {}] Invalid local port.", line))),
                };
                if body.len() >= 4 && !body[2].is_quoted && body[2].value.eq_ignore_ascii_case("path") {
                    let path: Vec<&str> = body[3..].iter().map(|t| t.value.as_str()).collect();
                    format!("http://127.0.0.1:{}/{}", port, path.join("/"))
                } else {
                    format!("http://127.0.0.1:{}/", port)
                }
            } else {
                return Err(Self::err_rt(format!(
                    "[Line {}] Use: Fetch site <domain words> [path <parts>] into <var>. or Fetch local <port> into <var>.",
                    line
                )));
            };

            let output = Command::new("curl")
                .args(["-sSfL", "--max-time", "10", &url])
                .output()
                .map_err(|e| Self::err_net(format!("[Line {}] Failed to run curl: {}", line, e)))?;
            if !output.status.success() {
                return Err(Self::err_net(format!(
                    "[Line {}] Network fetch failed for '{}'.",
                    line, url
                )));
            }
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            self.set_var(target, Value::Text(text));
        } else if cmd == "parse"
            && tokens.len() == 5
            && tokens[1].value.eq_ignore_ascii_case("json")
            && tokens[3].value.eq_ignore_ascii_case("into")
        {
            let raw = self.get_var(&tokens[2].value, line)?;
            let json_str = match raw {
                Value::Text(s) => s,
                _ => return Err(Self::err_rt(format!("[Line {}] '{}' must be text to parse JSON.", line, tokens[2].value))),
            };
            let parsed = JsonParser::parse(&json_str, line)?;
            self.set_var(&tokens[4].value, parsed);
        } else if cmd == "make"
            && tokens.len() >= 5
            && !tokens[1].is_quoted
            && tokens[1].value.eq_ignore_ascii_case("json")
            && !tokens[2].is_quoted
            && tokens[2].value.eq_ignore_ascii_case("from")
            && !tokens[tokens.len() - 2].is_quoted
            && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("into")
        {
            let val = self.eval_expr(&tokens[3..tokens.len() - 2], line)?;
            let target = &tokens[tokens.len() - 1].value;
            self.set_var(target, Value::Text(Self::to_json(&val)));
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
                return Err(Self::err_rt(format!("[Line {}] Use: Split <text> by <sep> into <list>.", line)));
            };
            let src_val = self.eval_expr(&tokens[1..bi], line)?;
            let sep_val = self.eval_expr(&tokens[bi + 1..tokens.len() - 2], line)?;
            let target = &tokens[tokens.len() - 1].value;
            match (src_val, sep_val) {
                (Value::Text(s), Value::Text(sep)) => {
                    let parts: Vec<Value> = if sep.is_empty() {
                        s.chars().map(|c| Value::Text(c.to_string())).collect()
                    } else {
                        s.split(&sep).map(|p| Value::Text(p.to_string())).collect()
                    };
                    self.set_var(target, Value::List(parts));
                }
                _ => return Err(Self::err_rt(format!("[Line {}] 'Split' requires text values.", line))),
            }
        } else if cmd == "start"
            && tokens.len() >= 7
            && tokens[1].value.eq_ignore_ascii_case("server")
            && tokens[2].value.eq_ignore_ascii_case("on")
            && tokens[3].value.eq_ignore_ascii_case("port")
        {
            let port_val = self.eval_expr(&tokens[4..5], line)?;
            let port = match port_val {
                Value::Int(p) if (1..=65535).contains(&p) => p as u16,
                _ => return Err(Self::err_rt(format!("[Line {}] Invalid port number.", line))),
            };
            let addr = format!("127.0.0.1:{}", port);
            let listener = TcpListener::bind(&addr)
                .map_err(|e| Self::err_net(format!("[Line {}] Cannot start server on {}: {}", line, addr, e)))?;
            println!("EZE Web Server running at http://{} (Press Ctrl+C to stop)", addr);

            if tokens[5].value.eq_ignore_ascii_case("saying") {
                let msg = self.eval_expr(&tokens[6..], line)?.to_string();
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue; };
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("GET /favicon.ico") {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        continue;
                    }
                    Self::send_http_html(&mut stream, &msg);
                }
            } else if tokens[5].value.eq_ignore_ascii_case("using") && tokens.len() == 7 {
                let handler = tokens[6].value.clone();
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue; };
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("GET /favicon.ico") {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        continue;
                    }
                    let res = self.call_zero_arg_fn(&handler, line)?;
                    Self::send_http_html(&mut stream, &res.to_string());
                }
            } else {
                return Err(Self::err_rt(format!(
                    "[Line {}] Use: Start server on port <port> saying <text>. or using <function>.",
                    line
                )));
            }
        } else if cmd == "say" {
            let parts: Vec<&str> = tokens[1..].iter().map(|t| t.value.as_str()).collect();
            println!("{}", parts.join(" "));
        } else if cmd == "show" {
            let expr_toks = &tokens[1..];
            if expr_toks.len() == 1
                && !expr_toks[0].is_quoted
                && !expr_toks[0].value.chars().all(|c| c.is_ascii_digit())
                && !self.has_var(&expr_toks[0].value)
            {
                return Err(Self::err_rt(format!(
                    "[Line {}] Variable '{}' is not defined.",
                    line, expr_toks[0].value
                )));
            }
            println!("{}", self.eval_expr(expr_toks, line)?);
        } else if cmd == "ask" {
            if tokens.len() == 2 {
                print!("> ");
                io::stdout().flush().ok();
                let mut input = String::new();
                io::stdin().read_line(&mut input).map_err(|e| Self::err_rt(e.to_string()))?;
                let trimmed = input.trim();
                let val = if let Ok(num) = trimmed.parse::<i64>() {
                    Value::Int(num)
                } else if let Ok(f) = trimmed.parse::<f64>() {
                    Value::Float(f)
                } else {
                    Value::Text(trimmed.to_string())
                };
                self.set_var(&tokens[1].value, val);
            } else if tokens.len() == 3 && tokens[1].value.eq_ignore_ascii_case("number") {
                loop {
                    print!("> ");
                    io::stdout().flush().ok();
                    let mut input = String::new();
                    io::stdin().read_line(&mut input).map_err(|e| Self::err_rt(e.to_string()))?;
                    let trimmed = input.trim();
                    if let Ok(num) = trimmed.parse::<i64>() {
                        self.set_var(&tokens[2].value, Value::Int(num));
                        break;
                    }
                    if let Ok(f) = trimmed.parse::<f64>() {
                        self.set_var(&tokens[2].value, Value::Float(f));
                        break;
                    }
                    println!("Please enter a valid number.");
                }
            } else {
                return Err(Self::err_rt(format!(
                    "[Line {}] Use: Ask <variable>. or Ask number <variable>.",
                    line
                )));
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
                    return Err(Self::err_rt(format!("[Line {}] Use: Set property <key> of <obj> to <value>.", line)));
                };
                let key_str = self.eval_expr(&tokens[2..oi], line)?.to_string();
                let val = self.eval_expr(&tokens[ti + 1..], line)?;
                self.set_nested_prop(&tokens[oi + 1..ti], &key_str, val, line)?;
            } else if tokens.len() >= 6 && !tokens[2].is_quoted && tokens[2].value.eq_ignore_ascii_case("of") {
                let mut to_idx = None;
                for i in 4..tokens.len() {
                    if !tokens[i].is_quoted && tokens[i].value.eq_ignore_ascii_case("to") {
                        to_idx = Some(i);
                        break;
                    }
                }
                let Some(ti) = to_idx else {
                    return Err(Self::err_rt(format!("[Line {}] Expected 'to' in Set.", line)));
                };
                let val = self.eval_expr(&tokens[ti + 1..], line)?;
                self.set_nested_prop(&tokens[3..ti], &tokens[1].value, val, line)?;
            } else if tokens.len() >= 4 && !tokens[2].is_quoted && tokens[2].value.eq_ignore_ascii_case("to") {
                let val = self.eval_expr(&tokens[3..], line)?;
                self.set_var(&tokens[1].value, val);
            } else {
                return Err(Self::err_rt(format!(
                    "[Line {}] Use: Set <var> to <value>. or Set <field> of <obj> to <value>.",
                    line
                )));
            }
        } else if cmd == "make"
            && tokens.len() == 3
            && (tokens[2].value.eq_ignore_ascii_case("uppercase")
                || tokens[2].value.eq_ignore_ascii_case("lowercase"))
        {
            match self.get_var(&tokens[1].value, line)? {
                Value::Text(s) => {
                    let res = if tokens[2].value.eq_ignore_ascii_case("uppercase") {
                        s.to_uppercase()
                    } else {
                        s.to_lowercase()
                    };
                    self.set_var(&tokens[1].value, Value::Text(res));
                }
                _ => return Err(Self::err_rt(format!("[Line {}] '{}' must be text.", line, tokens[1].value))),
            }
        } else if cmd == "add"
            && tokens.len() >= 4
            && !tokens[tokens.len() - 2].is_quoted
            && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("to")
        {
            let val = self.eval_expr(&tokens[1..tokens.len() - 2], line)?;
            let var_name = &tokens[tokens.len() - 1].value;
            let cur = self.get_var(var_name, line)?;
            if Self::as_f64(&cur).is_none() || Self::as_f64(&val).is_none() {
                return Err(Self::err_math(format!("[Line {}] 'Add' requires numbers.", line)));
            }
            self.set_var(var_name, Self::math_add(cur, val));
        } else if cmd == "subtract"
            && tokens.len() >= 4
            && !tokens[tokens.len() - 2].is_quoted
            && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("from")
        {
            let val = self.eval_expr(&tokens[1..tokens.len() - 2], line)?;
            let var_name = &tokens[tokens.len() - 1].value;
            let cur = self.get_var(var_name, line)?;
            let res = Self::math_sub(cur, val, line)?;
            self.set_var(var_name, res);
        } else if cmd == "multiply"
            && tokens.len() >= 4
            && !tokens[2].is_quoted
            && tokens[2].value.eq_ignore_ascii_case("by")
        {
            let val = self.eval_expr(&tokens[3..], line)?;
            let cur = self.get_var(&tokens[1].value, line)?;
            let res = Self::math_mul(cur, val, line)?;
            self.set_var(&tokens[1].value, res);
        } else if cmd == "divide"
            && tokens.len() >= 4
            && !tokens[2].is_quoted
            && tokens[2].value.eq_ignore_ascii_case("by")
        {
            let val = self.eval_expr(&tokens[3..], line)?;
            let cur = self.get_var(&tokens[1].value, line)?;
            let res = Self::math_div(cur, val, line)?;
            self.set_var(&tokens[1].value, res);
        } else if cmd == "create" && tokens.len() >= 3 && !tokens[1].is_quoted && tokens[1].value.eq_ignore_ascii_case("list") {
            let mut items = Vec::new();
            if tokens.len() >= 5 && !tokens[3].is_quoted && tokens[3].value.eq_ignore_ascii_case("with") {
                for raw in Self::split_tokens(&tokens[4..], "and") {
                    items.push(self.eval_expr(&raw, line)?);
                }
            } else if tokens.len() != 3 {
                return Err(Self::err_rt(format!("[Line {}] Use: Create list <name> [with a and b].", line)));
            }
            self.set_var(&tokens[2].value, Value::List(items));
        } else if cmd == "create" && tokens.len() == 3 && tokens[1].value.eq_ignore_ascii_case("object") {
            self.set_var(&tokens[2].value, Value::Object(HashMap::new()));
        } else if cmd == "put"
            && tokens.len() >= 4
            && !tokens[tokens.len() - 2].is_quoted
            && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("into")
        {
            let val = self.eval_expr(&tokens[1..tokens.len() - 2], line)?;
            let list_name = &tokens[tokens.len() - 1].value;
            match self.get_var_mut(list_name, line)? {
                Value::List(lst) => lst.push(val),
                _ => return Err(Self::err_rt(format!("[Line {}] '{}' is not a list.", line, list_name))),
            }
        } else if cmd == "remove"
            && tokens.len() == 5
            && tokens[1].value.eq_ignore_ascii_case("item")
            && tokens[3].value.eq_ignore_ascii_case("from")
        {
            let idx = match self.eval_expr(&tokens[2..3], line)? {
                Value::Int(n) => n,
                _ => return Err(Self::err_math(format!("[Line {}] Index must be a number.", line))),
            };
            let list_name = &tokens[4].value;
            match self.get_var_mut(list_name, line)? {
                Value::List(lst) => {
                    if idx < 1 || (idx as usize) > lst.len() {
                        return Err(Self::err_rt(format!("[Line {}] List index {} out of range.", line, idx)));
                    }
                    lst.remove((idx - 1) as usize);
                }
                _ => return Err(Self::err_rt(format!("[Line {}] '{}' is not a list.", line, list_name))),
            }
        } else if cmd == "replace"
            && tokens.len() >= 7
            && tokens[1].value.eq_ignore_ascii_case("item")
            && tokens[3].value.eq_ignore_ascii_case("of")
            && tokens[5].value.eq_ignore_ascii_case("with")
        {
            let idx = match self.eval_expr(&tokens[2..3], line)? {
                Value::Int(n) => n,
                _ => return Err(Self::err_math(format!("[Line {}] Index must be a number.", line))),
            };
            let new_val = self.eval_expr(&tokens[6..], line)?;
            let list_name = &tokens[4].value;
            match self.get_var_mut(list_name, line)? {
                Value::List(lst) => {
                    if idx < 1 || (idx as usize) > lst.len() {
                        return Err(Self::err_rt(format!("[Line {}] List index {} out of range.", line, idx)));
                    }
                    lst[(idx - 1) as usize] = new_val;
                }
                _ => return Err(Self::err_rt(format!("[Line {}] '{}' is not a list.", line, list_name))),
            }
        } else if cmd == "pick"
            && tokens.len() == 8
            && tokens[1].value.eq_ignore_ascii_case("random")
            && tokens[2].value.eq_ignore_ascii_case("from")
            && tokens[4].value.eq_ignore_ascii_case("to")
            && tokens[6].value.eq_ignore_ascii_case("into")
        {
            let low = self.eval_expr(&tokens[3..4], line)?;
            let high = self.eval_expr(&tokens[5..6], line)?;
            match (low, high) {
                (Value::Int(l), Value::Int(h)) if l <= h => {
                    let span = (h - l + 1) as u64;
                    let picked = l + (self.next_random() % span) as i64;
                    self.set_var(&tokens[7].value, Value::Int(picked));
                }
                _ => {
                    return Err(Self::err_math(format!(
                        "[Line {}] 'Pick random' needs valid min and max numbers.",
                        line
                    )))
                }
            }
        } else if cmd == "use" && tokens.len() == 2 {
            let mod_name = tokens[1].value.clone();
            let candidate = self.base_dir.join(format!("{}.eze", mod_name));
            let mod_path = fs::canonicalize(&candidate).map_err(|_| {
                Self::err_file(format!("[Line {}] Module '{}.eze' not found.", line, mod_name))
            })?;
            if self.loaded_modules.contains(&mod_path) {
                return Ok(Flow::Continue);
            }
            self.loaded_modules.insert(mod_path.clone());
            let mod_code = fs::read_to_string(&mod_path)
                .map_err(|e| Self::err_file(format!("[Line {}] Cannot read module: {}", line, e)))?;
            let sentences = tokenize(&mod_code).map_err(Self::err_rt)?;
            let (ast, _) = parse_block(&sentences, 0, &[]).map_err(Self::err_rt)?;

            let mut mod_funcs = HashMap::new();
            let mut non_defs = Vec::new();
            for s in ast {
                if let Stmt::Define { name, params, body, .. } = s {
                    mod_funcs.insert(name.clone(), (params.clone(), body.clone()));
                    self.functions.entry(name).or_insert((params, body));
                } else {
                    non_defs.push(s);
                }
            }
            self.modules.insert(mod_name, mod_funcs);
            self.exec_block_inner(&non_defs)?;
        } else if cmd == "give" && tokens.len() >= 3 && tokens[1].value.eq_ignore_ascii_case("back") {
            let ret = self.eval_expr(&tokens[2..], line)?;
            return Ok(Flow::Return(ret));
        } else if cmd == "call" && tokens.len() >= 2 {
            let mut target_var: Option<String> = None;
            let mut slice_end = tokens.len();
            if tokens.len() >= 4
                && !tokens[tokens.len() - 2].is_quoted
                && tokens[tokens.len() - 2].value.eq_ignore_ascii_case("into")
            {
                target_var = Some(tokens[tokens.len() - 1].value.clone());
                slice_end -= 2;
            }
            let call_toks = &tokens[..slice_end];
            let func_name = &call_toks[1].value;

            let (params, body, arg_start) = if call_toks.len() >= 4
                && !call_toks[2].is_quoted
                && call_toks[2].value.eq_ignore_ascii_case("from")
            {
                let mod_name = &call_toks[3].value;
                let mod_map = self.modules.get(mod_name).ok_or_else(|| {
                    Self::err_rt(format!("[Line {}] Module '{}' is not loaded.", line, mod_name))
                })?;
                let (p, b) = mod_map.get(func_name).cloned().ok_or_else(|| {
                    Self::err_rt(format!("[Line {}] Function '{}' not found in module '{}'.", line, func_name, mod_name))
                })?;
                (p, b, 4)
            } else {
                let (p, b) = self.functions.get(func_name).cloned().ok_or_else(|| {
                    Self::err_rt(format!("[Line {}] Function '{}' is not defined.", line, func_name))
                })?;
                (p, b, 2)
            };

            let mut arg_vals = Vec::new();
            if call_toks.len() > arg_start {
                if call_toks[arg_start].is_quoted || !call_toks[arg_start].value.eq_ignore_ascii_case("with") {
                    return Err(Self::err_rt(format!("[Line {}] Expected 'with' in Call.", line)));
                }
                for raw_arg in Self::split_tokens(&call_toks[arg_start + 1..], "and") {
                    arg_vals.push(self.eval_expr(&raw_arg, line)?);
                }
            }

            if arg_vals.len() != params.len() {
                return Err(Self::err_rt(format!(
                    "[Line {}] Function '{}' expects {} arguments, got {}.",
                    line,
                    func_name,
                    params.len(),
                    arg_vals.len()
                )));
            }

            let mut local_scope = HashMap::new();
            for (p, v) in params.into_iter().zip(arg_vals.into_iter()) {
                local_scope.insert(p, v);
            }

            self.scopes.push(local_scope);
            let res = self.exec_block_inner(&body);
            self.scopes.pop();

            let ret_val = match res? {
                Flow::Return(v) => v,
                _ => Value::None,
            };

            if let Some(tv) = target_var {
                self.set_var(&tv, ret_val);
            }
        } else if cmd == "save"
            && tokens.len() == 5
            && tokens[2].value.eq_ignore_ascii_case("to")
            && tokens[3].value.eq_ignore_ascii_case("file")
        {
            let val = self.get_var(&tokens[1].value, line)?;
            let content = match &val {
                Value::List(_) | Value::Object(_) => {
                    let mut buf = String::from("@EZE_DATA\n");
                    Self::serialize_value(&val, &mut buf);
                    buf
                }
                _ => val.to_string(),
            };
            fs::write(format!("{}.txt", tokens[4].value), content)
                .map_err(|e| Self::err_file(format!("[Line {}] File save error: {}", line, e)))?;
        } else if cmd == "load"
            && tokens.len() == 5
            && tokens[1].value.eq_ignore_ascii_case("file")
            && tokens[3].value.eq_ignore_ascii_case("into")
        {
            let data = fs::read_to_string(format!("{}.txt", tokens[2].value)).map_err(|_| {
                Self::err_file(format!("[Line {}] File '{}.txt' not found.", line, tokens[2].value))
            })?;
            let val = if let Some(rest) = data.strip_prefix("@EZE_DATA\n") {
                let lines: Vec<&str> = rest.lines().collect();
                let mut idx = 0usize;
                Self::deserialize_value(&lines, &mut idx, line)?
            } else {
                let trimmed = data.trim();
                if let Ok(num) = trimmed.parse::<i64>() {
                    Value::Int(num)
                } else if let Ok(f) = trimmed.parse::<f64>() {
                    Value::Float(f)
                } else {
                    Value::Text(trimmed.to_string())
                }
            };
            self.set_var(&tokens[4].value, val);
        } else {
            let joined: Vec<&str> = tokens.iter().map(|t| t.value.as_str()).collect();
            return Err(Self::err_rt(format!(
                "[Line {}] Unknown statement: '{}.'",
                line,
                joined.join(" ")
            )));
        }

        Ok(Flow::Continue)
    }
}

fn words_len_minus2(tokens: &[Token]) -> usize {
    tokens.len() - 2
}
