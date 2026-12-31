//! Finding the words of text that people read: Markdown and commit messages.
//! A name of something in code stands out there (`getAdress`, `foo()`, a path),
//! and is left alone.

use std::ops::Range;

use language::BufferSnapshot;

use crate::words::words;

/// The words to check in the text of a Markdown file: not its code, links'
/// addresses, HTML or front matter.
pub fn markdown_words(snapshot: &BufferSnapshot) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    for layer in snapshot.syntax_layers() {
        if layer.language.name().as_ref() != "Markdown" {
            continue;
        }
        let mut nodes = vec![layer.node()];
        while let Some(node) = nodes.pop() {
            if matches!(node.kind(), "inline" | "pipe_table_cell") {
                let range = node.byte_range();
                if range.end <= snapshot.len() {
                    let text: String = snapshot.text_for_range(range.clone()).collect();
                    found.extend(shifted(prose_words(&text), range.start));
                }
            } else {
                nodes.extend(node.children(&mut node.walk()));
            }
        }
    }
    found.sort_by_key(|word| word.start);
    found
}

/// The words to check in a commit message: not Git's comments, nor trailers
/// such as `Co-authored-by`, nor the changes `git commit -v` shows.
pub fn commit_message_words(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let line_start = start;
        start += line.len();
        if line.starts_with('#') {
            if line.contains("-- >8 --") {
                break;
            }
            continue;
        }
        if is_trailer(line) {
            continue;
        }
        let mut skipped = 0;
        if line_start == 0 {
            // `feat: …`, `fixup! …`
            let first = line.split(' ').next().unwrap_or_default();
            if first.ends_with([':', '!']) {
                skipped = first.len();
            }
        }
        found.extend(shifted(prose_words(&line[skipped..]), line_start + skipped));
    }
    found
}

fn is_trailer(line: &str) -> bool {
    line.split_once(": ").is_some_and(|(key, _)| {
        key.contains('-')
            && key.starts_with(|c: char| c.is_ascii_uppercase())
            && key.chars().all(|c| c.is_ascii_alphabetic() || c == '-')
    })
}

fn shifted(words: Vec<Range<usize>>, by: usize) -> impl Iterator<Item = Range<usize>> {
    words
        .into_iter()
        .map(move |word| word.start + by..word.end + by)
}

fn prose_words(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    for part in outside_code(text) {
        let mut start = part.start;
        for token in text[part].split_inclusive(char::is_whitespace) {
            let token_start = start;
            start += token.len();
            let trimmed = token.trim_start_matches(|c: char| !c.is_alphanumeric());
            let token_start = token_start + token.len() - trimmed.len();
            // An apostrophe can end a word, but then nothing is lost.
            let trimmed = trimmed.trim_end_matches(|c: char| !c.is_alphanumeric());
            // `@name`, `#tag`, `$var`, `--option`, `.class`, `/path`.
            let before = text[..token_start].chars().next_back();
            let is_sign = before.is_some_and(|c| "@#$/\\.".contains(c))
                || text[..token_start].ends_with("--");
            if !is_sign && !is_code(trimmed) {
                found.extend(shifted(words(trimmed, false), token_start));
            }
        }
    }
    found
}

/// `getName`, `foo()`, `a_b`, `file.php`, `http://…`, `and/or`, `im**port**ant`.
fn is_code(token: &str) -> bool {
    let is_name = token
        .chars()
        .any(|c| c.is_ascii_digit() || "/\\_@#$=<>{}()[]|:+*~.&%\"".contains(c));
    let has_hump = token
        .chars()
        .zip(token.chars().skip(1))
        .any(|(a, b)| a.is_lowercase() && b.is_uppercase());
    is_name || has_hump
}

/// `text` without `` `code` ``, the addresses of links, and HTML tags.
fn outside_code(text: &str) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let skipped = match c {
            '`' => {
                let ticks = rest.len() - rest.trim_start_matches('`').len();
                Some(end_of_code(rest, ticks).unwrap_or(ticks))
            }
            ']' if rest.starts_with("](") => rest.find(')').map(|end| end + 1),
            '<' if rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || "/!".contains(c)) => {
                rest.find('>').map(|end| end + 1)
            }
            _ => None,
        };
        if let Some(skipped) = skipped {
            parts.push(start..at);
            at += skipped;
            start = at;
        } else {
            at += c.len_utf8();
        }
    }
    parts.push(start..text.len());
    parts
}

/// Where the code that starts with so many backticks ends.
fn end_of_code(text: &str, ticks: usize) -> Option<usize> {
    let mut at = ticks;
    loop {
        at += text[at..].find('`')?;
        let run = text[at..].len() - text[at..].trim_start_matches('`').len();
        at += run;
        if run == ticks {
            return Some(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(text: &str) -> Vec<&str> {
        commit_message_words(text)
            .into_iter()
            .map(|word| &text[word])
            .collect()
    }

    #[test]
    fn leaves_out_code_in_text() {
        let text = "Teh **bold** `codde` and ``a ` b`` [lnik](http://exmaple.com/pathh) \
            <span class=\"clas\">insde</span> getAdress foo_barr() src/fiel.php and/orr \
            @usre #tagg --optoin don't “quoted” v1.2.3 naïve";
        let found: Vec<_> = prose_words(text)
            .into_iter()
            .map(|word| &text[word])
            .collect();
        assert_eq!(found, ["bold", "lnik", "insde", "don't", "quoted", "naïve"]);
        // One backtick alone is not code.
        assert_eq!(prose_words("it ` works").len(), 1);
    }

    #[test]
    fn leaves_out_what_git_adds() {
        assert_eq!(
            commit(
                "feat: Shwo prices\n\nFixes: nothing here\nCo-authored-by: Jaon Dow <j@x.y>\n\
                 # Plese enter the message\n\
                 # ------------------------ >8 ------------------------\ndiffd text\n"
            ),
            ["Shwo", "prices", "Fixes", "nothing", "here"]
        );
        assert_eq!(commit("Update prcies"), ["Update", "prcies"]);
        assert_eq!(commit("chore(depps): bmup it"), ["bmup"]);
    }
}
