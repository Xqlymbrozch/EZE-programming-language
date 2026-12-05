#[derive(Debug, Clone)]
pub struct Token {
    pub value: String,
    #[allow(dead_code)]
    pub line: usize,
    pub is_quoted: bool,
}

#[derive(Debug, Clone)]
pub struct Sentence {
    pub tokens: Vec<Token>,
    pub line: usize,
}

fn is_title_abbr(word: &str) -> bool {
    matches!(
        word.to_lowercase().as_str(),
        "dr" | "mr" | "mrs" | "ms" | "prof" | "jr" | "sr" | "st" | "vs" | "etc"
    )
}

pub fn tokenize(code: &str) -> Result<Vec<Sentence>, String> {
    let chars: Vec<char> = code.chars().collect();
    let n = chars.len();
    let mut sentences = Vec::new();
    let mut current_words = Vec::new();
    let mut sentence_start_line: Option<usize> = None;
    let mut line = 1usize;
    let mut i = 0usize;

    while i < n {
        let ch = chars[i];
        if ch == '\n' {
            line += 1;
            i += 1;
        } else if ch == ' ' || ch == '\t' || ch == '\r' {
            i += 1;
        } else if ch == '"' {
            let start_line = line;
            i += 1;
            let mut text = String::new();
            let mut closed = false;
            while i < n {
                let c = chars[i];
                if c == '"' {
                    i += 1;
                    closed = true;
                    break;
                }
                if c == '\\' && i + 1 < n {
                    i += 1;
                    match chars[i] {
                        'n' => text.push('\n'),
                        't' => text.push('\t'),
                        'r' => text.push('\r'),
                        other => text.push(other),
                    }
                    i += 1;
                } else {
                    if c == '\n' {
                        line += 1;
                    }
                    text.push(c);
                    i += 1;
                }
            }
            if !closed {
                return Err(format!(
                    "[Line {}] Missing closing '\"' for quoted text.",
                    start_line
                ));
            }
            if sentence_start_line.is_none() {
                sentence_start_line = Some(start_line);
            }
            current_words.push(Token {
                value: text,
                line: start_line,
                is_quoted: true,
            });
        } else if ch == '.' {
            if !current_words.is_empty() {
                sentences.push(Sentence {
                    tokens: current_words,
                    line: sentence_start_line.unwrap_or(line),
                });
                current_words = Vec::new();
                sentence_start_line = None;
            }
            i += 1;
        } else if ch.is_alphanumeric() || ch == '_' {
            let start = i;
            while i < n && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let mut word: String = chars[start..i].iter().collect();
            if current_words.is_empty() && word.eq_ignore_ascii_case("note") {
                while i < n && chars[i] != '\n' {
                    i += 1;
                }
                sentence_start_line = None;
                continue;
            }
            if !current_words.is_empty()
                && is_title_abbr(&word)
                && i + 1 < n
                && chars[i] == '.'
                && chars[i + 1] == ' '
            {
                word.push('.');
                i += 1;
            }
            if sentence_start_line.is_none() {
                sentence_start_line = Some(line);
            }
            current_words.push(Token {
                value: word,
                line,
                is_quoted: false,
            });
        } else {
            return Err(format!(
                "[Line {}] Invalid symbol '{}'. Use English words, '.' or '\"...\"' for special text.",
                line, ch
            ));
        }
    }

    if !current_words.is_empty() {
        return Err(format!(
            "[Line {}] Missing '.' at the end of sentence.",
            sentence_start_line.unwrap_or(line)
        ));
    }

    Ok(sentences)
}
