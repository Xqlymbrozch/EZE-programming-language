class EzeError(Exception):
    pass

class Token:
    def __init__(self, value, line):
        self.value = value
        self.line = line

class Sentence:
    def __init__(self, tokens, line):
        self.tokens = tokens
        self.line = line

def tokenize(code):
    sentences = []
    current_words = []
    sentence_start_line = None
    line = 1
    i = 0
    n = len(code)

    while i < n:
        ch = code[i]

        if ch == "\n":
            line += 1
            i += 1
        elif ch in " \t\r":
            i += 1
        elif ch == ".":
            if current_words:
                sentences.append(Sentence(current_words, sentence_start_line))
                current_words = []
                sentence_start_line = None
            i += 1
        elif ch.isalnum() or ch == "_":
            start = i
            while i < n and (code[i].isalnum() or code[i] == "_"):
                i += 1
            word = code[start:i]
            if sentence_start_line is None:
                sentence_start_line = line
            current_words.append(Token(word, line))
        else:
            raise EzeError(
                f"[Line {line}] Invalid symbol '{ch}'. EZE only allows English words, numbers, and '.'"
            )

    if current_words:
        raise EzeError(f"[Line {sentence_start_line}] Missing '.' at the end of sentence.")

    return sentences
