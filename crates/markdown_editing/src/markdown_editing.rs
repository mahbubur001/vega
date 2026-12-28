//! VEGA: editing commands for Markdown source: format toggles, links, pasting
//! a URL over a selection, and moving through table cells.

mod export;
mod folding;
mod formatting_strip;
mod import;
mod insert_image;
mod inspections;
mod line_edits;
mod link_targets;
mod moved_files;
mod reference_links;
mod rename_header;
mod structure_edits;
mod table_edits;
mod text_edits;
mod text_inspections;

use std::ops::Range;

use editor::{Editor, EditorEvent, MultiBufferOffset, SelectionEffects, display_map::HighlightKey};
use gpui::{Action, App, Context, Focusable as _, WeakEntity, Window, actions};
use language::Point;
use line_edits::ListKind;
use settings::{RegisterSetting, Settings};
use table_edits::{Alignment, TableEdit};
use text_edits::{CellDirection, InlineStyle, Replacement};

pub use formatting_strip::MarkdownFormattingToolbar;

#[derive(Clone, Debug, RegisterSetting)]
pub(crate) struct MarkdownEditingSettings {
    pub formatting_toolbar: bool,
    pub show_problems: bool,
    pub update_links: bool,
    pub align_tables: bool,
    /// Replaces the style of exported pages.
    pub export_css: Option<String>,
}

impl Settings for MarkdownEditingSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let content = content.markdown_preview.clone().unwrap_or_default();
        Self {
            formatting_toolbar: content.formatting_toolbar.unwrap_or(true),
            show_problems: content.show_problems.unwrap_or(true),
            update_links: content.update_links_on_move.unwrap_or(true),
            align_tables: content.align_tables_while_typing.unwrap_or(true),
            export_css: content.export_css.filter(|path| !path.trim().is_empty()),
        }
    }
}

actions!(
    markdown_editing,
    [
        /// Makes the selection bold, or removes the bold.
        ToggleBold,
        /// Makes the selection italic, or removes the italic.
        ToggleItalic,
        /// Strikes through the selection, or removes the strikethrough.
        ToggleStrikethrough,
        /// Marks the selection as inline code, or removes the marks.
        ToggleCode,
        /// Turns the selection into a link.
        InsertLink,
        /// Turns the link under the cursor back into plain text.
        RemoveLink,
        /// Moves the address of the link under the cursor to the end of the file.
        ConvertToReferenceLink,
        /// Makes the selected lines a bulleted list, or removes the bullets.
        ToggleUnorderedList,
        /// Makes the selected lines a numbered list, or removes the numbers.
        ToggleOrderedList,
        /// Makes the selected lines a checklist, or removes the boxes.
        ToggleCheckmarkList,
        /// Pastes; a URL pasted over selected text becomes a link on that text.
        Paste,
        /// Moves to the next cell of the table under the cursor, or nests the list item.
        NextTableCell,
        /// Moves to the previous cell of the table under the cursor, or moves the list item one level out.
        PreviousTableCell,
        /// Adds an empty row below the table row under the cursor.
        InsertTableRow,
        /// Adds an empty table row above the one under the cursor.
        InsertTableRowAbove,
        /// Adds an empty table row below the one under the cursor.
        InsertTableRowBelow,
        /// Moves the table row under the cursor up.
        MoveTableRowUp,
        /// Moves the table row under the cursor down.
        MoveTableRowDown,
        /// Removes the table row under the cursor.
        RemoveTableRow,
        /// Adds an empty table column to the left of the cursor.
        InsertTableColumnLeft,
        /// Adds an empty table column to the right of the cursor.
        InsertTableColumnRight,
        /// Moves the table column under the cursor left.
        MoveTableColumnLeft,
        /// Moves the table column under the cursor right.
        MoveTableColumnRight,
        /// Removes the table column under the cursor.
        RemoveTableColumn,
        /// Aligns the table column under the cursor to the left.
        AlignTableColumnLeft,
        /// Centers the table column under the cursor.
        AlignTableColumnCenter,
        /// Aligns the table column under the cursor to the right.
        AlignTableColumnRight,
        /// Lines up the columns of the table under the cursor.
        ReformatTable,
        /// Makes the line under the cursor a heading one level deeper (`#` → `##`).
        IncreaseHeaderLevel,
        /// Makes the heading under the cursor one level higher (`##` → `#`, `#` → text).
        DecreaseHeaderLevel,
        /// Inserts a `<!-- TOC -->` table of contents, or updates the existing one.
        GenerateTableOfContents,
        /// Backspace; right after a list marker it removes the marker.
        Backspace,
        /// PhpStorm's Insert… popup: Link, Table, Image, Table Of Contents.
        InsertMenu,
        /// Inserts an image: asks for its file, size, alternate text and title.
        InsertImage,
        /// Exports the file to an HTML page.
        ExportToHtml,
        /// Exports the file to a PDF. Needs Chrome, Chromium, Edge or Brave.
        ExportToPdf,
        /// Exports the file to a Word document. Needs Pandoc.
        ExportToWord,
        /// Makes a Markdown file from a Word document. Needs Pandoc.
        ImportFromWord,
    ]
);

/// Inserts an empty table with this many columns and rows.
#[derive(Clone, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema, Action)]
#[action(namespace = markdown_editing)]
#[serde(deny_unknown_fields)]
pub struct InsertTable {
    #[serde(default = "default_table_size")]
    pub columns: usize,
    #[serde(default = "default_table_size")]
    pub rows: usize,
}

fn default_table_size() -> usize {
    3
}

pub fn init(cx: &mut App) {
    moved_files::init(cx);
    cx.observe_new(|workspace: &mut workspace::Workspace, _, _| {
        workspace.register_action(|workspace, _: &ImportFromWord, window, cx| {
            import::import_word(workspace, window, cx)
        });
    })
    .detach();
    cx.observe_new(|editor: &mut Editor, window, cx| {
        if !editor.mode().is_full() {
            return;
        }
        if let Some(window) = window {
            cx.subscribe_in(
                &cx.entity(),
                window,
                |editor, _, event: &EditorEvent, window, cx| {
                    if matches!(event, EditorEvent::InputHandled { .. }) {
                        keep_table_aligned(editor, window, cx);
                    }
                },
            )
            .detach();
        }
        let handle = cx.entity().downgrade();
        register::<ToggleBold>(editor, &handle, |editor, window, cx| {
            toggle_inline_style(editor, InlineStyle::Bold, window, cx)
        });
        register::<ToggleItalic>(editor, &handle, |editor, window, cx| {
            toggle_inline_style(editor, InlineStyle::Italic, window, cx)
        });
        register::<ToggleStrikethrough>(editor, &handle, |editor, window, cx| {
            toggle_inline_style(editor, InlineStyle::Strikethrough, window, cx)
        });
        register::<ToggleCode>(editor, &handle, |editor, window, cx| {
            toggle_inline_style(editor, InlineStyle::Code, window, cx)
        });
        register::<InsertLink>(editor, &handle, insert_link);
        register::<RemoveLink>(editor, &handle, remove_link);
        register::<ConvertToReferenceLink>(editor, &handle, convert_to_reference_link);
        register::<ToggleUnorderedList>(editor, &handle, |editor, window, cx| {
            change_list(editor, ListKind::Unordered, window, cx)
        });
        register::<ToggleOrderedList>(editor, &handle, |editor, window, cx| {
            change_list(editor, ListKind::Ordered, window, cx)
        });
        register::<ToggleCheckmarkList>(editor, &handle, |editor, window, cx| {
            change_list(editor, ListKind::Checkmark, window, cx)
        });
        register::<Paste>(editor, &handle, paste);
        register::<NextTableCell>(editor, &handle, |editor, window, cx| {
            move_table_cell(editor, CellDirection::Next, window, cx)
                || nest_list_item(editor, true, window, cx)
        });
        register::<PreviousTableCell>(editor, &handle, |editor, window, cx| {
            move_table_cell(editor, CellDirection::Previous, window, cx)
                || nest_list_item(editor, false, window, cx)
        });
        register::<InsertTableRow>(editor, &handle, insert_table_row);
        register::<InsertTableRowAbove>(editor, &handle, |editor, window, cx| {
            edit_table(editor, TableEdit::InsertRowAbove, window, cx)
        });
        register::<InsertTableRowBelow>(editor, &handle, |editor, window, cx| {
            edit_table(editor, TableEdit::InsertRowBelow, window, cx)
        });
        register::<MoveTableRowUp>(editor, &handle, |editor, window, cx| {
            edit_table(editor, TableEdit::MoveRowUp, window, cx)
        });
        register::<MoveTableRowDown>(editor, &handle, |editor, window, cx| {
            edit_table(editor, TableEdit::MoveRowDown, window, cx)
        });
        register::<RemoveTableRow>(editor, &handle, |editor, window, cx| {
            edit_table(editor, TableEdit::RemoveRow, window, cx)
        });
        register::<InsertTableColumnLeft>(editor, &handle, |editor, window, cx| {
            edit_table(editor, TableEdit::InsertColumnLeft, window, cx)
        });
        register::<InsertTableColumnRight>(editor, &handle, |editor, window, cx| {
            edit_table(editor, TableEdit::InsertColumnRight, window, cx)
        });
        register::<MoveTableColumnLeft>(editor, &handle, |editor, window, cx| {
            edit_table(editor, TableEdit::MoveColumnLeft, window, cx)
        });
        register::<MoveTableColumnRight>(editor, &handle, |editor, window, cx| {
            edit_table(editor, TableEdit::MoveColumnRight, window, cx)
        });
        register::<RemoveTableColumn>(editor, &handle, |editor, window, cx| {
            edit_table(editor, TableEdit::RemoveColumn, window, cx)
        });
        register::<AlignTableColumnLeft>(editor, &handle, |editor, window, cx| {
            edit_table(editor, TableEdit::Align(Alignment::Left), window, cx)
        });
        register::<AlignTableColumnCenter>(editor, &handle, |editor, window, cx| {
            edit_table(editor, TableEdit::Align(Alignment::Center), window, cx)
        });
        register::<AlignTableColumnRight>(editor, &handle, |editor, window, cx| {
            edit_table(editor, TableEdit::Align(Alignment::Right), window, cx)
        });
        register::<ReformatTable>(editor, &handle, |editor, window, cx| {
            edit_table(editor, TableEdit::Reformat, window, cx)
        });
        register::<IncreaseHeaderLevel>(editor, &handle, |editor, window, cx| {
            change_heading_level(editor, 1, window, cx)
        });
        register::<DecreaseHeaderLevel>(editor, &handle, |editor, window, cx| {
            change_heading_level(editor, -1, window, cx)
        });
        register::<GenerateTableOfContents>(editor, &handle, generate_table_of_contents);
        register::<Backspace>(editor, &handle, smart_backspace);
        register::<InsertMenu>(editor, &handle, show_insert_menu);
        register::<ExportToHtml>(editor, &handle, |editor, window, cx| {
            export::export(editor, export::Format::Html, window, cx)
        });
        register::<ExportToPdf>(editor, &handle, |editor, window, cx| {
            export::export(editor, export::Format::Pdf, window, cx)
        });
        register::<ExportToWord>(editor, &handle, |editor, window, cx| {
            export::export(editor, export::Format::Word, window, cx)
        });
        register::<InsertImage>(editor, &handle, insert_image::insert_image);
        {
            let handle = handle.clone();
            editor
                .register_action(move |action: &InsertTable, window, cx| {
                    let (columns, rows) = (action.columns, action.rows);
                    let handled = handle
                        .update(cx, |editor, cx| {
                            insert_table(editor, columns, rows, window, cx)
                        })
                        .unwrap_or(false);
                    if !handled {
                        cx.propagate();
                    }
                })
                .detach();
        }
        watch_folds(editor, cx);
        if editor.buffer().read(cx).is_singleton() {
            link_targets::install(editor);
            inspections::watch(editor, cx);
            insert_image::accept_drops(editor, cx);
            editor.add_code_action_provider(std::rc::Rc::new(inspections::QuickFixes));
        }
    })
    .detach();
}

/// Keeps PhpStorm-style fold ranges (heading sections, code fences, front
/// matter, table of contents) on a Markdown editor, refreshed after edits.
fn watch_folds(editor: &mut Editor, cx: &mut Context<Editor>) {
    let Some(buffer) = editor.buffer().read(cx).as_singleton() else {
        return;
    };
    let pending: std::rc::Rc<std::cell::RefCell<Option<gpui::Task<()>>>> = Default::default();
    let refresh =
        move |buffer: &gpui::Entity<language::Buffer>, delay: bool, cx: &mut Context<Editor>| {
            let is_markdown = buffer
                .read(cx)
                .language()
                .is_some_and(|language| language.name() == "Markdown");
            if !is_markdown {
                return;
            }
            let buffer = buffer.clone();
            *pending.borrow_mut() = Some(cx.spawn(async move |editor, cx| {
                if delay {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(300))
                        .await;
                }
                editor
                    .update(cx, |editor, cx| {
                        let snapshot = buffer.read(cx).snapshot();
                        let ranges = folding::fold_ranges(&snapshot.text())
                            .into_iter()
                            .map(|fold| {
                                snapshot.anchor_after(fold.range.start)
                                    ..snapshot.anchor_before(fold.range.end)
                            })
                            .collect();
                        editor.set_computed_folding_ranges(snapshot.remote_id(), ranges, cx);
                    })
                    .ok();
            }));
        };
    refresh(&buffer, false, cx);
    cx.subscribe(&buffer, move |_, buffer, event, cx| {
        if matches!(
            event,
            language::BufferEvent::Edited { .. }
                | language::BufferEvent::LanguageChanged(..)
                | language::BufferEvent::Reloaded
        ) {
            refresh(&buffer, true, cx);
        }
    })
    .detach();
}

/// Registers `run` for `A`. When `run` returns false the action is left for
/// the next handler or key binding, so that keys such as tab keep their usual
/// meaning outside the cases these commands cover.
fn register<A: Action>(
    editor: &mut Editor,
    handle: &WeakEntity<Editor>,
    run: fn(&mut Editor, &mut Window, &mut Context<Editor>) -> bool,
) {
    let handle = handle.clone();
    editor
        .register_action(move |_: &A, window, cx| {
            let handled = handle
                .update(cx, |editor, cx| run(editor, window, cx))
                .unwrap_or(false);
            if !handled {
                cx.propagate();
            }
        })
        .detach();
}

struct MarkdownText {
    text: String,
    selections: Vec<Range<usize>>,
}

fn markdown_text(editor: &mut Editor, cx: &mut Context<Editor>) -> Option<MarkdownText> {
    if editor.read_only(cx) {
        return None;
    }
    let buffer = editor.buffer().read(cx).as_singleton()?;
    let buffer = buffer.read(cx);
    if buffer.language()?.name() != "Markdown" {
        return None;
    }
    let text = buffer.text();
    let snapshot = editor.display_snapshot(cx);
    let selections = editor
        .selections
        .all::<MultiBufferOffset>(&snapshot)
        .into_iter()
        .map(|selection| selection.start.0..selection.end.0)
        .collect();
    Some(MarkdownText { text, selections })
}

fn apply(
    editor: &mut Editor,
    replacements: Vec<Replacement>,
    window: &mut Window,
    cx: &mut Context<Editor>,
) {
    let applied = text_edits::combine(replacements);
    let multi_buffer_range =
        |range: Range<usize>| MultiBufferOffset(range.start)..MultiBufferOffset(range.end);
    editor.transact(window, cx, |editor, window, cx| {
        editor.edit(
            applied
                .edits
                .into_iter()
                .map(|(range, text)| (multi_buffer_range(range), text)),
            cx,
        );
        editor.change_selections(SelectionEffects::default(), window, cx, |selections| {
            selections.select_ranges(applied.selections.into_iter().map(multi_buffer_range));
        });
    });
}

fn toggle_inline_style(
    editor: &mut Editor,
    style: InlineStyle,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    let replacements = markdown
        .selections
        .iter()
        .map(|selection| text_edits::toggle_inline_style(&markdown.text, selection.clone(), style))
        .collect();
    apply(editor, replacements, window, cx);
    true
}

fn insert_link(editor: &mut Editor, window: &mut Window, cx: &mut Context<Editor>) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    let replacements = markdown
        .selections
        .iter()
        .map(|selection| text_edits::insert_link(&markdown.text, selection.clone()))
        .collect();
    apply(editor, replacements, window, cx);
    true
}

fn remove_link(editor: &mut Editor, window: &mut Window, cx: &mut Context<Editor>) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    let replacements: Vec<_> = markdown
        .selections
        .iter()
        .filter_map(|selection| line_edits::remove_link(&markdown.text, selection.clone()))
        .collect();
    if !replacements.is_empty() {
        apply(editor, replacements, window, cx);
    }
    true
}

fn convert_to_reference_link(
    editor: &mut Editor,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    let fix = markdown
        .selections
        .last()
        .and_then(|selection| reference_links::reference_link(&markdown.text, selection));
    if let Some((_, fix)) = fix {
        editor.transact(window, cx, |editor, _, cx| {
            let edits = fix.edits.into_iter().map(|(range, text)| {
                (
                    MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                    text,
                )
            });
            editor.edit(edits, cx);
        });
    }
    true
}

fn change_list(
    editor: &mut Editor,
    kind: ListKind,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    let replacements = markdown
        .selections
        .iter()
        .map(|selection| line_edits::change_list(&markdown.text, selection.clone(), kind))
        .collect();
    apply(editor, replacements, window, cx);
    true
}

/// PhpStorm's "Set Header Style"; level 0 is normal text.
fn set_header_level(
    editor: &mut Editor,
    level: usize,
    window: &mut Window,
    cx: &mut Context<Editor>,
) {
    let Some(markdown) = markdown_text(editor, cx) else {
        return;
    };
    let replacements = markdown
        .selections
        .iter()
        .map(|selection| {
            line_edits::set_selection_heading_level(&markdown.text, selection.clone(), level)
        })
        .collect();
    apply(editor, replacements, window, cx);
}

fn paste(editor: &mut Editor, window: &mut Window, cx: &mut Context<Editor>) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    let Some(item) = cx.read_from_clipboard() else {
        return true;
    };
    let links = item
        .text()
        .map(|text| text.trim().to_string())
        .filter(|url| text_edits::is_url(url))
        .and_then(|url| {
            markdown
                .selections
                .iter()
                .map(|selection| {
                    text_edits::link_from_pasted_url(&markdown.text, selection.clone(), &url)
                })
                .collect::<Option<Vec<_>>>()
        });
    match links {
        Some(links) => apply(editor, links, window, cx),
        None => editor.paste_item(&item, window, cx),
    }
    true
}

/// The cursor, when these table commands apply: one cursor, and no completion
/// menu that tab or enter should answer instead.
fn table_cursor(editor: &Editor, markdown: &MarkdownText) -> Option<usize> {
    if editor.context_menu_visible() {
        return None;
    }
    match markdown.selections.as_slice() {
        [selection] => Some(selection.start),
        _ => None,
    }
}

fn move_table_cell(
    editor: &mut Editor,
    direction: CellDirection,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    let Some(target) = table_cursor(editor, &markdown)
        .and_then(|cursor| text_edits::table_cell_target(&markdown.text, cursor, direction))
    else {
        return false;
    };
    editor.change_selections(SelectionEffects::default(), window, cx, |selections| {
        selections.select_ranges([MultiBufferOffset(target.start)..MultiBufferOffset(target.end)]);
    });
    true
}

fn nest_list_item(
    editor: &mut Editor,
    inwards: bool,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    let [selection] = markdown.selections.as_slice() else {
        return false;
    };
    if !selection.is_empty() || editor.context_menu_visible() || editor.has_active_edit_prediction()
    {
        return false;
    }
    let Some(replacement) = line_edits::nest_item(&markdown.text, selection.start, inwards) else {
        return false;
    };
    apply(editor, vec![replacement], window, cx);
    true
}

/// Lines the table under the cursor up again after typing in it.
fn keep_table_aligned(editor: &mut Editor, window: &mut Window, cx: &mut Context<Editor>) {
    if !MarkdownEditingSettings::get_global(cx).align_tables
        // An input method is still composing the word.
        || editor
            .text_highlights(HighlightKey::InputComposition, cx)
            .is_some()
        || !is_in_table_row(editor, cx)
    {
        return;
    }
    let Some(markdown) = markdown_text(editor, cx) else {
        return;
    };
    let [selection] = markdown.selections.as_slice() else {
        return;
    };
    if !selection.is_empty() {
        return;
    }
    let Some((edits, cursor)) = table_edits::keep_aligned(&markdown.text, selection.start) else {
        return;
    };
    let typing = editor.buffer().read(cx).last_transaction_id(cx);
    editor.transact(window, cx, |editor, window, cx| {
        editor.edit(
            edits.into_iter().map(|(range, text)| {
                (
                    MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                    text,
                )
            }),
            cx,
        );
        let snapshot = editor.display_snapshot(cx);
        let moved = editor.selections.newest::<MultiBufferOffset>(&snapshot);
        if moved.start.0 != cursor || moved.end.0 != cursor {
            editor.change_selections(SelectionEffects::no_scroll(), window, cx, |selections| {
                selections.select_ranges([MultiBufferOffset(cursor)..MultiBufferOffset(cursor)]);
            });
        }
    });
    // One undo takes back the key and what it moved.
    if let Some(typing) = typing {
        editor.buffer().update(cx, |buffer, cx| {
            buffer.group_until_transaction(typing, cx);
        });
    }
}

/// Looks only at the cursor's line: this runs on every key.
fn is_in_table_row(editor: &mut Editor, cx: &mut Context<Editor>) -> bool {
    let snapshot = editor.display_snapshot(cx);
    let cursor = editor.selections.newest::<Point>(&snapshot).head();
    snapshot
        .buffer_snapshot()
        .chars_at(Point::new(cursor.row, 0))
        .find(|c| !matches!(c, ' ' | '\t'))
        == Some('|')
}

fn insert_table_row(editor: &mut Editor, window: &mut Window, cx: &mut Context<Editor>) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    let Some(row) = table_cursor(editor, &markdown)
        .and_then(|cursor| text_edits::table_row_insertion(&markdown.text, cursor))
    else {
        return false;
    };
    apply(editor, vec![row], window, cx);
    true
}

fn edit_table(
    editor: &mut Editor,
    edit: TableEdit,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    if let [selection] = markdown.selections.as_slice()
        && let Some(replacement) = table_edits::edit_table(&markdown.text, selection.start, edit)
    {
        apply(editor, vec![replacement], window, cx);
    }
    true
}

/// The alignment of the table column under the cursor.
fn table_column_alignment(editor: &mut Editor, cx: &mut Context<Editor>) -> Option<Alignment> {
    let markdown = markdown_text(editor, cx)?;
    table_edits::alignment_at(&markdown.text, markdown.selections.first()?.start)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        AppContext as _, ClipboardItem, Entity, EntityInputHandler as _, TestAppContext,
        WindowHandle,
    };
    use language::{Buffer, Language, LanguageConfig};
    use std::sync::Arc;

    struct TestEditor {
        editor: Entity<Editor>,
        window: WindowHandle<Editor>,
    }

    fn markdown_editor(
        text: &str,
        language_name: &'static str,
        cx: &mut TestAppContext,
    ) -> TestEditor {
        cx.update(|cx| {
            let store = settings::SettingsStore::test(cx);
            cx.set_global(store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
            crate::init(cx);
        });
        let language = Arc::new(Language::new(
            LanguageConfig {
                name: language_name.into(),
                ..Default::default()
            },
            None,
        ));
        let buffer = cx.new(|cx| Buffer::local(text, cx).with_language(language, cx));
        let window = cx.add_window(|window, cx| Editor::for_buffer(buffer, None, window, cx));
        let editor = window.root(cx).unwrap();
        TestEditor { editor, window }
    }

    impl TestEditor {
        fn select(&self, range: Range<usize>, cx: &mut TestAppContext) {
            self.window
                .update(cx, |editor, window, cx| {
                    editor.change_selections(
                        SelectionEffects::default(),
                        window,
                        cx,
                        |selections| {
                            selections.select_ranges([
                                MultiBufferOffset(range.start)..MultiBufferOffset(range.end)
                            ]);
                        },
                    );
                })
                .unwrap();
        }

        fn run(
            &self,
            command: fn(&mut Editor, &mut Window, &mut Context<Editor>) -> bool,
            cx: &mut TestAppContext,
        ) -> bool {
            self.window
                .update(cx, |editor, window, cx| command(editor, window, cx))
                .unwrap()
        }

        fn text(&self, cx: &mut TestAppContext) -> String {
            self.editor.read_with(cx, |editor, cx| editor.text(cx))
        }

        fn selection(&self, cx: &mut TestAppContext) -> Range<usize> {
            self.window
                .update(cx, |editor, _, cx| {
                    let snapshot = editor.display_snapshot(cx);
                    let selection = editor.selections.newest::<MultiBufferOffset>(&snapshot);
                    selection.start.0..selection.end.0
                })
                .unwrap()
        }
    }

    #[gpui::test]
    fn toggles_bold_and_undoes_in_one_step(cx: &mut TestAppContext) {
        let test = markdown_editor("some words here", "Markdown", cx);
        test.select(5..10, cx);

        assert!(test.run(
            |editor, window, cx| toggle_inline_style(editor, InlineStyle::Bold, window, cx),
            cx
        ));
        assert_eq!(test.text(cx), "some **words** here");
        assert_eq!(test.selection(cx), 7..12);

        test.window
            .update(cx, |editor, window, cx| {
                editor.undo(&editor::actions::Undo, window, cx)
            })
            .unwrap();
        assert_eq!(test.text(cx), "some words here");
    }

    #[gpui::test]
    fn strip_commands_edit_the_line_under_the_cursor(cx: &mut TestAppContext) {
        let test = markdown_editor("- one\n- two\n\nsee [docs](url)", "Markdown", cx);
        test.select(3..3, cx);
        assert!(test.run(
            |editor, window, cx| change_list(editor, ListKind::Ordered, window, cx),
            cx
        ));
        assert_eq!(test.text(cx), "1. one\n2. two\n\nsee [docs](url)");
        assert_eq!(test.selection(cx), 4..4);

        test.select(22..22, cx);
        assert!(test.run(remove_link, cx));
        assert_eq!(test.text(cx), "1. one\n2. two\n\nsee docs");

        test.run(
            |editor, window, cx| {
                set_header_level(editor, 2, window, cx);
                true
            },
            cx,
        );
        assert_eq!(test.text(cx), "1. one\n2. two\n\n## see docs");
    }

    #[gpui::test]
    fn pasting_a_url_over_a_selection_makes_a_link(cx: &mut TestAppContext) {
        let test = markdown_editor("see the docs", "Markdown", cx);
        cx.write_to_clipboard(ClipboardItem::new_string(" https://example.com\n".into()));

        test.select(8..12, cx);
        assert!(test.run(paste, cx));
        assert_eq!(test.text(cx), "see the [docs](https://example.com)");

        // Without a selection it is a plain paste.
        test.select(0..0, cx);
        assert!(test.run(paste, cx));
        assert!(test.text(cx).starts_with(" https://example.com\nsee the"));
    }

    #[gpui::test]
    fn table_commands_move_and_add_rows(cx: &mut TestAppContext) {
        let test = markdown_editor("| a | b |\n|---|---|\n| c | d |", "Markdown", cx);
        test.select(2..2, cx);

        assert!(test.run(
            |editor, window, cx| move_table_cell(editor, CellDirection::Next, window, cx),
            cx
        ));
        assert_eq!(test.selection(cx), 6..7);

        assert!(test.run(insert_table_row, cx));
        assert_eq!(test.text(cx), "| a | b |\n|---|---|\n|  |  |\n| c | d |");
        assert_eq!(test.selection(cx), 22..22);
    }

    #[gpui::test]
    fn typing_keeps_a_table_aligned(cx: &mut TestAppContext) {
        let table = "| ab | c |\n|----|---|\n| x  | 1 |";
        let test = markdown_editor(table, "Markdown", cx);
        test.select(25..25, cx);
        let step = |run: fn(&mut Editor, &mut Window, &mut Context<Editor>),
                    cx: &mut TestAppContext| {
            test.window.update(cx, run).unwrap();
            cx.run_until_parked();
            test.text(cx)
        };
        assert_eq!(
            step(
                |editor, window, cx| editor.replace_text_in_range(None, "yzé", window, cx),
                cx
            ),
            "| ab   | c |\n|------|---|\n| xyzé | 1 |"
        );
        assert_eq!(
            step(
                |editor, window, cx| {
                    assert!(!smart_backspace(editor, window, cx));
                    editor.backspace(&Default::default(), window, cx)
                },
                cx
            ),
            "| ab   | c |\n|------|---|\n| xyz  | 1 |"
        );
        let undo = |editor: &mut Editor, window: &mut Window, cx: &mut Context<Editor>| {
            editor.undo(&editor::actions::Undo, window, cx)
        };
        assert_eq!(step(undo, cx), "| ab   | c |\n|------|---|\n| xyzé | 1 |");
        assert_eq!(step(undo, cx), table);
    }

    #[gpui::test]
    fn commands_leave_other_text_alone(cx: &mut TestAppContext) {
        let prose = markdown_editor("no table here", "Markdown", cx);
        prose.select(3..3, cx);
        assert!(!prose.run(
            |editor, window, cx| move_table_cell(editor, CellDirection::Next, window, cx),
            cx
        ));
        assert!(!prose.run(insert_table_row, cx));

        let rust = markdown_editor("let x = 1;", "Rust", cx);
        rust.select(4..5, cx);
        assert!(!rust.run(
            |editor, window, cx| toggle_inline_style(editor, InlineStyle::Bold, window, cx),
            cx
        ));
        assert!(!rust.run(paste, cx));
        assert_eq!(rust.text(cx), "let x = 1;");
    }
}

fn change_heading_level(
    editor: &mut Editor,
    delta: isize,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    let replacements: Vec<_> = markdown
        .selections
        .iter()
        .filter_map(|selection| {
            structure_edits::change_heading_level(&markdown.text, selection.start, delta)
        })
        .collect();
    if replacements.is_empty() {
        return true;
    }
    apply(editor, replacements, window, cx);
    true
}

fn generate_table_of_contents(
    editor: &mut Editor,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    let cursor = markdown.selections.first().map_or(0, |s| s.start);
    let replacement = structure_edits::table_of_contents_edit(&markdown.text, cursor);
    apply(editor, vec![replacement], window, cx);
    true
}

/// Backspace right after a list marker removes the marker, like PhpStorm;
/// anywhere else the key does its usual job.
fn smart_backspace(editor: &mut Editor, window: &mut Window, cx: &mut Context<Editor>) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    if markdown.selections.iter().any(|s| !s.is_empty()) {
        return false;
    }
    let replacements: Option<Vec<_>> = markdown
        .selections
        .iter()
        .map(|selection| structure_edits::list_marker_backspace(&markdown.text, selection.start))
        .collect();
    match replacements {
        Some(replacements) if !replacements.is_empty() => {
            apply(editor, replacements, window, cx);
            true
        }
        _ => {
            // Runs once the key has done its usual job.
            let handle = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                handle
                    .update(cx, |editor, cx| keep_table_aligned(editor, window, cx))
                    .ok();
            });
            false
        }
    }
}

fn insert_table(
    editor: &mut Editor,
    columns: usize,
    rows: usize,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    let cursor = markdown.selections.first().map_or(0, |s| s.start);
    let replacement = structure_edits::table_template(&markdown.text, cursor, columns, rows);
    apply(editor, vec![replacement], window, cx);
    true
}

/// PhpStorm's Insert… (⌘N in Markdown): a small menu at the cursor.
fn show_insert_menu(editor: &mut Editor, window: &mut Window, cx: &mut Context<Editor>) -> bool {
    if markdown_text(editor, cx).is_none() {
        return false;
    }
    let focus = editor.focus_handle(cx);
    let handle = cx.weak_entity();
    let menu = ui::ContextMenu::build(window, cx, move |menu, _, _| {
        let editor = handle.clone();
        menu.context(focus)
            .action("Link", Box::new(InsertLink))
            .submenu("Table", move |menu, _, _| {
                table_size_picker(menu, editor.clone())
            })
            .action("Image…", Box::new(InsertImage))
            .action("Table Of Contents", Box::new(GenerateTableOfContents))
    });
    editor::show_menu_at_cursor(editor, menu, window, cx);
    true
}

/// PhpStorm's grid for the size of a new table. Enter inserts the size that is
/// shown, 3 × 3 to start with.
fn table_size_picker(menu: ui::ContextMenu, editor: WeakEntity<Editor>) -> ui::ContextMenu {
    use ui::prelude::*;

    const COLUMNS: usize = 8;
    const ROWS: usize = 6;
    let size = std::rc::Rc::new(std::cell::Cell::new((
        default_table_size(),
        default_table_size(),
    )));
    let shown = size.clone();
    menu.custom_entry(
        move |_, cx| {
            let (columns, rows) = shown.get();
            let colors = cx.theme().colors();
            let grid = v_flex().children((1..=ROWS).map(|row| {
                h_flex().children((1..=COLUMNS).map(|column| {
                    let size = shown.clone();
                    let is_inside = column <= columns && row <= rows;
                    // The padding is part of the cell, so there are no gaps
                    // between cells where the mouse is over none.
                    div()
                        .id(row * COLUMNS + column)
                        .p(px(1.))
                        .child(
                            div()
                                .size_4()
                                .rounded_xs()
                                .border_1()
                                .border_color(if is_inside {
                                    colors.border_selected
                                } else {
                                    colors.border
                                })
                                .when(is_inside, |cell| cell.bg(colors.element_selected)),
                        )
                        .on_mouse_move(move |_, window, _| {
                            if size.replace((column, row)) != (column, row) {
                                window.refresh();
                            }
                        })
                }))
            }));
            v_flex()
                .gap_1()
                .py_1()
                .child(grid)
                .child(
                    Label::new(format!("{columns} × {rows}"))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .into_any_element()
        },
        move |window, cx| {
            let (columns, rows) = size.get();
            editor
                .update(cx, |editor, cx| {
                    insert_table(editor, columns, rows, window, cx)
                })
                .ok();
        },
    )
}
