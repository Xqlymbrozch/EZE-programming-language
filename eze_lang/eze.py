#!/usr/bin/env python3
import os
import sys
from lexer import tokenize, EzeError
from parser import parse_block
from interpreter import Interpreter

def run_source(code, interp=None):
    if interp is None:
        interp = Interpreter()
    sentences = tokenize(code)
    ast, _ = parse_block(sentences)
    interp.exec_block(ast)
    return interp

def block_depth(code):
    sentences = tokenize(code)
    depth = 0
    for s in sentences:
        first = s.tokens[0].value.lower()
        if first in ("if", "repeat", "for", "while", "define"):
            depth += 1
        elif first == "end":
            depth -= 1
    return depth

def start_repl():
    print("EZE Language v0.2 (Type 'Exit.' to quit)")
    interp = Interpreter(base_dir=os.getcwd())
    buffer = []
    while True:
        try:
            prompt = "... " if buffer else "eze> "
            line = input(prompt)
            if not buffer and line.strip().lower() == "exit.":
                break
            if not line.strip():
                continue
            buffer.append(line)
            code = "\n".join(buffer)
            if not code.rstrip().endswith("."):
                continue
            if block_depth(code) > 0:
                continue
            run_source(code, interp)
            buffer = []
        except EzeError as err:
            print(err)
            buffer = []
        except KeyboardInterrupt:
            print()
            break

if __name__ == "__main__":
    if len(sys.argv) > 1:
        filename = sys.argv[1]
        try:
            abs_path = os.path.abspath(filename)
            interp = Interpreter(base_dir=os.path.dirname(abs_path))
            with open(abs_path, "r", encoding="utf-8") as f:
                run_source(f.read(), interp)
        except EzeError as err:
            print(err)
        except FileNotFoundError:
            print(f"File '{filename}' not found.")
    else:
        start_repl()
