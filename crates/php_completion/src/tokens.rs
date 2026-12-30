use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Text outside of `<?php … ?>`.
    Html,
    /// `<?php` or `<?=`
    Open,
    Variable,
    /// With its namespace: `A\b`.
    Name,
    Number,
    /// Also a heredoc.
    Text,
    Comment,
    DocComment,
    /// `#[`
    Attribute,
    /// Of one or more characters.
    Sign,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: Kind,
    pub range: Range<usize>,
    /// Text, a comment or HTML that goes on after the end of the code.
    pub is_open: bool,
}

const SIGNS: &[&str] = &[
    "?->", "...", "===", "!==", "<=>", "**=", "??=", "<<=", ">>=", "->", "::", "=>", "==", "!=",
    "<=", ">=", "&&", "||", "??", "++", "--", "+=", "-=", "*=", "/=", ".=", "%=", "|=", "^=", "**",
];

fn is_name_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

pub fn is_name(byte: u8) -> bool {
    is_name_start(byte) || byte.is_ascii_digit()
}

fn find(bytes: &[u8], from: usize, what: &[u8]) -> Option<usize> {
    let first = *what.first()?;
    let mut at = from;
    while at + what.len() <= bytes.len() {
        at += bytes[at..].iter().position(|byte| *byte == first)?;
        if bytes[at..].starts_with(what) {
            return Some(at);
        }
        at += 1;
    }
    None
}

pub fn tokens(text: &str) -> Vec<Token> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::with_capacity(bytes.len() / 6);
    let mut at = 0;
    let mut is_php = false;
    while at < bytes.len() {
        let start = at;
        let mut is_open = false;
        let kind = if !is_php {
            is_php = true;
            let mut from = at;
            loop {
                match find(bytes, from, b"<?") {
                    Some(tag)
                        if bytes[tag..].len() >= 5
                            && bytes[tag..tag + 5].eq_ignore_ascii_case(b"<?php") =>
                    {
                        if tag > start {
                            tokens.push(Token {
                                kind: Kind::Html,
                                range: start..tag,
                                is_open: false,
                            });
                        }
                        at = tag + 5;
                        tokens.push(Token {
                            kind: Kind::Open,
                            range: tag..at,
                            is_open: false,
                        });
                        break;
                    }
                    Some(tag) if bytes[tag..].starts_with(b"<?=") => {
                        at = tag + 3;
                        tokens.push(Token {
                            kind: Kind::Open,
                            range: tag..at,
                            is_open: false,
                        });
                        break;
                    }
                    Some(tag) => from = tag + 2,
                    None => {
                        tokens.push(Token {
                            kind: Kind::Html,
                            range: start..bytes.len(),
                            is_open: true,
                        });
                        return tokens;
                    }
                }
            }
            continue;
        } else {
            let byte = bytes[at];
            let next = bytes.get(at + 1).copied().unwrap_or_default();
            match byte {
                _ if byte.is_ascii_whitespace() => {
                    at += 1;
                    continue;
                }
                b'?' if next == b'>' => {
                    // Ends a statement, as `;` does.
                    at += 2;
                    is_php = false;
                    Kind::Sign
                }
                b'#' if next == b'[' => {
                    at += 2;
                    Kind::Attribute
                }
                b'#' | b'/' if byte == b'#' || next == b'/' => {
                    is_open = true;
                    while at < bytes.len() {
                        if bytes[at] == b'\n' {
                            is_open = false;
                            break;
                        }
                        if bytes[at..].starts_with(b"?>") {
                            is_open = false;
                            break;
                        }
                        at += 1;
                    }
                    Kind::Comment
                }
                b'/' if next == b'*' => {
                    let end = find(bytes, at + 2, b"*/");
                    is_open = end.is_none();
                    at = end.map_or(bytes.len(), |end| end + 2);
                    if bytes[start..].starts_with(b"/**") && at - start > 4 {
                        Kind::DocComment
                    } else {
                        Kind::Comment
                    }
                }
                b'\'' | b'"' | b'`' => {
                    at += 1;
                    is_open = true;
                    while at < bytes.len() {
                        if bytes[at] == b'\\' {
                            at += 2;
                        } else if bytes[at] == byte {
                            at += 1;
                            is_open = false;
                            break;
                        } else {
                            at += 1;
                        }
                    }
                    at = at.min(bytes.len());
                    Kind::Text
                }
                b'<' if bytes[at..].starts_with(b"<<<") && heredoc(bytes, at).is_some() => {
                    let end = heredoc(bytes, at).flatten();
                    is_open = end.is_none();
                    at = end.unwrap_or(bytes.len());
                    Kind::Text
                }
                b'$' if is_name_start(next) => {
                    at += 1;
                    while at < bytes.len() && is_name(bytes[at]) {
                        at += 1;
                    }
                    Kind::Variable
                }
                _ if byte.is_ascii_digit() || (byte == b'.' && next.is_ascii_digit()) => {
                    at += 1;
                    while at < bytes.len()
                        && (is_name(bytes[at])
                            || (bytes[at] == b'.'
                                && bytes.get(at + 1).is_some_and(u8::is_ascii_digit)))
                    {
                        at += 1;
                    }
                    Kind::Number
                }
                _ if is_name_start(byte) || (byte == b'\\' && is_name_start(next)) => {
                    at += 1;
                    while at < bytes.len()
                        && (is_name(bytes[at])
                            || (bytes[at] == b'\\'
                                && bytes.get(at + 1).copied().is_some_and(is_name_start)))
                    {
                        at += 1;
                    }
                    Kind::Name
                }
                _ => {
                    at += SIGNS
                        .iter()
                        .find(|sign| bytes[at..].starts_with(sign.as_bytes()))
                        .map_or(1, |sign| sign.len());
                    Kind::Sign
                }
            }
        };
        tokens.push(Token {
            kind,
            range: start..at,
            is_open,
        });
    }
    if !is_php {
        // Right behind `?>`.
        tokens.push(Token {
            kind: Kind::Html,
            range: at..at,
            is_open: true,
        });
    }
    tokens
}

/// Where the heredoc at `at` ends, if it is one and does.
fn heredoc(bytes: &[u8], at: usize) -> Option<Option<usize>> {
    let mut from = at + 3;
    while matches!(bytes.get(from), Some(b' ' | b'\t')) {
        from += 1;
    }
    let quote = bytes
        .get(from)
        .copied()
        .filter(|byte| matches!(byte, b'\'' | b'"'));
    from += usize::from(quote.is_some());
    let start = from;
    while bytes.get(from).copied().is_some_and(is_name) {
        from += 1;
    }
    let label = &bytes[start..from];
    if label.is_empty() {
        return None;
    }
    let mut line = from;
    loop {
        let Some(end) = bytes[line..].iter().position(|byte| *byte == b'\n') else {
            return Some(None);
        };
        line += end + 1;
        let mut word = line;
        while matches!(bytes.get(word), Some(b' ' | b'\t')) {
            word += 1;
        }
        if bytes[word..].starts_with(label)
            && !bytes.get(word + label.len()).copied().is_some_and(is_name)
        {
            return Some(Some(word + label.len()));
        }
    }
}
