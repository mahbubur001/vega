//! Edits behind the formatting strip that work on whole lines or on the link
//! under the cursor: header style, lists, and removing a link.

use std::ops::Range;

use crate::structure_edits::{line_range, set_heading_level};
use crate::text_edits::Replacement;

/// Sets the heading level of the selection's first line and keeps the
/// selection on the same text.
pub(crate) fn set_selection_heading_level(
    text: &str,
    selection: Range<usize>,
    level: usize,
) -> Replacement {
    let mut replacement = set_heading_level(text, selection.start, level);
    let old_end = replacement.range.end;
    let new_end = replacement.text.len();
    let moved = |offset: usize| new_end + offset.saturating_sub(old_end);
    replacement.selection = moved(selection.start)..moved(selection.end);
    replacement
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListKind {
    Unordered,
    Ordered,
    Checkmark,
}

struct ListItem {
    kind: ListKind,
    /// `- ` or `12. `: what nested lines are indented by.
    bullet_len: usize,
    /// The bullet and, for a checkmark item, its `[ ] ` box.
    marker_len: usize,
}

fn indent_len(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

fn list_item(line: &str) -> Option<ListItem> {
    let content = &line[indent_len(line)..];
    let digits = content.bytes().take_while(u8::is_ascii_digit).count();
    let (symbol_len, ordered) = if content.starts_with(['-', '*', '+']) {
        (1, false)
    } else if digits > 0 && content[digits..].starts_with(['.', ')']) {
        (digits + 1, true)
    } else {
        return None;
    };
    let rest = &content[symbol_len..];
    if rest.is_empty() {
        return Some(ListItem {
            kind: if ordered {
                ListKind::Ordered
            } else {
                ListKind::Unordered
            },
            bullet_len: symbol_len,
            marker_len: symbol_len,
        });
    }
    let rest = rest.strip_prefix(' ')?;
    let bullet_len = symbol_len + 1;
    let has_box = !ordered
        && ["[ ]", "[x]", "[X]"].iter().any(|checkbox| {
            rest.strip_prefix(checkbox)
                .is_some_and(|after| after.is_empty() || after.starts_with(' '))
        });
    Some(if has_box {
        ListItem {
            kind: ListKind::Checkmark,
            bullet_len,
            marker_len: bullet_len + rest.len().min(4),
        }
    } else {
        ListItem {
            kind: if ordered {
                ListKind::Ordered
            } else {
                ListKind::Unordered
            },
            bullet_len,
            marker_len: bullet_len,
        }
    })
}

/// The lines a selection touches. A selection that ends at the start of a line
/// doesn't include that line.
fn selected_lines(text: &str, selection: &Range<usize>) -> Range<usize> {
    let start = line_range(text, selection.start).start;
    let last = if selection.end > selection.start && text[..selection.end].ends_with('\n') {
        selection.end - 1
    } else {
        selection.end
    };
    start..line_range(text, last).end
}

/// The kind of list the selected lines are, when they are all one kind.
/// Nested lines don't count.
pub(crate) fn list_kind(text: &str, selection: &Range<usize>) -> Option<ListKind> {
    let block = &text[selected_lines(text, selection)];
    let base = base_indent(block);
    let mut kinds = block
        .split('\n')
        .filter(|line| !line.trim().is_empty() && indent_len(line) <= base)
        .map(|line| list_item(line).map(|item| item.kind));
    let first = kinds.next()??;
    kinds.all(|kind| kind == Some(first)).then_some(first)
}

fn base_indent(block: &str) -> usize {
    block
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .map(indent_len)
        .min()
        .unwrap_or(0)
}

/// The whole list around the item on `line`: its siblings and what is nested
/// in them, but not the list it is itself nested in.
fn list_around(text: &str, line: Range<usize>) -> Range<usize> {
    let content = &text[line.clone()];
    let Some(item) = list_item(content) else {
        return line;
    };
    let indent = indent_len(content);
    let ordered = item.kind == ListKind::Ordered;
    // `Some(true)`: a sibling, so the list reaches this line. `Some(false)`:
    // blank or nested, so the list may go on past it. `None`: the list is over.
    let classify = |line: &str| {
        if line.trim().is_empty() || indent_len(line) > indent {
            return Some(false);
        }
        (indent_len(line) == indent
            && list_item(line).is_some_and(|item| (item.kind == ListKind::Ordered) == ordered))
        .then_some(true)
    };

    let mut start = line.start;
    let mut probe = start;
    while probe > 0 {
        let previous = line_range(text, probe - 1);
        match classify(&text[previous.clone()]) {
            Some(true) => start = previous.start,
            Some(false) => {}
            None => break,
        }
        probe = previous.start;
    }

    let mut end = line.end;
    let mut probe = end;
    while probe < text.len() {
        let next = line_range(text, probe + 1);
        let next_line = &text[next.clone()];
        if classify(next_line).is_none() {
            break;
        }
        if !next_line.trim().is_empty() {
            end = next.end;
        }
        probe = next.end;
    }
    start..end
}

/// PhpStorm's "Create Or Change List". The selected lines, or the whole list
/// under the cursor, become a list of `kind`; if they already are one, the
/// markers are removed. Nested lines keep their text and stay nested.
pub(crate) fn change_list(text: &str, selection: Range<usize>, kind: ListKind) -> Replacement {
    let lines = selected_lines(text, &selection);
    let remove = list_kind(text, &selection) == Some(kind);
    let range = if selection.is_empty() {
        list_around(text, lines)
    } else {
        lines
    };
    let block = &text[range.clone()];
    let base = base_indent(block);
    let only_line = !block.contains('\n');

    let mut output = String::with_capacity(block.len());
    let mut cursor = 0;
    let mut number = 0;
    let mut nested_shift = 0isize;
    let mut line_start = range.start;
    for (index, line) in block.split('\n').enumerate() {
        if index > 0 {
            output.push('\n');
        }
        let output_start = output.len();
        let indent = indent_len(line);
        let (old_prefix, new_prefix) = if line.trim().is_empty() && !only_line {
            (0, String::new())
        } else if indent > base && !only_line {
            let new_indent = if nested_shift >= 0 {
                format!("{}{}", &line[..indent], " ".repeat(nested_shift as usize))
            } else {
                line[..indent.saturating_sub(nested_shift.unsigned_abs())].to_string()
            };
            (indent, new_indent)
        } else {
            let old = list_item(line);
            let bullet = if remove {
                String::new()
            } else if kind == ListKind::Ordered {
                number += 1;
                format!("{number}. ")
            } else {
                "- ".to_string()
            };
            nested_shift =
                bullet.len() as isize - old.as_ref().map_or(0, |item| item.bullet_len) as isize;
            let checkbox = if kind == ListKind::Checkmark && !remove {
                "[ ] "
            } else {
                ""
            };
            // Items that already have the right marker keep it: a ticked box
            // stays ticked and `*` stays `*`.
            let marker = match &old {
                Some(item) if !remove && item.kind == kind && kind != ListKind::Ordered => {
                    nested_shift = 0;
                    line[indent..indent + item.marker_len].to_string()
                }
                _ => format!("{bullet}{checkbox}"),
            };
            (
                indent + old.map_or(0, |item| item.marker_len),
                format!("{}{marker}", &line[..indent]),
            )
        };
        output.push_str(&new_prefix);
        output.push_str(&line[old_prefix..]);
        if (line_start..=line_start + line.len()).contains(&selection.start) {
            cursor = output_start
                + new_prefix.len()
                + (selection.start - line_start).saturating_sub(old_prefix);
        }
        line_start += line.len() + 1;
    }
    Replacement {
        range,
        selection: if selection.is_empty() {
            cursor..cursor
        } else {
            0..output.len()
        },
        text: output,
    }
}

/// An inline link: `[label](address)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineLink {
    range: Range<usize>,
    label: Range<usize>,
}

/// The index of the bracket that closes the one at `open`.
fn closing(line: &str, open: usize, pair: (u8, u8)) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut depth = 0;
    let mut index = open;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 1,
            byte if byte == pair.0 => depth += 1,
            byte if byte == pair.1 => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// The link the selection is in. Images and text in code spans aren't links.
pub(crate) fn link_at(text: &str, selection: &Range<usize>) -> Option<InlineLink> {
    let line_span = line_range(text, selection.start);
    if selection.end > line_span.end {
        return None;
    }
    let line = &text[line_span.clone()];
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'`' => {
                let run = bytes[index..]
                    .iter()
                    .take_while(|byte| **byte == b'`')
                    .count();
                let after = index + run;
                index = line[after..]
                    .find(&line[index..after])
                    .map_or(after, |close| after + close + run);
            }
            b'[' => {
                let is_image = index > 0 && bytes[index - 1] == b'!';
                let link = closing(line, index, (b'[', b']'))
                    .filter(|label_end| bytes.get(label_end + 1) == Some(&b'('))
                    .and_then(|label_end| {
                        let end = closing(line, label_end + 1, (b'(', b')'))? + 1;
                        Some((label_end, end))
                    });
                let Some((label_end, end)) = link else {
                    index += 1;
                    continue;
                };
                let range = line_span.start + index..line_span.start + end;
                if !is_image && range.start <= selection.start && selection.end <= range.end {
                    return Some(InlineLink {
                        range,
                        label: line_span.start + index + 1..line_span.start + label_end,
                    });
                }
                index = end;
            }
            _ => index += 1,
        }
    }
    None
}

/// PhpStorm's "Remove Link": leaves the link's text.
pub(crate) fn remove_link(text: &str, selection: Range<usize>) -> Option<Replacement> {
    let link = link_at(text, &selection)?;
    let label = &text[link.label.clone()];
    let moved = |offset: usize| offset.clamp(link.label.start, link.label.end) - link.label.start;
    Some(Replacement {
        selection: moved(selection.start)..moved(selection.end),
        text: label.to_string(),
        range: link.range,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(text: &str, replacement: &Replacement) -> String {
        let mut text = text.to_string();
        text.replace_range(replacement.range.clone(), &replacement.text);
        text
    }

    fn list(text: &str, selection: Range<usize>, kind: ListKind) -> String {
        apply(text, &change_list(text, selection, kind))
    }

    #[test]
    fn header_style_keeps_the_selection() {
        let text = "intro\n## Big title";
        let replacement = set_selection_heading_level(text, 9..12, 3);
        assert_eq!(apply(text, &replacement), "intro\n### Big title");
        let start = replacement.range.start;
        assert_eq!(start + replacement.selection.start, 10);
        assert_eq!(start + replacement.selection.end, 13);

        let normal = set_selection_heading_level(text, 7..7, 0);
        assert_eq!(apply(text, &normal), "intro\nBig title");
        assert_eq!(normal.selection, 0..0);
    }

    #[test]
    fn makes_changes_and_removes_lists() {
        let plain = "one\ntwo\n\nthree";
        let bullets = list(plain, 0..plain.len(), ListKind::Unordered);
        assert_eq!(bullets, "- one\n- two\n\n- three");
        // With only a cursor the whole list changes.
        let numbers = list(&bullets, 3..3, ListKind::Ordered);
        assert_eq!(numbers, "1. one\n2. two\n\n3. three");
        let boxes = list(&numbers, 4..4, ListKind::Checkmark);
        assert_eq!(boxes, "- [ ] one\n- [ ] two\n\n- [ ] three");
        assert_eq!(list(&boxes, 0..0, ListKind::Checkmark), plain);
    }

    #[test]
    fn list_change_stops_at_the_end_of_the_list() {
        assert_eq!(
            list("text\n- a\n- b\n\nafter", 6..6, ListKind::Ordered),
            "text\n1. a\n2. b\n\nafter"
        );
        // The line the selection only touches the start of stays as it is.
        assert_eq!(list("a\nb\nc", 0..4, ListKind::Unordered), "- a\n- b\nc");
    }

    #[test]
    fn nested_lines_stay_nested() {
        let text = "- a\n  - b\n- c";
        assert_eq!(list(text, 2..2, ListKind::Ordered), "1. a\n   - b\n2. c");
        assert_eq!(list(text, 9..9, ListKind::Ordered), "- a\n  1. b\n- c");
        assert_eq!(
            list("1. a\n   - b", 3..3, ListKind::Unordered),
            "- a\n  - b"
        );
    }

    #[test]
    fn ticked_boxes_and_the_cursor_are_kept() {
        assert_eq!(
            list("- [x] a\n- b", 0..11, ListKind::Checkmark),
            "- [x] a\n- [ ] b"
        );
        let empty = change_list("", 0..0, ListKind::Unordered);
        assert_eq!((empty.text.as_str(), empty.selection), ("- ", 2..2));
        let word = change_list("word", 2..2, ListKind::Ordered);
        assert_eq!(word.selection, 5..5);
    }

    #[test]
    fn list_kinds() {
        assert_eq!(list_kind("- a\n- b", &(0..7)), Some(ListKind::Unordered));
        assert_eq!(list_kind("- a\n1. b", &(0..8)), None);
        assert_eq!(list_kind("- [ ] a", &(3..3)), Some(ListKind::Checkmark));
        assert_eq!(list_kind("12) a", &(0..0)), Some(ListKind::Ordered));
        assert_eq!(list_kind("-a", &(0..0)), None);
        assert_eq!(list_kind("**bold**", &(0..0)), None);
        assert_eq!(list_kind("", &(0..0)), None);
    }

    #[test]
    fn finds_and_removes_links() {
        let text = "see [the [new] docs](https://a.b/c_(d)) now";
        let replacement = remove_link(text, 10..10).unwrap();
        assert_eq!(apply(text, &replacement), "see the [new] docs now");
        assert_eq!(replacement.selection, 5..5);
        assert!(link_at(text, &(1..1)).is_none());
        assert!(link_at(text, &(41..41)).is_none());
        assert!(link_at("![alt](a.png)", &(3..3)).is_none());
        assert!(link_at("`[a](b)`", &(3..3)).is_none());
        assert!(link_at("[ ] é [a](b)", &(9..9)).is_some());
    }
}
