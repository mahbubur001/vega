//! PhpStorm's table commands: insert, move and remove rows and columns, set a
//! column's alignment, and reformat. Each one rewrites the table under the
//! cursor with its columns lined up.

use std::ops::Range;

use unicode_width::UnicodeWidthStr as _;

use crate::text_edits::{Replacement, cell_content, cell_spans, is_delimiter_row, table_lines};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TableEdit {
    InsertRowAbove,
    InsertRowBelow,
    MoveRowUp,
    MoveRowDown,
    RemoveRow,
    InsertColumnLeft,
    InsertColumnRight,
    MoveColumnLeft,
    MoveColumnRight,
    RemoveColumn,
    Align(Alignment),
    Reformat,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Alignment {
    #[default]
    None,
    Left,
    Center,
    Right,
}

impl Alignment {
    fn of_delimiter(cell: &str) -> Self {
        match (cell.starts_with(':'), cell.ends_with(':')) {
            (true, true) => Self::Center,
            (true, false) => Self::Left,
            (false, true) => Self::Right,
            (false, false) => Self::None,
        }
    }

    fn delimiter(self, width: usize) -> String {
        match self {
            Self::None => "-".repeat(width),
            Self::Left => format!(":{}", "-".repeat(width - 1)),
            Self::Center => format!(":{}:", "-".repeat(width - 2)),
            Self::Right => format!("{}:", "-".repeat(width - 1)),
        }
    }
}

struct Table {
    range: Range<usize>,
    indent: String,
    /// The header, then the body. Every row has a cell for every column.
    rows: Vec<Vec<String>>,
    alignments: Vec<Alignment>,
    row: usize,
    column: usize,
    /// The cursor's place in its cell's text.
    offset: usize,
    min_widths: Vec<usize>,
}

impl Table {
    fn parse(text: &str, cursor: usize) -> Option<Self> {
        let (lines, current) = table_lines(text, cursor)?;
        if !is_delimiter_row(lines.get(1)?.text(text)) || is_delimiter_row(lines[0].text(text)) {
            return None;
        }
        let cells = |index: usize| {
            let line = lines[index].text(text);
            cell_spans(line)
                .into_iter()
                .map(|span| line[span].trim().to_string())
                .collect::<Vec<_>>()
        };
        let mut alignments: Vec<_> = cells(1)
            .iter()
            .map(|cell| Alignment::of_delimiter(cell))
            .collect();
        let mut rows: Vec<_> = (0..lines.len()).filter(|ix| *ix != 1).map(cells).collect();
        let columns = rows
            .iter()
            .map(Vec::len)
            .chain([alignments.len()])
            .max()
            .filter(|columns| *columns > 0)?;
        alignments.resize(columns, Alignment::None);
        for row in &mut rows {
            row.resize(columns, String::new());
        }

        let line = lines[current].text(text);
        let in_line = cursor - lines[current].start;
        let spans = cell_spans(line);
        let column = spans
            .iter()
            .position(|span| in_line <= span.end)
            .unwrap_or(spans.len().saturating_sub(1));
        let offset = match spans.get(column) {
            Some(span) if current != 1 => {
                let content = cell_content(line, span);
                in_line.clamp(content.start, content.end) - content.start
            }
            _ => 0,
        };
        let first = lines[0].text(text);
        Some(Self {
            range: lines[0].start..lines[lines.len() - 1].end,
            indent: first[..first.len() - first.trim_start().len()].to_string(),
            rows,
            alignments,
            row: current.saturating_sub(1),
            column,
            offset,
            min_widths: Vec::new(),
        })
    }

    /// Whether the edit applies here: the header stays the first row, and the
    /// last column can't be removed.
    fn edit(&mut self, edit: TableEdit) -> bool {
        let (row, column) = (self.row, self.column);
        let columns = self.alignments.len();
        match edit {
            TableEdit::InsertRowAbove if row > 0 => self.insert_row(row),
            TableEdit::InsertRowBelow => self.insert_row(row + 1),
            TableEdit::MoveRowUp if row > 1 => {
                self.rows.swap(row, row - 1);
                self.row -= 1;
            }
            TableEdit::MoveRowDown if row > 0 && row + 1 < self.rows.len() => {
                self.rows.swap(row, row + 1);
                self.row += 1;
            }
            TableEdit::RemoveRow if row > 0 => {
                self.rows.remove(row);
                self.row = row.min(self.rows.len() - 1);
                self.offset = 0;
            }
            TableEdit::InsertColumnLeft => self.insert_column(column),
            TableEdit::InsertColumnRight => self.insert_column(column + 1),
            TableEdit::MoveColumnLeft if column > 0 => self.swap_columns(column - 1),
            TableEdit::MoveColumnRight if column + 1 < columns => self.swap_columns(column + 1),
            TableEdit::RemoveColumn if columns > 1 => {
                for row in &mut self.rows {
                    row.remove(column);
                }
                self.alignments.remove(column);
                self.column = column.min(columns - 2);
                self.offset = 0;
            }
            TableEdit::Align(alignment) => self.alignments[column] = alignment,
            TableEdit::Reformat => {}
            _ => return false,
        }
        true
    }

    fn insert_row(&mut self, at: usize) {
        self.rows
            .insert(at, vec![String::new(); self.alignments.len()]);
        self.row = at;
        self.offset = 0;
    }

    fn insert_column(&mut self, at: usize) {
        for row in &mut self.rows {
            row.insert(at, String::new());
        }
        self.alignments.insert(at, Alignment::None);
        self.column = at;
        self.offset = 0;
    }

    fn swap_columns(&mut self, other: usize) {
        for row in &mut self.rows {
            row.swap(self.column, other);
        }
        self.alignments.swap(self.column, other);
        self.column = other;
    }

    fn render(self) -> Replacement {
        let widths: Vec<usize> = (0..self.alignments.len())
            .map(|column| {
                self.rows
                    .iter()
                    .map(|row| row[column].width())
                    .chain(self.min_widths.get(column).copied())
                    .max()
                    .unwrap_or(0)
                    .max(1)
            })
            .collect();
        let mut text = String::new();
        let mut cursor = 0;
        for (row_index, row) in self.rows.iter().enumerate() {
            if row_index > 0 {
                text.push('\n');
            }
            text.push_str(&self.indent);
            text.push('|');
            for (column, cell) in row.iter().enumerate() {
                let padding = widths[column] - cell.width();
                let before = match self.alignments[column] {
                    Alignment::Right => padding,
                    Alignment::Center => padding / 2,
                    Alignment::None | Alignment::Left => 0,
                };
                text.push_str(&" ".repeat(before + 1));
                if (row_index, column) == (self.row, self.column) {
                    cursor = text.len() + self.offset.min(cell.len());
                }
                text.push_str(cell);
                text.push_str(&" ".repeat(padding - before + 1));
                text.push('|');
            }
            if row_index == 0 {
                text.push('\n');
                text.push_str(&self.indent);
                text.push('|');
                for (alignment, width) in self.alignments.iter().zip(&widths) {
                    text.push_str(&alignment.delimiter(width + 2));
                    text.push('|');
                }
            }
        }
        Replacement {
            range: self.range,
            text,
            selection: cursor..cursor,
        }
    }
}

/// `None` when the cursor isn't in a table, or the edit doesn't apply there.
pub(crate) fn edit_table(text: &str, cursor: usize, edit: TableEdit) -> Option<Replacement> {
    let mut table = Table::parse(text, cursor)?;
    table.edit(edit).then(|| table.render())
}

/// Where the `|`s of a row are on the screen, when it has one at both ends.
fn borders(line: &str) -> Option<Vec<usize>> {
    let row = line.trim_end();
    let first = row.find('|')?;
    let mut borders = vec![row[..first].width()];
    borders.extend(cell_spans(row).iter().map(|span| row[..span.end].width()));
    (row.ends_with('|') && borders.last() == Some(&(row.width() - 1))).then_some(borders)
}

/// After typing at `cursor`: the edits that line the columns up again, and
/// where the cursor goes. `None` when the other rows aren't lined up either,
/// so a table written without padding is left as it is.
pub(crate) fn keep_aligned(
    text: &str,
    cursor: usize,
) -> Option<(Vec<(Range<usize>, String)>, usize)> {
    let (lines, current) = table_lines(text, cursor)?;
    if lines.len() < 3 || current == 1 {
        return None;
    }
    let mut others = lines
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != current)
        .map(|(_, line)| borders(line.text(text)));
    let grid = others.next()??;
    let line = lines[current].text(text);
    if !others.all(|borders| borders.as_ref() == Some(&grid)) || borders(line)?.len() != grid.len()
    {
        return None;
    }

    let mut table = Table::parse(text, cursor)?;
    let in_line = cursor - lines[current].start;
    let spans = cell_spans(line);
    let span = spans
        .get(table.column)
        .filter(|span| span.start <= in_line)?;
    let content = cell_content(line, span);
    if content.is_empty() {
        return None;
    }
    if in_line > content.end {
        // A space at the end of the cell is the start of the next word.
        table.rows[table.row][table.column] = line[content.start..in_line].to_string();
        table.offset = in_line - content.start;
    }
    // Columns don't get narrower while text is replaced.
    table.min_widths = grid
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).saturating_sub(3))
        .collect();
    let rendered = table.render();
    let new_cursor = rendered.range.start + rendered.selection.start;
    let edits: Vec<_> = lines
        .iter()
        .zip(rendered.text.split('\n'))
        .filter_map(|(line, new)| difference(line.text(text), new, line.start))
        .collect();
    (!edits.is_empty()).then_some((edits, new_cursor))
}

/// The smallest edit that turns `old`, which starts at `start`, into `new`.
pub(crate) fn difference(old: &str, new: &str, start: usize) -> Option<(Range<usize>, String)> {
    if old == new {
        return None;
    }
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(old, new)| old == new)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let suffix: usize = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(old, new)| old == new)
        .map(|(c, _)| c.len_utf8())
        .sum();
    Some((
        start + prefix..start + old.len() - suffix,
        new[prefix..new.len() - suffix].to_string(),
    ))
}

/// The alignment of the column under the cursor.
pub(crate) fn alignment_at(text: &str, cursor: usize) -> Option<Alignment> {
    let table = Table::parse(text, cursor)?;
    table.alignments.get(table.column).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text and cursor after typing left the cursor at `^`.
    fn typed(marked: &str) -> Option<String> {
        let cursor = marked.find('^').unwrap();
        let mut text = marked.replace('^', "");
        let (edits, cursor) = keep_aligned(&text, cursor)?;
        for (range, new_text) in edits.into_iter().rev() {
            text.replace_range(range, &new_text);
        }
        text.insert(cursor, '^');
        Some(text)
    }

    #[test]
    fn stays_aligned_while_typing() {
        assert_eq!(typed("| ab | c |\n|----|--:|\n| x^  | 1 |"), None);
        assert_eq!(
            typed("| ab | c |\n|----|--:|\n| x ^  | 1 |").as_deref(),
            Some("| ab | c |\n|----|--:|\n| x ^ | 1 |")
        );
        assert_eq!(
            typed("| ab | c |\n|----|--:|\n| xyz^ | 1 |").as_deref(),
            Some("| ab  | c |\n|-----|--:|\n| xyz^ | 1 |")
        );
        assert_eq!(
            typed("| ab | c |\n|----|--:|\n| x  | 12^ |").as_deref(),
            Some("| ab |  c |\n|----|---:|\n| x  | 12^ |")
        );
        // Deleted: the column keeps its width.
        assert_eq!(
            typed("| a^ | c |\n|----|---|\n| xy | 1 |").as_deref(),
            Some("| a^  | c |\n|----|---|\n| xy | 1 |")
        );
        assert_eq!(
            typed("| ক খ | c |\n|-----|---|\n| কখগঘ^ | 1 |").as_deref(),
            Some("| ক খ  | c |\n|------|---|\n| কখগঘ^ | 1 |")
        );
        for untouched in [
            "| ab | c |\n|---|---|\n| xyz^ | 1 |",
            "| ab | c |\n|----|---|\n| xyz^",
            "| ab | c |\n|----|---|\n| x |^ y | 1 |",
            "| ab | c |\n|----|---|\n|  ^  | 1 |",
            "| abc^ | c |\n|----|---|",
        ] {
            assert_eq!(typed(untouched), None, "{untouched}");
        }
    }

    const TABLE: &str = "| Name | Qty |\n|---|--:|\n| Apple | 3 |\n| Kiwi | 12 |";

    /// Runs `edit` with the cursor just before `at`, and marks the new cursor.
    fn run(text: &str, at: &str, edit: TableEdit) -> Option<String> {
        let replacement = edit_table(text, text.find(at).unwrap(), edit)?;
        let mut result = text.to_string();
        result.replace_range(replacement.range.clone(), &replacement.text);
        result.insert(replacement.range.start + replacement.selection.start, '^');
        Some(result)
    }

    #[test]
    fn reformats_and_keeps_the_text_around() {
        let text = format!("before\n\n{TABLE}\n\nafter");
        assert_eq!(
            run(&text, "iwi", TableEdit::Reformat).unwrap(),
            "before\n\n| Name  | Qty |\n|-------|----:|\n| Apple |   3 |\n| K^iwi  |  12 |\n\nafter"
        );
        // Wide characters take two places; short rows are filled up.
        assert_eq!(
            run("| 名前 |\n|:-:|\n| a | b", "名", TableEdit::Reformat).unwrap(),
            "| ^名前 |   |\n|:----:|---|\n|  a   | b |"
        );
    }

    #[test]
    fn edits_rows() {
        assert_eq!(
            run(TABLE, "Kiwi", TableEdit::MoveRowUp).unwrap(),
            "| Name  | Qty |\n|-------|----:|\n| ^Kiwi  |  12 |\n| Apple |   3 |"
        );
        assert_eq!(
            run(TABLE, "Name", TableEdit::InsertRowBelow).unwrap(),
            "| Name  | Qty |\n|-------|----:|\n| ^      |     |\n| Apple |   3 |\n| Kiwi  |  12 |"
        );
        assert_eq!(
            run(TABLE, "Kiwi", TableEdit::RemoveRow).unwrap(),
            "| Name  | Qty |\n|-------|----:|\n| ^Apple |   3 |"
        );
        for edit in [
            TableEdit::InsertRowAbove,
            TableEdit::RemoveRow,
            TableEdit::MoveRowUp,
            TableEdit::MoveRowDown,
        ] {
            assert!(run(TABLE, "Name", edit).is_none(), "{edit:?} on the header");
        }
        assert!(run(TABLE, "Apple", TableEdit::MoveRowUp).is_none());
        assert!(run(TABLE, "Kiwi", TableEdit::MoveRowDown).is_none());
    }

    #[test]
    fn edits_columns() {
        assert_eq!(
            run(TABLE, "Apple", TableEdit::MoveColumnRight).unwrap(),
            "| Qty | Name  |\n|----:|-------|\n|   3 | ^Apple |\n|  12 | Kiwi  |"
        );
        assert_eq!(
            run(TABLE, "3", TableEdit::RemoveColumn).unwrap(),
            "| Name  |\n|-------|\n| ^Apple |\n| Kiwi  |"
        );
        assert_eq!(
            run(TABLE, "Apple", TableEdit::InsertColumnLeft).unwrap(),
            "|   | Name  | Qty |\n|---|-------|----:|\n| ^  | Apple |   3 |\n|   | Kiwi  |  12 |"
        );
        assert!(run("| a |\n|---|", "a", TableEdit::RemoveColumn).is_none());
        assert!(run(TABLE, "Apple", TableEdit::MoveColumnLeft).is_none());
    }

    #[test]
    fn aligns_the_column_under_the_cursor() {
        let centered = run(TABLE, "Apple", TableEdit::Align(Alignment::Center)).unwrap();
        assert_eq!(
            centered,
            "| Name  | Qty |\n|:-----:|----:|\n| ^Apple |   3 |\n| Kiwi  |  12 |"
        );
        assert_eq!(alignment_at(TABLE, 10), Some(Alignment::Right));
        assert_eq!(alignment_at(TABLE, 2), Some(Alignment::None));
        assert_eq!(alignment_at("no table", 2), None);
    }

    #[test]
    fn escaped_pipes_stay_in_their_cell() {
        assert_eq!(
            run("| a\\|b | c |\n|---|---|", "c", TableEdit::Reformat).unwrap(),
            "| a\\|b | ^c |\n|------|---|"
        );
    }
}
