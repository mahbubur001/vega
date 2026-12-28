//! PhpStorm's "Convert to reference link": `[text](address)` becomes
//! `[text][label]`, with `[label]: address` at the end of the file.

use std::ops::Range;

use pulldown_cmark::{Event, LinkType, Parser, Tag};

use crate::{inspections::PARSE_OPTIONS, line_edits::closing, text_inspections::Fix};

/// The inline link the selection is in, and the edits that convert it.
pub(crate) fn reference_link(text: &str, selection: &Range<usize>) -> Option<(Range<usize>, Fix)> {
    let parser = Parser::new_ext(text, PARSE_OPTIONS);
    // The label, and the address and title as written.
    let definitions: Vec<(String, String)> = parser
        .reference_definitions()
        .iter()
        .map(|(label, definition)| {
            let written = text[definition.span.clone()]
                .split_once("]:")
                .map_or("", |(_, target)| target.trim());
            (label.to_string(), written.to_string())
        })
        .collect();
    let mut offsets = parser.into_offset_iter();
    let link = offsets.find_map(|(event, range)| match event {
        Event::Start(Tag::Link {
            link_type: LinkType::Inline,
            ..
        }) if range.start <= selection.start && selection.end <= range.end => Some(range),
        _ => None,
    })?;

    let written = &text[link.clone()];
    let label_end = closing(written, 0, (b'[', b']'))?;
    let shown = &written[1..label_end];
    let target = written[label_end + 1..]
        .strip_prefix('(')?
        .strip_suffix(')')?
        .trim();
    if target.is_empty() || target.contains('\n') {
        return None;
    }

    let mut edits = Vec::new();
    let known = definitions
        .iter()
        .find(|(_, other)| other == target)
        .map(|(label, _)| label.clone());
    let label = known.unwrap_or_else(|| {
        let is_plain = !shown.trim().is_empty()
            && !shown.contains(['[', ']', '\\', '`', '!', '\n', '*', '_', '^']);
        let base = if is_plain { shown.trim() } else { "link" };
        let is_free = |label: &str| {
            !definitions
                .iter()
                .any(|(other, _)| other.to_lowercase() == label.to_lowercase())
        };
        let label = std::iter::once(base.to_string())
            .chain((2..).map(|number| format!("{base} {number}")))
            .find(|label| is_free(label))
            .unwrap_or_else(|| base.to_string());
        let end = text.trim_end().len();
        let last_line = text[..end].lines().last().unwrap_or_default();
        let follows_definition = last_line.starts_with('[') && last_line.contains("]: ");
        let gap = if follows_definition { "\n" } else { "\n\n" };
        edits.push((end..text.len(), format!("{gap}[{label}]: {target}\n")));
        label
    });
    edits.insert(0, (link.clone(), format!("[{shown}][{label}]")));
    Some((
        link,
        Fix {
            title: "Convert to Reference Link".into(),
            edits,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn converted(marked: &str) -> Option<String> {
        let cursor = marked.find('|').unwrap();
        let mut text = marked.replacen('|', "", 1);
        let (_, fix) = reference_link(&text, &(cursor..cursor))?;
        for (range, new_text) in fix.edits.into_iter().rev() {
            text.replace_range(range, &new_text);
        }
        Some(text)
    }

    #[test]
    fn converts_links() {
        assert_eq!(
            converted("see [the d|ocs](a.md \"T\") now\n").as_deref(),
            Some("see [the docs][the docs] now\n\n[the docs]: a.md \"T\"\n")
        );
        assert_eq!(converted("[a](x|)").as_deref(), Some("[a][a]\n\n[a]: x\n"));
        // The same address uses the definition that is there.
        assert_eq!(
            converted("[b|](x) [c][a]\n\n[a]: x\n").as_deref(),
            Some("[b][a] [c][a]\n\n[a]: x\n")
        );
        // A label that is taken gets a number.
        assert_eq!(
            converted("[A|](y) [c][a]\n\n[a]: x\n").as_deref(),
            Some("[A][A 2] [c][a]\n\n[a]: x\n[A 2]: y\n")
        );
        assert_eq!(
            converted("[`f|`](y)").as_deref(),
            Some("[`f`][link]\n\n[link]: y\n")
        );
        assert_eq!(converted("```\n[a|](x)\n```\n"), None);
        assert_eq!(converted("![a|](x.png)"), None);
        assert_eq!(converted("[a|][b]\n\n[b]: x\n"), None);
    }
}
