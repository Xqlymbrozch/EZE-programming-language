from lexer import EzeError

def parse_block(sentences, index=0, stop_words=None):
    if stop_words is None:
        stop_words = set()
    block = []

    while index < len(sentences):
        sent = sentences[index]
        tokens = sent.tokens
        first = tokens[0].value.lower()
        line = sent.line

        if first in stop_words:
            return block, index

        if first == "note":
            index += 1
            continue

        if first == "if":
            cond_tokens = tokens[1:]
            if cond_tokens and cond_tokens[-1].value.lower() == "then":
                cond_tokens = cond_tokens[:-1]
            if not cond_tokens:
                raise EzeError(f"[Line {line}] 'If' statement needs a condition.")

            then_body, index = parse_block(sentences, index + 1, {"otherwise", "end"})
            else_body = []
            if index < len(sentences) and sentences[index].tokens[0].value.lower() == "otherwise":
                else_body, index = parse_block(sentences, index + 1, {"end"})

            if index >= len(sentences) or sentences[index].tokens[0].value.lower() != "end":
                raise EzeError(f"[Line {line}] Missing 'End.' for 'If' block.")
            block.append(("if", cond_tokens, then_body, else_body, line))
            index += 1

        elif first == "repeat":
            if len(tokens) < 3 or tokens[-1].value.lower() != "times":
                raise EzeError(f"[Line {line}] Use syntax: Repeat <count> times.")
            count_tokens = tokens[1:-1]
            body, index = parse_block(sentences, index + 1, {"end"})
            if index >= len(sentences) or sentences[index].tokens[0].value.lower() != "end":
                raise EzeError(f"[Line {line}] Missing 'End.' for 'Repeat' block.")
            block.append(("repeat", count_tokens, body, line))
            index += 1

        elif first == "for":
            if len(tokens) != 5 or tokens[1].value.lower() != "each" or tokens[3].value.lower() != "in":
                raise EzeError(f"[Line {line}] Use syntax: For each <item> in <list>.")
            var_name = tokens[2].value
            list_name = tokens[4].value
            body, index = parse_block(sentences, index + 1, {"end"})
            if index >= len(sentences) or sentences[index].tokens[0].value.lower() != "end":
                raise EzeError(f"[Line {line}] Missing 'End.' for 'For each' block.")
            block.append(("for_each", var_name, list_name, body, line))
            index += 1

        elif first == "while":
            cond_tokens = tokens[1:]
            if cond_tokens and cond_tokens[-1].value.lower() == "do":
                cond_tokens = cond_tokens[:-1]
            body, index = parse_block(sentences, index + 1, {"end"})
            if index >= len(sentences) or sentences[index].tokens[0].value.lower() != "end":
                raise EzeError(f"[Line {line}] Missing 'End.' for 'While' block.")
            block.append(("while", cond_tokens, body, line))
            index += 1

        elif first == "define":
            if len(tokens) < 2:
                raise EzeError(f"[Line {line}] Function name missing after 'Define'.")
            func_name = tokens[1].value
            params = []
            if len(tokens) > 2:
                if tokens[2].value.lower() != "with":
                    raise EzeError(f"[Line {line}] Expected 'with' after function name '{func_name}'.")
                params = [t.value for t in tokens[3:] if t.value.lower() != "and"]

            body, index = parse_block(sentences, index + 1, {"end"})
            if index >= len(sentences) or sentences[index].tokens[0].value.lower() != "end":
                raise EzeError(f"[Line {line}] Missing 'End.' for function '{func_name}'.")
            block.append(("define", func_name, params, body, line))
            index += 1

        else:
            block.append(("stmt", tokens, line))
            index += 1

    return block, index
