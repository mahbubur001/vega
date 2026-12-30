//! PHP's string literals: what they hold and how to write them another way.

use std::ops::Range;

use tree_sitter::Node;

/// A piece of a string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// Text as it is written between double quotes.
    Text(String),
    /// A variable or what starts with one, as it is written in code.
    Code(String),
}

/// The value of what is between single quotes.
pub fn decode_single(written: &str) -> String {
    let mut value = String::new();
    let mut chars = written.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(escaped) = chars.next_if(|next| matches!(next, '\\' | '\''))
        {
            value.push(escaped);
        } else {
            value.push(c);
        }
    }
    value
}

pub fn encode_single(value: &str) -> String {
    let mut written = String::new();
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        let needs_escape = match c {
            '\'' => true,
            '\\' => matches!(chars.peek(), None | Some('\\' | '\'')),
            _ => false,
        };
        if needs_escape {
            written.push('\\');
        }
        written.push(c);
    }
    written
}

/// The value of what is between double quotes, unless it has escapes that
/// can't be written between single quotes, such as `\n`.
pub fn decode_double(written: &str) -> Option<String> {
    let mut value = String::new();
    let mut chars = written.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            value.push(c);
            continue;
        }
        match chars.peek() {
            Some('\\' | '$' | '"') => value.extend(chars.next()),
            Some('n' | 't' | 'r' | 'v' | 'e' | 'f' | 'x' | 'u' | '0'..='7') => return None,
            _ => value.push('\\'),
        }
    }
    Some(value)
}

pub fn encode_double(value: &str) -> String {
    let mut written = String::new();
    let mut previous = None;
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        let needs_escape = match c {
            '"' | '\\' => true,
            '$' => {
                previous == Some('{')
                    || chars.peek().is_none_or(|next| {
                        next.is_ascii_alphabetic() || matches!(next, '_' | '{') || !next.is_ascii()
                    })
            }
            _ => false,
        };
        if needs_escape {
            written.push('\\');
        }
        written.push(c);
        previous = Some(c);
    }
    written
}

/// Escapes the double quotes of heredoc text, where they need no escape.
fn quotes_escaped(text: &str) -> String {
    let mut written = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => written.push_str("\\\""),
            '\\' => match chars.next() {
                // In a heredoc `\"` is a backslash and a quote.
                Some('"') => written.push_str("\\\\\\\""),
                next => {
                    written.push('\\');
                    written.extend(next);
                }
            },
            _ => written.push(c),
        }
    }
    written
}

/// The other way round: in a heredoc the backslash of `\"` would show.
fn quotes_unescaped(text: &str) -> String {
    let mut written = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (c, c == '\\') {
            (_, true) => match chars.next() {
                Some('"') => written.push('"'),
                next => {
                    written.push('\\');
                    written.extend(next);
                }
            },
            _ => written.push(c),
        }
    }
    written
}

/// The variables in an `encapsed_string` or a `heredoc_body`, with the braces
/// around them.
fn interpolations(node: Node, text: &str) -> Vec<(Range<usize>, Option<String>)> {
    let mut found = Vec::new();
    let mut cursor = node.walk();
    let mut brace = None;
    for child in node.children(&mut cursor) {
        match child.kind() {
            "{" => brace = Some(child.start_byte()),
            "}" => {
                if let Some((range, _)) = found.last_mut() {
                    let range: &mut Range<usize> = range;
                    range.end = child.end_byte();
                }
            }
            "string_content" | "escape_sequence" | "\"" => {}
            kind => {
                let start = brace.take();
                let code = &text[child.byte_range()];
                let code = if start.is_some() {
                    Some(code.to_string())
                } else {
                    match kind {
                        "variable_name"
                        | "member_access_expression"
                        | "nullsafe_member_access_expression" => Some(code.to_string()),
                        "subscript_expression" => Some(quoted_key(child, text)),
                        // `${name}`
                        _ => None,
                    }
                };
                found.push((start.unwrap_or(child.start_byte())..child.end_byte(), code));
            }
        }
    }
    found
}

/// `$list[key]` in a string is `$list['key']` in code.
fn quoted_key(subscript: Node, text: &str) -> String {
    let code = &text[subscript.byte_range()];
    match subscript.named_child(1) {
        Some(key) if key.kind() == "name" => {
            let key =
                key.start_byte() - subscript.start_byte()..key.end_byte() - subscript.start_byte();
            format!(
                "{}'{}'{}",
                &code[..key.start],
                &code[key.clone()],
                &code[key.end..]
            )
        }
        _ => code.to_string(),
    }
}

/// The text between the quotes, if the string has no prefix such as `b`.
pub fn between_quotes<'a>(node: Node, text: &'a str) -> Option<(char, Range<usize>, &'a str)> {
    let written = &text[node.byte_range()];
    let quote = written.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    if written.len() < 2 || !written.ends_with(quote) {
        return None;
    }
    let range = node.start_byte() + 1..node.end_byte() - 1;
    Some((quote, range.clone(), &text[range]))
}

pub fn has_variables(node: Node, text: &str) -> bool {
    !interpolations(node, text).is_empty()
}

/// Whether `offset` is in the text of a string: not in a variable, nor in the
/// middle of an escape.
pub fn is_in_text(node: Node, text: &str, offset: usize) -> bool {
    let mut cursor = node.walk();
    let is_in_escape = node.children(&mut cursor).any(|child| {
        child.kind() == "escape_sequence"
            && child.start_byte() < offset
            && offset < child.end_byte()
    });
    // `\d` is no escape, but its backslash would escape a quote put after it.
    let before = &text[node.start_byte()..offset];
    let backslashes = before.len() - before.trim_end_matches('\\').len();
    let is_after_backslash = backslashes % 2 == 1;
    !is_in_escape
        && !is_after_backslash
        && !interpolations(node, text)
            .iter()
            .any(|(range, _)| range.start < offset && offset < range.end)
}

/// The parts of a string with quotes, or `None` for what can't be taken apart.
pub fn parts(node: Node, text: &str) -> Option<Vec<Part>> {
    let (quote, range, written) = between_quotes(node, text)?;
    if quote == '\'' {
        return Some(vec![Part::Text(encode_double(&decode_single(written)))]);
    }
    let mut parts = Vec::new();
    let mut at = range.start;
    for (variable, code) in interpolations(node, text) {
        parts.push(Part::Text(text[at..variable.start].to_string()));
        parts.push(Part::Code(code?));
        at = variable.end;
    }
    parts.push(Part::Text(text[at..range.end].to_string()));
    parts.retain(|part| *part != Part::Text(String::new()));
    Some(parts)
}

/// Writes the parts as one string.
pub fn joined(parts: &[Part]) -> Option<String> {
    let mut written = String::from("\"");
    let mut parts = parts.iter().peekable();
    while let Some(part) = parts.next() {
        match part {
            Part::Code(code) => {
                written.push('{');
                written.push_str(code);
                written.push('}');
            }
            Part::Text(text) => {
                match parts.peek() {
                    // `\x4` and `1` would become `\x41`.
                    Some(Part::Text(_)) if ends_with_number_escape(text) => return None,
                    // A `$` before `{` or a letter isn't text any more.
                    Some(_) if ends_with_plain_dollar(text) => {
                        written.push_str(&text[..text.len() - 1]);
                        written.push_str("\\$");
                    }
                    _ => written.push_str(text),
                }
            }
        }
    }
    written.push('"');
    Some(written)
}

fn ends_with_number_escape(text: &str) -> bool {
    let bytes = text.as_bytes();
    let tail = &bytes[bytes.len().saturating_sub(3)..];
    tail.iter()
        .position(|byte| *byte == b'\\')
        .is_some_and(|at| matches!(tail.get(at + 1), Some(b'0'..=b'7' | b'x' | b'u')))
}

fn ends_with_plain_dollar(text: &str) -> bool {
    text.strip_suffix('$').is_some_and(|before| {
        let backslashes = before.len() - before.trim_end_matches('\\').len();
        backslashes % 2 == 0
    })
}

/// Text between double quotes, in single quotes if that is the same.
pub fn quoted(text: &str) -> String {
    if text.contains(['\\', '$', '\'']) {
        format!("\"{text}\"")
    } else {
        format!("'{text}'")
    }
}

/// A string in quotes as a nowdoc or heredoc.
pub fn to_heredoc(node: Node, text: &str) -> Option<String> {
    let (quote, range, written) = between_quotes(node, text)?;
    let content = if quote == '\'' {
        decode_single(written)
    } else {
        let mut content = String::new();
        let mut at = range.start;
        for (variable, _) in interpolations(node, text) {
            content.push_str(&quotes_unescaped(&text[at..variable.start]));
            content.push_str(&text[variable.clone()]);
            at = variable.end;
        }
        content.push_str(&quotes_unescaped(&text[at..range.end]));
        content
    };
    // A line that starts with the marker would end the string.
    let mut marker = String::from("TEXT");
    while content
        .lines()
        .any(|line| line.trim_start().starts_with(&marker))
    {
        marker.push('_');
    }
    Some(if quote == '\'' {
        format!("<<<'{marker}'\n{content}\n{marker}")
    } else {
        format!("<<<{marker}\n{content}\n{marker}")
    })
}

/// A nowdoc or heredoc as a string in quotes.
pub fn from_heredoc(node: Node, text: &str) -> Option<String> {
    let end_tag = node.child_by_field_name("end_tag")?;
    let start = node.start_byte() + text[node.byte_range()].find('\n')? + 1;
    let last_line = text[..end_tag.start_byte()].rfind('\n')? + 1;
    let indent = &text[last_line..end_tag.start_byte()];
    if text[..last_line].ends_with("\r\n") || !indent.trim().is_empty() {
        return None;
    }
    // The line break before the marker isn't part of the string.
    let end = last_line.saturating_sub(1).max(start);

    let mut content = String::new();
    let mut add = |range: Range<usize>, is_text: bool| -> Option<()> {
        let mut rest = &text[range.clone()];
        if range.start == start && is_text && !rest.is_empty() && !rest.starts_with('\n') {
            rest = rest.strip_prefix(indent)?;
        }
        let mut lines = rest.split('\n');
        let mut unindented = lines.next().unwrap_or_default().to_string();
        for line in lines {
            unindented.push('\n');
            unindented.push_str(if line.trim().is_empty() {
                line.strip_prefix(indent).unwrap_or_default()
            } else {
                line.strip_prefix(indent)?
            });
        }
        content.push_str(&match (is_text, node.kind()) {
            (true, "nowdoc") => encode_single(&unindented),
            (true, _) => quotes_escaped(&unindented),
            (false, _) => rest.to_string(),
        });
        Some(())
    };
    if node.kind() == "nowdoc" {
        add(start..end, true)?;
        return Some(format!("'{content}'"));
    }
    let mut at = start;
    if let Some(body) = node.child_by_field_name("value") {
        for (variable, _) in interpolations(body, text) {
            // An indented line that starts with a variable is left alone.
            if variable.start == start && !indent.is_empty() {
                return None;
            }
            add(at..variable.start, true)?;
            add(variable.clone(), false)?;
            at = variable.end;
        }
    }
    add(at..end, true)?;
    Some(format!("\"{content}\""))
}
