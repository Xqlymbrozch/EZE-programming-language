import os
import random
from lexer import tokenize, EzeError
from parser import parse_block

class ReturnSignal(Exception):
    def __init__(self, value):
        self.value = value

class Environment:
    def __init__(self, parent=None):
        self.vars = {}
        self.parent = parent

    def has(self, name):
        if name in self.vars:
            return True
        return self.parent.has(name) if self.parent else False

    def get(self, name, line):
        if name in self.vars:
            return self.vars[name]
        if self.parent:
            return self.parent.get(name, line)
        raise EzeError(f"[Line {line}] Variable '{name}' is not defined.")

    def set(self, name, value):
        if name in self.vars:
            self.vars[name] = value
        elif self.parent and self.parent.has(name):
            self.parent.set(name, value)
        else:
            self.vars[name] = value


class Interpreter:
    def __init__(self, base_dir="."):
        self.global_env = Environment()
        self.functions = {}
        self.base_dir = base_dir
        self.loaded_modules = set()

    def eval_expr(self, words, env, line):
        if not words:
            return ""

        # List size OR Object property: size of <list> / <prop> of <obj>
        if len(words) == 3 and words[1].lower() == "of":
            prop = words[0]
            target_name = words[2]
            target = env.get(target_name, line)
            if isinstance(target, list) and prop.lower() == "size":
                return len(target)
            if isinstance(target, dict):
                if prop not in target:
                    raise EzeError(f"[Line {line}] Object '{target_name}' has no property '{prop}'.")
                return target[prop]
            raise EzeError(f"[Line {line}] Cannot read '{prop}' of '{target_name}'.")

        # List item (1-based): item <n> of <list>
        if len(words) == 4 and words[0].lower() == "item" and words[2].lower() == "of":
            idx = self.eval_expr([words[1]], env, line)
            lst = env.get(words[3], line)
            if not isinstance(lst, list) or not isinstance(idx, int):
                raise EzeError(f"[Line {line}] Invalid list access.")
            if idx < 1 or idx > len(lst):
                raise EzeError(f"[Line {line}] List index {idx} out of range.")
            return lst[idx - 1]

        if len(words) == 1:
            w = words[0]
            if w.isdigit():
                return int(w)
            if env.has(w):
                return env.get(w, line)
            return w

        if len(words) == 3 and words[1].lower() in ("plus", "minus", "times"):
            left = self.eval_expr([words[0]], env, line)
            right = self.eval_expr([words[2]], env, line)
            op = words[1].lower()
            if op == "plus":
                if isinstance(left, int) and isinstance(right, int):
                    return left + right
                return f"{left} {right}"
            if not (isinstance(left, int) and isinstance(right, int)):
                raise EzeError(f"[Line {line}] Math operation '{op}' requires numbers.")
            return left - right if op == "minus" else left * right

        if len(words) == 4 and words[1].lower() == "divided" and words[2].lower() == "by":
            left = self.eval_expr([words[0]], env, line)
            right = self.eval_expr([words[3]], env, line)
            if not (isinstance(left, int) and isinstance(right, int)):
                raise EzeError(f"[Line {line}] Division requires numbers.")
            if right == 0:
                raise EzeError(f"[Line {line}] Cannot divide by zero.")
            return left // right

        return " ".join(words)

    def eval_single_cond(self, words, env, line):
        text = " ".join(words)
        lower_text = text.lower()
        ops = [
            ("is greater than", lambda a, b: a > b),
            ("is less than", lambda a, b: a < b),
            ("is equal to", lambda a, b: a == b),
            ("is not", lambda a, b: a != b),
            ("is", lambda a, b: a == b),
        ]
        for phrase, fn in ops:
            target = f" {phrase} "
            if target in lower_text:
                idx = lower_text.index(target)
                left_w = text[:idx].split()
                right_w = text[idx + len(target):].split()
                left_val = self.eval_expr(left_w, env, line)
                right_val = self.eval_expr(right_w, env, line)
                if phrase in ("is greater than", "is less than"):
                    if not (isinstance(left_val, int) and isinstance(right_val, int)):
                        raise EzeError(
                            f"[Line {line}] Cannot compare '{left_val}' and '{right_val}' using '{phrase}'. Numbers required."
                        )
                return fn(left_val, right_val)
        raise EzeError(f"[Line {line}] Invalid condition '{text}'.")

    def eval_condition(self, tokens, env, line):
        words = [t.value for t in tokens]
        or_groups = self._split_words(words, "or")
        for or_grp in or_groups:
            and_groups = self._split_words(or_grp, "and")
            if all(self.eval_single_cond(cond, env, line) for cond in and_groups):
                return True
        return False

    def _split_words(self, words, sep):
        groups, current = [], []
        for w in words:
            if w.lower() == sep:
                groups.append(current)
                current = []
            else:
                current.append(w)
        groups.append(current)
        return groups

    def exec_block(self, block, env=None):
        if env is None:
            env = self.global_env

        for node in block:
            kind = node[0]

            if kind == "if":
                _, cond_toks, then_b, else_b, line = node
                if self.eval_condition(cond_toks, env, line):
                    self.exec_block(then_b, env)
                else:
                    self.exec_block(else_b, env)

            elif kind == "repeat":
                _, count_toks, body, line = node
                count = self.eval_expr([t.value for t in count_toks], env, line)
                if not isinstance(count, int):
                    raise EzeError(f"[Line {line}] Repeat count must be a number.")
                for _ in range(count):
                    self.exec_block(body, env)

            elif kind == "for_each":
                _, var_name, list_name, body, line = node
                lst = env.get(list_name, line)
                if not isinstance(lst, list):
                    raise EzeError(f"[Line {line}] '{list_name}' is not a list.")
                for item in lst:
                    env.set(var_name, item)
                    self.exec_block(body, env)

            elif kind == "while":
                _, cond_toks, body, line = node
                while self.eval_condition(cond_toks, env, line):
                    self.exec_block(body, env)

            elif kind == "define":
                _, name, params, body, _ = node
                self.functions[name] = (params, body)

            elif kind == "stmt":
                self.exec_stmt(node[1], env, node[2])

    def exec_stmt(self, tokens, env, line):
        words = [t.value for t in tokens]
        cmd = words[0].lower()

        if cmd == "say":
            print(" ".join(words[1:]))

        elif cmd == "show":
            expr_words = words[1:]
            if len(expr_words) == 1 and not expr_words[0].isdigit() and not env.has(expr_words[0]):
                raise EzeError(f"[Line {line}] Variable '{expr_words[0]}' is not defined.")
            print(self.eval_expr(expr_words, env, line))

        elif cmd == "ask":
            if len(words) == 2:
                val = input("> ")
                env.set(words[1], int(val) if val.isdigit() else val)
            elif len(words) == 3 and words[1].lower() == "number":
                while True:
                    val = input("> ")
                    if val.isdigit():
                        env.set(words[2], int(val))
                        break
                    print("Please enter a valid number.")
            else:
                raise EzeError(f"[Line {line}] Use: Ask <variable>. or Ask number <variable>.")

        elif cmd == "set":
            if len(words) >= 6 and words[2].lower() == "of" and words[4].lower() == "to":
                obj = env.get(words[3], line)
                if not isinstance(obj, dict):
                    raise EzeError(f"[Line {line}] '{words[3]}' is not an object.")
                obj[words[1]] = self.eval_expr(words[5:], env, line)
            elif len(words) >= 4 and words[2].lower() == "to":
                env.set(words[1], self.eval_expr(words[3:], env, line))
            else:
                raise EzeError(f"[Line {line}] Use: Set <var> to <value>. or Set <field> of <obj> to <value>.")

        elif cmd == "add" and len(words) == 4 and words[2].lower() == "to":
            val = self.eval_expr([words[1]], env, line)
            cur = env.get(words[3], line)
            if not (isinstance(cur, int) and isinstance(val, int)):
                raise EzeError(f"[Line {line}] 'Add' requires numbers.")
            env.set(words[3], cur + val)

        elif cmd == "subtract" and len(words) == 4 and words[2].lower() == "from":
            val = self.eval_expr([words[1]], env, line)
            cur = env.get(words[3], line)
            if not (isinstance(cur, int) and isinstance(val, int)):
                raise EzeError(f"[Line {line}] 'Subtract' requires numbers.")
            env.set(words[3], cur - val)

        elif cmd == "multiply" and len(words) == 4 and words[2].lower() == "by":
            val = self.eval_expr([words[3]], env, line)
            cur = env.get(words[1], line)
            if not (isinstance(cur, int) and isinstance(val, int)):
                raise EzeError(f"[Line {line}] 'Multiply' requires numbers.")
            env.set(words[1], cur * val)

        elif cmd == "divide" and len(words) == 4 and words[2].lower() == "by":
            val = self.eval_expr([words[3]], env, line)
            cur = env.get(words[1], line)
            if not (isinstance(cur, int) and isinstance(val, int)):
                raise EzeError(f"[Line {line}] 'Divide' requires numbers.")
            if val == 0:
                raise EzeError(f"[Line {line}] Cannot divide by zero.")
            env.set(words[1], cur // val)

        elif cmd == "create" and len(words) == 3 and words[1].lower() == "list":
            env.set(words[2], [])

        elif cmd == "create" and len(words) == 3 and words[1].lower() == "object":
            env.set(words[2], {})

        elif cmd == "put" and len(words) >= 4 and words[-2].lower() == "into":
            lst = env.get(words[-1], line)
            if not isinstance(lst, list):
                raise EzeError(f"[Line {line}] '{words[-1]}' is not a list.")
            lst.append(self.eval_expr(words[1:-2], env, line))

        elif cmd == "pick" and len(words) == 8 and words[1].lower() == "random" and words[2].lower() == "from" and words[4].lower() == "to" and words[6].lower() == "into":
            low = self.eval_expr([words[3]], env, line)
            high = self.eval_expr([words[5]], env, line)
            if not (isinstance(low, int) and isinstance(high, int)) or low > high:
                raise EzeError(f"[Line {line}] 'Pick random' needs valid min and max numbers.")
            env.set(words[7], random.randint(low, high))

        elif cmd == "use" and len(words) == 2:
            mod_name = words[1]
            mod_path = os.path.abspath(os.path.join(self.base_dir, f"{mod_name}.eze"))
            if mod_path in self.loaded_modules:
                return
            if not os.path.exists(mod_path):
                raise EzeError(f"[Line {line}] Module '{mod_name}.eze' not found.")
            self.loaded_modules.add(mod_path)
            with open(mod_path, "r", encoding="utf-8") as f:
                mod_sentences = tokenize(f.read())
            mod_ast, _ = parse_block(mod_sentences)
            self.exec_block(mod_ast, self.global_env)

        elif cmd == "give" and len(words) >= 3 and words[1].lower() == "back":
            raise ReturnSignal(self.eval_expr(words[2:], env, line))

        elif cmd == "call" and len(words) >= 2:
            target_var = None
            if len(words) >= 4 and words[-2].lower() == "into":
                target_var = words[-1]
                words = words[:-2]

            func_name = words[1]
            if func_name not in self.functions:
                raise EzeError(f"[Line {line}] Function '{func_name}' is not defined.")

            arg_vals = []
            if len(words) > 2:
                if words[2].lower() != "with":
                    raise EzeError(f"[Line {line}] Expected 'with' in Call.")
                raw_args = self._split_words(words[3:], "and")
                arg_vals = [self.eval_expr(a, env, line) for a in raw_args]

            params, body = self.functions[func_name]
            if len(arg_vals) != len(params):
                raise EzeError(
                    f"[Line {line}] Function '{func_name}' expects {len(params)} arguments, got {len(arg_vals)}."
                )

            local_env = Environment(parent=self.global_env)
            for p, v in zip(params, arg_vals):
                local_env.vars[p] = v

            ret_val = None
            try:
                self.exec_block(body, local_env)
            except ReturnSignal as sig:
                ret_val = sig.value

            if target_var:
                env.set(target_var, ret_val)

        elif cmd == "save" and len(words) == 5 and words[2].lower() == "to" and words[3].lower() == "file":
            val = env.get(words[1], line)
            with open(f"{words[4]}.txt", "w", encoding="utf-8") as f:
                f.write(str(val))

        elif cmd == "load" and len(words) == 5 and words[1].lower() == "file" and words[3].lower() == "into":
            try:
                with open(f"{words[2]}.txt", "r", encoding="utf-8") as f:
                    data = f.read().strip()
                env.set(words[4], int(data) if data.isdigit() else data)
            except FileNotFoundError:
                raise EzeError(f"[Line {line}] File '{words[2]}.txt' not found.")

        else:
            raise EzeError(f"[Line {line}] Unknown statement: '{' '.join(words)}.'")
