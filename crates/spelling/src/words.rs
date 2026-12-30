//! Splitting text and names into the words to check.

use std::ops::Range;

/// Shorter words are mostly abbreviations.
const MIN_LETTERS: usize = 4;

/// The byte ranges of the words of `text`: `recieveMail_to` has `recieve` and
/// `Mail`. Left out are web and e-mail addresses, paths, HTML tags, escapes,
/// placeholders, doc tags such as `@param`, colors, and codes with digits in
/// them. `has_escapes`: whether `\n` is a line break, or a name after a `\`.
pub fn words(text: &str, has_escapes: bool) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut chunk_start = 0;
    let mut in_tag = false;
    for chunk in text.split_inclusive(char::is_whitespace) {
        let start = chunk_start;
        chunk_start += chunk.len();
        if is_address(chunk) {
            continue;
        }
        words_of_chunk(chunk, start, has_escapes, &mut in_tag, &mut found);
    }
    found
}

fn is_address(chunk: &str) -> bool {
    let chunk = chunk.trim_matches(|c: char| !c.is_alphanumeric());
    chunk.contains("://")
        || chunk.starts_with("www.")
        || (chunk.contains('@') && chunk.contains('.'))
}

fn words_of_chunk(
    chunk: &str,
    start: usize,
    has_escapes: bool,
    in_tag: &mut bool,
    found: &mut Vec<Range<usize>>,
) {
    let chars: Vec<(usize, char)> = chunk.char_indices().collect();
    let mut ix = 0;
    while ix < chars.len() {
        let (_, c) = chars[ix];
        let next = chars.get(ix + 1).map(|(_, c)| *c);
        if *in_tag {
            *in_tag = c != '>';
            ix += 1;
            continue;
        }
        if c == '<' && next.is_some_and(|next| next.is_ascii_alphabetic() || next == '/') {
            // A `<` that is never closed is a comparison, not a tag.
            *in_tag = chunk[chars[ix].0..].contains('>') || next != Some(' ');
            ix += 1;
            continue;
        }
        // `\n`, `%s`: the letter isn't part of the word after it.
        let is_escape = match c {
            '\\' => has_escapes && matches!(next, Some('n' | 'r' | 't' | 'v' | 'e' | 'f' | 'u')),
            '%' => next.is_some_and(|next| next.is_ascii_alphabetic()),
            _ => false,
        };
        if is_escape {
            ix += 2;
            continue;
        }
        if !c.is_alphabetic() {
            ix += 1;
            continue;
        }

        let first = ix;
        let mut has_digit = first > 0 && chars[first - 1].1.is_ascii_digit();
        while ix < chars.len() {
            let c = chars[ix].1;
            // The apostrophe of "doesn't".
            let joins = matches!(c, '\'' | '’')
                && ix > first
                && chars.get(ix + 1).is_some_and(|(_, c)| c.is_alphabetic());
            if c.is_ascii_digit() {
                has_digit = true;
            } else if !c.is_alphabetic() && !joins {
                break;
            }
            ix += 1;
        }
        let before = first.checked_sub(1).map(|ix| chars[ix].1);
        let after = chars.get(ix).map(|(_, c)| *c);
        let is_entity = before == Some('&') && after == Some(';');
        // `yyyy`, `ffffff`.
        let is_pattern = chars[first..ix]
            .iter()
            .all(|(_, c)| c.eq_ignore_ascii_case(&chars[first].1));
        if has_digit || is_entity || is_pattern || matches!(before, Some('@' | '#')) {
            continue;
        }
        split_humps(&chars[first..ix], chunk, start, found);
    }
}

/// `HTMLParser` is `HTML` and `Parser`; `URLs` stays whole.
fn split_humps(chars: &[(usize, char)], chunk: &str, start: usize, found: &mut Vec<Range<usize>>) {
    let mut first = 0;
    for ix in 1..=chars.len() {
        let ends = ix == chars.len() || {
            let previous = chars[ix - 1].1;
            let c = chars[ix].1;
            let next = chars.get(ix + 1).map(|(_, c)| *c);
            let after_next = chars.get(ix + 2).map(|(_, c)| *c);
            let is_plural = next == Some('s') && !after_next.is_some_and(char::is_lowercase);
            c.is_uppercase()
                && (previous.is_lowercase()
                    || (previous.is_uppercase()
                        && next.is_some_and(char::is_lowercase)
                        && !is_plural))
        };
        if !ends {
            continue;
        }
        if ix - first >= MIN_LETTERS {
            let last = &chunk[chars[ix - 1].0..];
            let end = chars[ix - 1].0 + last.chars().next().map_or(0, char::len_utf8);
            found.push(start + chars[first].0..start + end);
        }
        first = ix;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Vec<&str> {
        words(text, true)
            .into_iter()
            .map(|range| &text[range])
            .collect()
    }

    #[test]
    fn splits_names() {
        assert_eq!(split("recieveMail_toUser"), ["recieve", "Mail", "User"]);
        assert_eq!(
            split("HTMLParser listURLs"),
            ["HTML", "Parser", "list", "URLs"]
        );
        assert_eq!(split("RTCL_PLUGIN_FILE"), ["RTCL", "PLUGIN", "FILE"]);
        assert_eq!(split("$user_name"), ["user", "name"]);
    }

    #[test]
    fn leaves_out_what_is_not_prose() {
        assert_eq!(
            split("see https://exmaple.com/recieve now"),
            Vec::<&str>::new()
        );
        assert_eq!(split("mail joohn@exmaple.com today"), ["mail", "today"]);
        assert_eq!(split("@parm string"), ["string"]);
        assert_eq!(split("one\\nTwoo %sthree"), ["Twoo", "three"]);
        assert_eq!(split("&hellp; word yyyy #fefefa"), ["word"]);
        assert_eq!(
            split("<div class=\"abcdx fooo\">Text</div> more"),
            ["Text", "more"]
        );
        assert_eq!(split("a1b2c3deadbeef 12pxwide word"), ["word"]);
    }

    #[test]
    fn a_backslash_can_be_part_of_a_name() {
        let text = "@see Monolog\\Runtime\\name";
        let found: Vec<_> = words(text, false)
            .into_iter()
            .map(|range| &text[range])
            .collect();
        assert_eq!(found, ["Monolog", "Runtime", "name"]);
    }

    #[test]
    fn keeps_apostrophes_and_accents() {
        assert_eq!(
            split("doesn't 'quoted' café-goer"),
            ["doesn't", "quoted", "café", "goer"]
        );
    }
}
