//! Problems that show from a Markdown file's text alone: links with spaces in
//! their address, wrongly numbered lists, and table rows that lose text.

use std::ops::Range;

use language::DiagnosticSeverity;
use pulldown_cmark::{Event, Parser, Tag, TagEnd};

use crate::{
    folding::is_toc_marker,
    inspections::PARSE_OPTIONS,
    link_targets::encode,
    structure_edits::{line_range, table_of_contents_edit},
    text_edits::cell_spans,
};

/// What a click on the light bulb does about a problem.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fix {
    pub title: String,
    pub edits: Vec<(Range<usize>, String)>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Problem {
    pub range: Range<usize>,
    pub severity: DiagnosticSeverity,
    pub message: String,
    pub fix: Option<Fix>,
}

impl Problem {
    pub fn warning(range: Range<usize>, message: impl Into<String>) -> Self {
        Self {
            range,
            severity: DiagnosticSeverity::WARNING,
            message: message.into(),
            fix: None,
        }
    }

    fn with_fix(mut self, title: &str, edits: Vec<(Range<usize>, String)>) -> Self {
        self.fix = Some(Fix {
            title: title.into(),
            edits,
        });
        self
    }
}

struct List {
    /// The number of its first item; `None` for a bulleted list.
    start: Option<u64>,
    /// The number each item is written with.
    numbers: Vec<(u64, Range<usize>)>,
}

pub(crate) fn text_problems(text: &str) -> Vec<Problem> {
    let mut problems = Vec::new();
    let mut lists: Vec<List> = Vec::new();
    let mut columns = 0;
    let mut table = 0..0;
    // Where `[text](address)` is not an attempt at a link.
    let mut skipped: Vec<Range<usize>> = Vec::new();
    for (event, range) in Parser::new_ext(text, PARSE_OPTIONS).into_offset_iter() {
        match event {
            Event::Start(Tag::List(start)) => lists.push(List {
                start,
                numbers: Vec::new(),
            }),
            Event::Start(Tag::Item) => {
                if let Some(list) = lists.last_mut()
                    && list.start.is_some()
                {
                    list.numbers.extend(item_number(text, range.start));
                }
            }
            Event::End(TagEnd::List(_)) => {
                if let Some(list) = lists.pop() {
                    problems.extend(numbering_problems(&list));
                }
            }
            Event::Start(Tag::Table(_)) => table = range,
            Event::Start(Tag::TableHead) => {
                let row = trimmed(text, range);
                columns = row_cells(&text[row.clone()]).len();
                if !text[row.clone()].starts_with('|') || !ends_with_border(&text[row.clone()]) {
                    problems.push(Problem {
                        range: row,
                        severity: DiagnosticSeverity::INFORMATION,
                        message: "Table has no borders at its sides".into(),
                        fix: Some(Fix {
                            title: "Add borders to the table".into(),
                            edits: border_edits(text, table.clone()),
                        }),
                    });
                }
            }
            Event::Start(Tag::TableRow) => {
                problems.extend(row_problem(text, trimmed(text, range), columns));
            }
            Event::Start(
                Tag::CodeBlock(_) | Tag::MetadataBlock(_) | Tag::Link { .. } | Tag::Image { .. },
            )
            | Event::Code(_)
            | Event::Html(_)
            | Event::InlineHtml(_) => skipped.push(range),
            _ => {}
        }
    }
    problems.extend(spaced_addresses(text, &skipped));
    problems.extend(outdated_contents(text));
    problems
}

/// The `|`s missing at the start and the end of a table's rows.
fn border_edits(text: &str, table: Range<usize>) -> Vec<(Range<usize>, String)> {
    let mut edits = Vec::new();
    let mut next = line_range(text, table.start).start;
    while next < table.end {
        let line = line_range(text, next);
        next = line.end + 1;
        let start = line.start.max(table.start);
        // The rows of a table in a quote start with `>`.
        let quote = text[start..line.end]
            .find(|c: char| c != '>' && !c.is_whitespace())
            .unwrap_or(line.end - start);
        let row = trimmed(text, start + quote..line.end);
        if row.is_empty() {
            continue;
        }
        if !text[row.clone()].starts_with('|') {
            edits.push((row.start..row.start, "| ".to_string()));
        }
        if !ends_with_border(&text[row.clone()]) {
            edits.push((row.end..row.end, " |".to_string()));
        }
    }
    edits
}

fn outdated_contents(text: &str) -> Option<Problem> {
    let mut markers = text
        .match_indices("<!-- TOC -->")
        .map(|(offset, _)| line_range(text, offset))
        .filter(|line| is_toc_marker(&text[line.clone()]));
    let (marker, _) = (markers.next()?, markers.next()?);
    let update = table_of_contents_edit(text, 0);
    if text[update.range.clone()].replace("\r\n", "\n") == update.text {
        return None;
    }
    Some(
        Problem::warning(marker, "Outdated table of contents").with_fix(
            "Update table of contents",
            vec![(update.range, update.text)],
        ),
    )
}

fn trimmed(text: &str, range: Range<usize>) -> Range<usize> {
    let row = &text[range.clone()];
    let start = range.start + (row.len() - row.trim_start().len());
    start..start + row.trim().len()
}

fn item_number(text: &str, start: usize) -> Option<(u64, Range<usize>)> {
    let rest = &text[start..];
    let start = start + (rest.len() - rest.trim_start().len());
    let digits = text[start..]
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len() - start);
    let range = start..start + digits;
    Some((text[range.clone()].parse().ok()?, range))
}

/// What makes the lists of a file count up.
pub(crate) fn list_number_edits(text: &str) -> Vec<(Range<usize>, String)> {
    let mut edits = Vec::new();
    let mut lists: Vec<List> = Vec::new();
    for (event, range) in Parser::new_ext(text, PARSE_OPTIONS).into_offset_iter() {
        match event {
            Event::Start(Tag::List(start)) => lists.push(List {
                start,
                numbers: Vec::new(),
            }),
            Event::Start(Tag::Item) => {
                if let Some(list) = lists.last_mut()
                    && list.start.is_some()
                {
                    list.numbers.extend(item_number(text, range.start));
                }
            }
            Event::End(TagEnd::List(_)) => edits.extend(lists.pop().iter().flat_map(wrong_numbers)),
            _ => {}
        }
    }
    edits.sort_by_key(|(range, _)| range.start);
    edits
}

/// Items must count up from the first one. Repeating the first number on
/// every item is a common way to leave the counting to the renderer.
fn wrong_numbers(list: &List) -> Vec<(Range<usize>, String)> {
    let Some((first, _)) = list.numbers.first() else {
        return Vec::new();
    };
    if list.numbers.iter().all(|(number, _)| number == first) {
        return Vec::new();
    }
    list.numbers
        .iter()
        .zip(*first..)
        .filter(|((number, _), expected)| number != expected)
        .map(|((_, range), expected)| (range.clone(), expected.to_string()))
        .collect()
}

fn numbering_problems(list: &List) -> Vec<Problem> {
    let wrong = wrong_numbers(list);
    wrong
        .iter()
        .map(|(range, expected)| {
            Problem::warning(
                range.clone(),
                format!("Wrong list number, should be {expected}"),
            )
            .with_fix("Correct the numbers of the list", wrong.clone())
        })
        .collect()
}

fn is_escaped(line: &str, index: usize) -> bool {
    let backslashes = line[..index]
        .bytes()
        .rev()
        .take_while(|byte| *byte == b'\\')
        .count();
    backslashes % 2 == 1
}

fn ends_with_border(row: &str) -> bool {
    row.ends_with('|') && !is_escaped(row, row.len() - 1)
}

/// The cells of a row, with or without borders at its sides.
fn row_cells(row: &str) -> Vec<Range<usize>> {
    let mut cells = cell_spans(row);
    if !row.starts_with('|') {
        let end = cells.first().map_or(row.len(), |cell| cell.start - 1);
        cells.insert(0, 0..end);
    }
    cells
}

fn row_problem(text: &str, row: Range<usize>, columns: usize) -> Option<Problem> {
    let line = &text[row.clone()];
    if let Some(pipe) = pipe_in_code(line) {
        let start = row.start + pipe;
        let problem = Problem::warning(
            start..start + 1,
            "This '|' ends the table cell, write '\\|' inside code",
        );
        return Some(problem.with_fix("Escape as '\\|'", vec![(start..start, "\\".to_string())]));
    }
    let extra = row_cells(line).get(columns)?.start;
    let range = trimmed(text, row.start + extra..row.end);
    Some(Problem::warning(
        range,
        "More cells than the table has columns, this text is not shown",
    ))
}

/// The first unescaped `|` between a pair of backtick runs.
fn pipe_in_code(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let run = |from: usize| bytes[from..].iter().take_while(|b| **b == b'`').count();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'`' || is_escaped(line, index) {
            index += 1;
            continue;
        }
        let length = run(index);
        let content = index + length;
        let mut close = content;
        while close < bytes.len() && (bytes[close] != b'`' || run(close) != length) {
            close += run(close).max(1);
        }
        if close >= bytes.len() {
            index = content;
            continue;
        }
        if let Some((pipe, _)) = line[content..close]
            .match_indices('|')
            .find(|(pipe, _)| !is_escaped(line, content + pipe))
        {
            return Some(content + pipe);
        }
        index = close + length;
    }
    None
}

/// Addresses with a space, which keep `[text](my file.md)` from being a link.
fn spaced_addresses(text: &str, skipped: &[Range<usize>]) -> Vec<Problem> {
    let mut problems = Vec::new();
    for (index, _) in text.match_indices("](") {
        let start = index + 2;
        let line_start = text[..index].rfind('\n').map_or(0, |newline| newline + 1);
        if !text[line_start..index].contains('[')
            || is_escaped(text, index)
            || skipped.iter().any(|range| range.contains(&index))
        {
            continue;
        }
        let line = text[start..].lines().next().unwrap_or_default();
        let Some(end) = line.find(')') else {
            continue;
        };
        let written = &line[..end];
        let address = [" \"", " '"]
            .iter()
            .find_map(|title| written.split_once(title))
            .map_or(written, |(address, _)| address)
            .trim();
        if address.contains(char::is_whitespace)
            && !address.starts_with('<')
            && looks_like_address(address)
        {
            let range = trimmed(text, start..start + address.len() + leading_space(written));
            let problem = Problem::warning(
                range.clone(),
                "A link address can't have spaces, write %20 or put it in <…>",
            );
            // Only the spaces: the rest may be escaped already.
            let written = text[range.clone()]
                .split(char::is_whitespace)
                .collect::<Vec<_>>()
                .join(&encode(" "));
            problems.push(problem.with_fix("Replace spaces with %20", vec![(range, written)]));
        }
    }
    problems
}

fn leading_space(text: &str) -> usize {
    text.len() - text.trim_start().len()
}

/// Tells an address from a remark in parentheses after `[text]`.
fn looks_like_address(address: &str) -> bool {
    let has_extension = address.rsplit_once('.').is_some_and(|(name, extension)| {
        !name.ends_with(char::is_whitespace)
            && (1..=5).contains(&extension.len())
            && extension.chars().all(|c| c.is_ascii_alphanumeric())
    });
    let has_folder = address
        .split_whitespace()
        .next()
        .is_some_and(|first| first.contains('/'));
    has_extension || has_folder || address.starts_with('#') || address.contains("://")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problems(text: &str) -> Vec<(&str, String)> {
        text_problems(text)
            .into_iter()
            .map(|problem| (&text[problem.range], problem.message))
            .collect()
    }

    fn ranges(text: &str) -> Vec<&str> {
        problems(text).into_iter().map(|(range, _)| range).collect()
    }

    /// The text after the fix of its first problem.
    fn fixed(text: &str) -> String {
        let problem = text_problems(text).into_iter().next().unwrap();
        let mut fixed = text.to_string();
        for (range, new_text) in problem.fix.unwrap().edits.into_iter().rev() {
            fixed.replace_range(range, &new_text);
        }
        assert_eq!(ranges(&fixed), [""; 0], "{fixed}");
        fixed
    }

    #[test]
    fn fixes() {
        assert_eq!(fixed("[a]( my 1 é.md \"t\")"), "[a]( my%201%20é.md \"t\")");
        assert_eq!(fixed("2. a\n2. b\n9. c\n"), "2. a\n3. b\n4. c\n");
        assert_eq!(
            fixed("| a |\n|---|\n| `x|y` |\n"),
            "| a |\n|---|\n| `x\\|y` |\n"
        );
        assert_eq!(
            fixed("x\n\na | b\n---|---\n| 1 | 2\n3 | 4 |\n\ny | z"),
            "x\n\n| a | b |\n| ---|--- |\n| 1 | 2 |\n| 3 | 4 |\n\ny | z"
        );
        assert_eq!(
            fixed("> a | b\n> ---|---\n> 1 | 2"),
            "> | a | b |\n> | ---|--- |\n> | 1 | 2 |"
        );
        assert_eq!(
            fixed("<!-- TOC -->\n* [A](#a)\n<!-- TOC -->\n\n# B\n"),
            "<!-- TOC -->\n* [B](#b)\n<!-- TOC -->\n\n# B\n"
        );
    }

    #[test]
    fn links_with_spaces() {
        assert_eq!(ranges("see [a](my file.md) x"), ["my file.md"]);
        assert_eq!(ranges("![a]( my pics/b.png \"t\")"), ["my pics/b.png"]);
        assert_eq!(ranges("[a](#set up)"), ["#set up"]);
        for fine in [
            "[a](my%20file.md)",
            "[a](<my file.md>)",
            "[a](b.md \"some title.md\")",
            "[optional](see the note below)",
            "`[a](my file.md)`",
            "```\n[a](my file.md)\n```",
            "\\[a\\](my file.md)",
        ] {
            assert_eq!(ranges(fine), [""; 0], "{fine}");
        }
    }

    #[test]
    fn list_numbers() {
        assert_eq!(
            problems("1. a\n2. b\n2. c\n4. d\n"),
            [("2", "Wrong list number, should be 3".to_string())]
        );
        assert_eq!(ranges("1. a\n   1. x\n   3. y\n2. b\n"), ["3"]);
        assert_eq!(ranges("> 1. a\n> 3. b\n"), ["3"]);
        for fine in [
            "1. a\n1. b\n1. c\n",
            "0. a\n1. b\n",
            "3. a\n4. b\n",
            "1. a\n\ntext\n\n5. b\n",
            "- a\n- b\n",
        ] {
            assert_eq!(ranges(fine), [""; 0], "{fine}");
        }
    }

    #[test]
    fn table_rows() {
        assert_eq!(
            ranges("| a | b |\n|---|---|\n| `x|y` | 1 |\n| `x\\|y` | 1 |\n| `x` | `y` |\n"),
            ["|"]
        );
        assert_eq!(
            ranges("| a | b |\n|---|---|\n| 1 | 2 | 3 | 4 |\n| 1 |\n"),
            ["3 | 4 |"]
        );
        assert_eq!(ranges("a | b\n---|---\n1 | 2\n"), ["a | b"]);
        assert_eq!(
            ranges("a | b\n---|---\n| 1 | 2 |\n1 | 2 | 3\n"),
            ["a | b", "3"]
        );
        assert_eq!(ranges("| a |\n|---|\n| 1 |\n2\n"), [""; 0]);
        assert_eq!(ranges("> | a | b |\n> |---|---|\n> | 1 | 2 |\n"), [""; 0]);
    }
}
