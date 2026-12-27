//! PhpStorm's structure commands for Markdown: header levels, the generated
//! table of contents, and Backspace removing a list marker.

use std::ops::Range;

use crate::folding::{fence, heading_level, is_toc_marker};
use crate::text_edits::Replacement;

pub(crate) fn line_range(text: &str, offset: usize) -> Range<usize> {
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    start..end
}

/// Sets the heading level of the line under `cursor`: 0 makes it plain text.
pub(crate) fn set_heading_level(text: &str, cursor: usize, level: usize) -> Replacement {
    let line = line_range(text, cursor);
    let content = &text[line.clone()];
    let old_prefix = match heading_level(content) {
        Some(old) => {
            let hashes_start = content.len() - content.trim_start_matches(' ').len();
            let after = hashes_start + old;
            let spaces = content[after..].len() - content[after..].trim_start().len();
            after + spaces
        }
        None => 0,
    };
    let new_prefix = if level == 0 {
        String::new()
    } else {
        format!("{} ", "#".repeat(level.min(6)))
    };
    let column = (cursor - line.start).saturating_sub(old_prefix);
    let caret = new_prefix.len() + column;
    Replacement {
        range: line.start..line.start + old_prefix,
        text: new_prefix,
        selection: caret..caret,
    }
}

/// "Increase Header Level" (`delta` 1, `#` → `##`, plain text → `#`) and
/// "Decrease Header Level" (-1, `#` → plain text).
pub(crate) fn change_heading_level(text: &str, cursor: usize, delta: isize) -> Option<Replacement> {
    let line = line_range(text, cursor);
    let current = heading_level(&text[line]).unwrap_or(0) as isize;
    let level = (current + delta).clamp(0, 6);
    (level != current).then(|| set_heading_level(text, cursor, level as usize))
}

/// The anchor GitHub gives a heading: lower case, spaces to dashes, other
/// punctuation dropped.
pub(crate) fn heading_anchor(title: &str) -> String {
    title
        .trim()
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect()
}

pub(crate) struct Heading {
    pub level: usize,
    pub title: String,
    /// What a link to it says after `#`; repeated titles are numbered.
    pub anchor: String,
    /// The offset of its line.
    pub start: usize,
}

/// The headings of a file, without those in code fences or in a generated
/// table of contents.
pub(crate) fn headings(text: &str) -> Vec<Heading> {
    let mut headings = Vec::new();
    let mut seen: std::collections::HashMap<String, usize> = Default::default();
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_toc = false;
    let mut next_start = 0;
    for line in text.split_inclusive('\n') {
        let start = next_start;
        next_start += line.len();
        let line = line.trim_end_matches(['\n', '\r']);
        if let Some((ch, count)) = in_fence {
            if fence(line).is_some_and(|(c, n)| c == ch && n >= count) {
                in_fence = None;
            }
            continue;
        }
        if let Some(opened) = fence(line) {
            in_fence = Some(opened);
            continue;
        }
        if is_toc_marker(line) {
            in_toc = !in_toc;
            continue;
        }
        if in_toc {
            continue;
        }
        let Some(level) = heading_level(line) else {
            continue;
        };
        let title = line
            .trim_start()
            .trim_start_matches('#')
            .trim()
            .trim_end_matches('#')
            .trim();
        if title.is_empty() {
            continue;
        }
        let mut anchor = heading_anchor(title);
        let count = seen.entry(anchor.clone()).or_insert(0);
        if *count > 0 {
            anchor = format!("{anchor}-{count}");
        }
        *count += 1;
        headings.push(Heading {
            level,
            title: title.to_string(),
            anchor,
            start,
        });
    }
    headings
}

/// The `<!-- TOC -->` block PhpStorm generates: one `* [Title](#anchor)` line
/// per heading, nested two spaces per level.
pub(crate) fn table_of_contents(text: &str) -> String {
    let headings = headings(text);
    let top = headings
        .iter()
        .map(|heading| heading.level)
        .min()
        .unwrap_or(1);
    let mut toc = String::from("<!-- TOC -->\n");
    for Heading {
        level,
        title,
        anchor,
        ..
    } in headings
    {
        toc.push_str(&"  ".repeat(level - top));
        toc.push_str(&format!("* [{title}](#{anchor})\n"));
    }
    toc.push_str("<!-- TOC -->");
    toc
}

/// "Generate Table Of Contents" at the cursor's line, or "Update Table Of
/// Contents" when the file already has one.
pub(crate) fn table_of_contents_edit(text: &str, cursor: usize) -> Replacement {
    let toc = table_of_contents(text);
    let markers: Vec<usize> = text
        .match_indices("<!-- TOC -->")
        .map(|(offset, _)| offset)
        .filter(|offset| is_toc_marker(&text[line_range(text, *offset)]))
        .collect();
    if let [open, close, ..] = markers[..] {
        let end = close + "<!-- TOC -->".len();
        return Replacement {
            range: open..end,
            selection: toc.len()..toc.len(),
            text: toc,
        };
    }
    let line = line_range(text, cursor);
    let insert = if text[line.clone()].trim().is_empty() {
        line.start
    } else {
        line.end
    };
    // One blank line between the text above and the table of contents.
    let before = &text[..insert];
    let gap = if before.is_empty() || before.ends_with("\n\n") {
        ""
    } else if before.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    let block = format!("{gap}{toc}\n");
    Replacement {
        range: insert..insert,
        selection: block.len()..block.len(),
        text: block,
    }
}

/// Whether the file has a table of contents that no longer matches its headings
/// (for PhpStorm's "Outdated table of contents section" check, not built yet).
#[cfg(test)]
pub(crate) fn table_of_contents_is_outdated(text: &str) -> bool {
    let Some(open) = text.find("<!-- TOC -->") else {
        return false;
    };
    let Some(close) = text[open + 12..].find("<!-- TOC -->") else {
        return false;
    };
    let current = &text[open..open + 12 + close + 12];
    current.trim() != table_of_contents(text)
}

/// PhpStorm's smart Backspace: with the cursor right after a list marker
/// (`- `, `* `, `1. `, `- [ ] `), the marker goes and the indent stays.
pub(crate) fn list_marker_backspace(text: &str, cursor: usize) -> Option<Replacement> {
    let line = line_range(text, cursor);
    let before = &text[line.start..cursor];
    let indent = before.len() - before.trim_start().len();
    let marker = &before[indent..];
    let bullet = marker.strip_prefix(['-', '*', '+']).or_else(|| {
        let digits = marker.chars().take_while(char::is_ascii_digit).count();
        (digits > 0)
            .then(|| marker[digits..].strip_prefix(['.', ')']))
            .flatten()
    })?;
    let rest = bullet.strip_prefix(' ')?;
    let rest = match rest.strip_prefix('[') {
        Some(task) => task.strip_prefix([' ', 'x', 'X'])?.strip_prefix("] ")?,
        None => rest,
    };
    rest.is_empty().then(|| Replacement {
        range: line.start + indent..cursor,
        text: String::new(),
        selection: 0..0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(text: &str, replacement: &Replacement) -> String {
        format!(
            "{}{}{}",
            &text[..replacement.range.start],
            replacement.text,
            &text[replacement.range.end..]
        )
    }

    #[test]
    fn heading_levels() {
        let text = "Title\n## Sub\n";
        let up = change_heading_level(text, 2, 1).unwrap();
        assert_eq!(apply(text, &up), "# Title\n## Sub\n");
        let down = change_heading_level(text, 8, -1).unwrap();
        assert_eq!(apply(text, &down), "Title\n# Sub\n");
        let plain = change_heading_level("# A\n", 1, -1).unwrap();
        assert_eq!(apply("# A\n", &plain), "A\n");
        assert!(change_heading_level("A\n", 0, -1).is_none());
        assert!(change_heading_level("###### A\n", 0, 1).is_none());
    }

    #[test]
    fn toc_generates_and_updates() {
        let text = "# Intro\n## Set up\n```\n# not this\n```\n## Set up\n";
        assert_eq!(
            table_of_contents(text),
            "<!-- TOC -->\n* [Intro](#intro)\n  * [Set up](#set-up)\n  * [Set up](#set-up-1)\n<!-- TOC -->"
        );
        let with_toc = format!("{}\n\n{text}", "<!-- TOC -->\n* [Old](#old)\n<!-- TOC -->");
        assert!(table_of_contents_is_outdated(&with_toc));
        let updated = apply(&with_toc, &table_of_contents_edit(&with_toc, 0));
        assert!(!table_of_contents_is_outdated(&updated));
        assert!(updated.contains("* [Intro](#intro)"));

        let toc = "<!-- TOC -->\n* [A](#a)\n<!-- TOC -->\n";
        for (text, cursor) in [("# A", 3), ("# A\n", 4), ("# A\n\n", 5)] {
            assert_eq!(
                apply(text, &table_of_contents_edit(text, cursor)),
                format!("# A\n\n{toc}")
            );
        }
    }

    #[test]
    fn backspace_after_list_markers() {
        for (text, cursor, expected) in [
            ("- ", 2, ""),
            ("  * ", 4, "  "),
            ("3. ", 3, ""),
            ("- [ ] ", 6, ""),
        ] {
            let replacement = list_marker_backspace(text, cursor).unwrap();
            assert_eq!(apply(text, &replacement), expected, "{text:?}");
        }
        assert!(list_marker_backspace("- item", 6).is_none());
        assert!(list_marker_backspace("text", 4).is_none());
    }
}

/// A new table (PhpStorm's Insert › Table): a header row, the delimiter row
/// and `rows` empty rows; the cursor lands in the first header cell.
pub(crate) fn table_template(
    text: &str,
    cursor: usize,
    columns: usize,
    rows: usize,
) -> Replacement {
    let columns = columns.max(1);
    let width = 8;
    let cell = |content: &str| format!(" {content:<width$} |");
    let mut table = String::from("|");
    for column in 1..=columns {
        table.push_str(&cell(&format!("Column {column}")));
    }
    table.push_str("\n|");
    for _ in 0..columns {
        table.push_str(&format!("{}|", "-".repeat(width + 2)));
    }
    for _ in 0..rows {
        table.push_str("\n|");
        for _ in 0..columns {
            table.push_str(&cell(""));
        }
    }
    let line = line_range(text, cursor);
    let (prefix, start) = if text[line.clone()].trim().is_empty() {
        (String::new(), line.start)
    } else {
        ("\n\n".to_string(), line.end)
    };
    let block = format!("{prefix}{table}\n");
    let first_cell = prefix.len() + 2;
    Replacement {
        range: if prefix.is_empty() {
            line
        } else {
            start..start
        },
        selection: first_cell..first_cell + "Column 1".len(),
        text: block,
    }
}

#[cfg(test)]
mod table_template_tests {
    use super::*;

    #[test]
    fn inserts_a_table_with_the_header_selected() {
        let replacement = table_template("", 0, 2, 1);
        assert_eq!(
            replacement.text,
            "| Column 1 | Column 2 |\n|----------|----------|\n|          |          |\n"
        );
        assert_eq!(&replacement.text[replacement.selection.clone()], "Column 1");
        let after_text = table_template("Intro", 5, 1, 0);
        assert!(after_text.text.starts_with("\n\n| Column 1 |"));
        assert_eq!(&after_text.text[after_text.selection.clone()], "Column 1");
    }
}
