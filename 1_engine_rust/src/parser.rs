use crate::lexer::{Sentence, Token};

#[derive(Debug, Clone)]
pub enum Stmt {
    If {
        cond: Vec<Token>,
        then_body: Vec<Stmt>,
        else_body: Vec<Stmt>,
        line: usize,
    },
    Repeat {
        count: Vec<Token>,
        body: Vec<Stmt>,
        line: usize,
    },
    ForEach {
        var: String,
        list_expr: Vec<Token>,
        body: Vec<Stmt>,
        line: usize,
    },
    While {
        cond: Vec<Token>,
        body: Vec<Stmt>,
        line: usize,
    },
    Define {
        name: String,
        params: Vec<String>,
        body: Vec<Stmt>,
        #[allow(dead_code)]
        line: usize,
    },
    Try {
        try_body: Vec<Stmt>,
        catches: Vec<(Option<String>, Vec<Stmt>)>,
        #[allow(dead_code)]
        line: usize,
    },
    Simple {
        tokens: Vec<Token>,
        line: usize,
    },
}

fn check_end(
    sentences: &[Sentence],
    index: usize,
    expected: &str,
    block_name: &str,
    start_line: usize,
) -> Result<usize, String> {
    if index >= sentences.len()
        || sentences[index].tokens[0].is_quoted
        || !sentences[index].tokens[0].value.eq_ignore_ascii_case("end")
    {
        return Err(format!(
            "[Line {}] Missing 'End {}.' (or 'End.') for '{}' block.",
            start_line, expected, block_name
        ));
    }
    let toks = &sentences[index].tokens;
    if toks.len() == 1 {
        return Ok(index + 1);
    }
    if toks.len() == 2 && !toks[1].is_quoted && toks[1].value.eq_ignore_ascii_case(expected) {
        return Ok(index + 1);
    }
    let got: Vec<&str> = toks.iter().map(|t| t.value.as_str()).collect();
    Err(format!(
        "[Line {}] Mismatched closing '{}': expected 'End {}.' or 'End.' for '{}' opened at line {}.",
        sentences[index].line,
        got.join(" "),
        expected,
        block_name,
        start_line
    ))
}

fn parse_if_from(
    sentences: &[Sentence],
    index: usize,
    cond_start: usize,
    start_line: usize,
) -> Result<(Stmt, usize), String> {
    let tokens = &sentences[index].tokens;
    let line = sentences[index].line;
    let mut cond = tokens[cond_start..].to_vec();
    if cond
        .last()
        .map(|t| !t.is_quoted && t.value.eq_ignore_ascii_case("then"))
        .unwrap_or(false)
    {
        cond.pop();
    }
    if cond.is_empty() {
        return Err(format!("[Line {}] 'If' statement needs a condition.", line));
    }

    let (then_body, mut next_idx) = parse_block(sentences, index + 1, &["otherwise", "end"])?;
    let mut else_body = Vec::new();

    if next_idx < sentences.len()
        && !sentences[next_idx].tokens[0].is_quoted
        && sentences[next_idx].tokens[0].value.eq_ignore_ascii_case("otherwise")
    {
        let otoks = &sentences[next_idx].tokens;
        if otoks.len() >= 2 && !otoks[1].is_quoted && otoks[1].value.eq_ignore_ascii_case("if") {
            let (nested_if, final_idx) = parse_if_from(sentences, next_idx, 2, start_line)?;
            else_body.push(nested_if);
            return Ok((
                Stmt::If {
                    cond,
                    then_body,
                    else_body,
                    line,
                },
                final_idx,
            ));
        } else {
            let (eb, after_else) = parse_block(sentences, next_idx + 1, &["end"])?;
            else_body = eb;
            next_idx = after_else;
        }
    }

    let final_idx = check_end(sentences, next_idx, "if", "If", start_line)?;
    Ok((
        Stmt::If {
            cond,
            then_body,
            else_body,
            line,
        },
        final_idx,
    ))
}

pub fn parse_block(
    sentences: &[Sentence],
    mut index: usize,
    stop_words: &[&str],
) -> Result<(Vec<Stmt>, usize), String> {
    let mut block = Vec::new();

    while index < sentences.len() {
        let sent = &sentences[index];
        let tokens = &sent.tokens;
        let is_q = tokens[0].is_quoted;
        let first = tokens[0].value.to_lowercase();
        let line = sent.line;

        if !is_q && stop_words.contains(&first.as_str()) {
            return Ok((block, index));
        }

        if !is_q && first == "note" {
            index += 1;
            continue;
        }

        if !is_q && first == "if" {
            let (if_stmt, next_idx) = parse_if_from(sentences, index, 1, line)?;
            block.push(if_stmt);
            index = next_idx;
        } else if !is_q && first == "try" && tokens.len() == 1 {
            let (try_body, next_idx) = parse_block(sentences, index + 1, &["on", "end"])?;
            index = next_idx;

            let mut catches = Vec::new();
            while index < sentences.len()
                && !sentences[index].tokens[0].is_quoted
                && sentences[index].tokens[0].value.eq_ignore_ascii_case("on")
            {
                let ctoks = &sentences[index].tokens;
                let cline = sentences[index].line;
                let kind = if ctoks.len() == 2 && !ctoks[1].is_quoted && ctoks[1].value.eq_ignore_ascii_case("error") {
                    None
                } else if ctoks.len() == 3 && !ctoks[2].is_quoted && ctoks[2].value.eq_ignore_ascii_case("error") {
                    Some(ctoks[1].value.to_lowercase())
                } else {
                    return Err(format!(
                        "[Line {}] Invalid catch clause. Use 'On error.', 'On file error.', 'On math error.', or 'On net error.'.",
                        cline
                    ));
                };
                let (cb, after_cb) = parse_block(sentences, index + 1, &["on", "end"])?;
                catches.push((kind, cb));
                index = after_cb;
            }

            index = check_end(sentences, index, "try", "Try", line)?;
            block.push(Stmt::Try {
                try_body,
                catches,
                line,
            });
        } else if !is_q && first == "repeat" {
            if tokens.len() < 3
                || tokens.last().unwrap().is_quoted
                || !tokens.last().unwrap().value.eq_ignore_ascii_case("times")
            {
                return Err(format!("[Line {}] Use syntax: Repeat <count> times.", line));
            }
            let count = tokens[1..tokens.len() - 1].to_vec();
            let (body, next_idx) = parse_block(sentences, index + 1, &["end"])?;
            index = check_end(sentences, next_idx, "loop", "Repeat", line)?;
            block.push(Stmt::Repeat { count, body, line });
        } else if !is_q && first == "for" {
            if tokens.len() < 5
                || tokens[1].is_quoted
                || !tokens[1].value.eq_ignore_ascii_case("each")
                || tokens[3].is_quoted
                || !tokens[3].value.eq_ignore_ascii_case("in")
            {
                return Err(format!(
                    "[Line {}] Use syntax: For each <item> in <list>.",
                    line
                ));
            }
            let var = tokens[2].value.clone();
            let list_expr = tokens[4..].to_vec();
            let (body, next_idx) = parse_block(sentences, index + 1, &["end"])?;
            index = check_end(sentences, next_idx, "loop", "For each", line)?;
            block.push(Stmt::ForEach {
                var,
                list_expr,
                body,
                line,
            });
        } else if !is_q && first == "while" {
            let mut cond = tokens[1..].to_vec();
            if cond
                .last()
                .map(|t| !t.is_quoted && t.value.eq_ignore_ascii_case("do"))
                .unwrap_or(false)
            {
                cond.pop();
            }
            let (body, next_idx) = parse_block(sentences, index + 1, &["end"])?;
            index = check_end(sentences, next_idx, "loop", "While", line)?;
            block.push(Stmt::While { cond, body, line });
        } else if !is_q && first == "define" {
            if tokens.len() < 2 {
                return Err(format!(
                    "[Line {}] Function name missing after 'Define'.",
                    line
                ));
            }
            let name = tokens[1].value.clone();
            let params = if tokens.len() > 2 {
                if tokens[2].is_quoted || !tokens[2].value.eq_ignore_ascii_case("with") {
                    return Err(format!(
                        "[Line {}] Expected 'with' after function name '{}'.",
                        line, name
                    ));
                }
                tokens[3..]
                    .iter()
                    .filter(|t| t.is_quoted || !t.value.eq_ignore_ascii_case("and"))
                    .map(|t| t.value.clone())
                    .collect()
            } else {
                Vec::new()
            };

            let (body, next_idx) = parse_block(sentences, index + 1, &["end"])?;
            index = check_end(sentences, next_idx, "function", "Define", line)?;
            block.push(Stmt::Define {
                name,
                params,
                body,
                line,
            });
        } else {
            block.push(Stmt::Simple {
                tokens: tokens.clone(),
                line,
            });
            index += 1;
        }
    }

    Ok((block, index))
}
