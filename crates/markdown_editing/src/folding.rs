//! Fold ranges for Markdown source, like PhpStorm's: each heading's section,
//! fenced code blocks, front matter and a generated table of contents.
//!
//! Ranges start at the end of the first line (the heading or opening fence
//! stays visible) and end at the end of the last line that belongs to them.

use std::ops::Range;

/// What a fold covers; front matter and tables of contents are collapsed
/// when a file opens, as in PhpStorm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FoldKind {
    Section,
    CodeFence,
    FrontMatter,
    TableOfContents,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fold {
    pub range: Range<usize>,
    pub kind: FoldKind,
}

struct Line<'a> {
    end: usize,
    text: &'a str,
}

fn lines(text: &str) -> Vec<Line<'_>> {
    let mut out = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let content = line.trim_end_matches(['\n', '\r']);
        out.push(Line {
            end: start + content.len(),
            text: content,
        });
        start += line.len();
    }
    out
}

/// The level of an ATX heading (`## Title` → 2).
pub(crate) fn heading_level(line: &str) -> Option<usize> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let level = trimmed.chars().take_while(|c| *c == '#').count();
    let rest = &trimmed[level..];
    ((1..=6).contains(&level) && (rest.is_empty() || rest.starts_with([' ', '\t'])))
        .then_some(level)
}

/// The fence a line opens (``` or ~~~, at least three), with its length.
pub(crate) fn fence(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let ch = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let count = trimmed.chars().take_while(|c| *c == ch).count();
    (count >= 3).then_some((ch, count))
}

pub(crate) fn is_toc_marker(line: &str) -> bool {
    line.trim() == "<!-- TOC -->"
}

pub(crate) fn fold_ranges(text: &str) -> Vec<Fold> {
    let lines = lines(text);
    let mut folds = Vec::new();
    // Lines inside fenced code or front matter, where `#` is not a heading.
    let mut literal = vec![false; lines.len()];

    let mut index = 0;
    if lines.first().is_some_and(|line| line.text == "---") {
        if let Some(close) = (1..lines.len()).find(|&i| lines[i].text == "---") {
            folds.push(Fold {
                range: lines[0].end..lines[close].end,
                kind: FoldKind::FrontMatter,
            });
            literal[..=close].fill(true);
            index = close + 1;
        }
    }

    while index < lines.len() {
        if let Some((ch, count)) = fence(lines[index].text) {
            let close = (index + 1..lines.len()).find(|&i| {
                fence(lines[i].text).is_some_and(|(c, n)| {
                    c == ch && n >= count && lines[i].text.trim().chars().all(|x| x == ch)
                })
            });
            let last = close.unwrap_or(lines.len() - 1);
            if last > index {
                folds.push(Fold {
                    range: lines[index].end..lines[last].end,
                    kind: FoldKind::CodeFence,
                });
            }
            literal[index..=last].fill(true);
            index = last + 1;
            continue;
        }
        if is_toc_marker(lines[index].text)
            && let Some(close) = (index + 1..lines.len()).find(|&i| is_toc_marker(lines[i].text))
        {
            folds.push(Fold {
                range: lines[index].end..lines[close].end,
                kind: FoldKind::TableOfContents,
            });
            index = close + 1;
            continue;
        }
        index += 1;
    }

    let headings: Vec<(usize, usize)> = (0..lines.len())
        .filter(|&i| !literal[i])
        .filter_map(|i| heading_level(lines[i].text).map(|level| (i, level)))
        .collect();
    for (position, &(row, level)) in headings.iter().enumerate() {
        let next = headings[position + 1..]
            .iter()
            .find(|(_, other)| *other <= level)
            .map_or(lines.len(), |(next_row, _)| *next_row);
        let last = (row + 1..next)
            .rev()
            .find(|&i| !lines[i].text.trim().is_empty());
        if let Some(last) = last {
            folds.push(Fold {
                range: lines[row].end..lines[last].end,
                kind: FoldKind::Section,
            });
        }
    }
    folds.sort_by_key(|fold| (fold.range.start, std::cmp::Reverse(fold.range.end)));
    folds
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folded(text: &str) -> Vec<(String, FoldKind)> {
        fold_ranges(text)
            .into_iter()
            .map(|fold| (text[fold.range].to_string(), fold.kind))
            .collect()
    }

    #[test]
    fn sections_run_to_the_next_heading_of_the_same_level() {
        let text = "# A\nintro\n## B\nb text\n\n## C\nc\n# D\nd\n";
        assert_eq!(
            folded(text),
            [
                (
                    "\nintro\n## B\nb text\n\n## C\nc".to_string(),
                    FoldKind::Section
                ),
                ("\nb text".to_string(), FoldKind::Section),
                ("\nc".to_string(), FoldKind::Section),
                ("\nd".to_string(), FoldKind::Section),
            ]
        );
    }

    #[test]
    fn code_front_matter_and_toc() {
        let text = "---\ntitle: x\n---\n<!-- TOC -->\n* [A](#a)\n<!-- TOC -->\n# A\n```sh\n# not a heading\n```\n";
        let folds = folded(text);
        assert!(folds.contains(&("\ntitle: x\n---".to_string(), FoldKind::FrontMatter)));
        assert!(folds.contains(&(
            "\n* [A](#a)\n<!-- TOC -->".to_string(),
            FoldKind::TableOfContents
        )));
        assert!(folds.contains(&("\n# not a heading\n```".to_string(), FoldKind::CodeFence)));
        // The `#` inside the fence doesn't start a section.
        assert!(folds.contains(&(
            "\n```sh\n# not a heading\n```".to_string(),
            FoldKind::Section
        )));
        assert_eq!(folds.len(), 4);
    }

    #[test]
    fn empty_sections_and_non_headings() {
        assert!(fold_ranges("# Only\n").is_empty());
        assert!(fold_ranges("#hashtag\ntext\n").is_empty());
        assert!(fold_ranges("    # indented code\ntext\n").is_empty());
    }
}
