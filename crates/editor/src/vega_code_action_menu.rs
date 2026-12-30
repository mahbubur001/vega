//! VEGA: the code action menu in PhpStorm's style: groups with a line between
//! them, icons, "Add to Agent Context" and a preview of the change (F1).

use std::ops::Range;

use gpui::{AnyElement, App, Context, Entity, Global, SharedString, Size, Window};
use language::{Buffer, BufferSnapshot, Point, ToPoint as _, range_from_lsp};
use lsp::CodeActionKind;
use project::{CodeAction, LspAction};
use settings::Settings as _;
use text::{Bias, ToOffset as _};
use theme::ActiveTheme as _;
use theme_settings::ThemeSettings;
use ui::{Color, IconName, Popover, prelude::*, text_for_keybinding_keystrokes};

use crate::{
    Editor, ToggleCodeActionPreview,
    code_context_menus::{AvailableCodeAction, CodeActionsItem, CodeActionsMenu, CodeContextMenu},
};

/// More changed places than this aren't shown in the preview.
const MAX_PREVIEW_HUNKS: usize = 3;
/// Nor more lines than this of what goes, and of what comes, per place.
const MAX_PREVIEW_LINES: usize = 12;

/// Whether the preview is shown, until VEGA quits.
#[derive(Default)]
struct ShowPreview(bool);

impl Global for ShowPreview {}

/// What a code action changes in the file it is offered for.
#[derive(Clone, Debug, Default)]
pub struct CodeActionPreview {
    pub edits: Vec<(Range<text::Anchor>, String)>,
    /// What the edits don't show.
    pub note: Option<SharedString>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Run,
    Typo,
    Fix,
    Change,
    Debug,
    Agent,
}

fn action_group(available: &AvailableCodeAction) -> Group {
    if available.provider.comes_first() {
        return Group::Typo;
    }
    match &available.action.lsp_action {
        LspAction::Action(action) if is_quick_fix(action.kind.as_ref()) => Group::Fix,
        _ => Group::Change,
    }
}

fn is_quick_fix(kind: Option<&CodeActionKind>) -> bool {
    kind.is_some_and(|kind| {
        let kind = kind.as_str();
        kind == "quickfix" || kind.starts_with("quickfix.")
    })
}

pub(crate) fn fixes_something(available: &AvailableCodeAction) -> bool {
    matches!(action_group(available), Group::Typo | Group::Fix)
}

/// Puts the actions of a group next to each other.
pub(crate) fn sort_into_groups(actions: &mut [AvailableCodeAction]) {
    actions.sort_by_key(action_group);
}

fn item_group(item: &CodeActionsItem) -> Group {
    match item {
        CodeActionsItem::Task(..) => Group::Run,
        CodeActionsItem::CodeAction { action, provider } => action_group(&AvailableCodeAction {
            action: action.clone(),
            provider: provider.clone(),
        }),
        CodeActionsItem::DebugScenario(_) => Group::Debug,
        CodeActionsItem::AddToAgent => Group::Agent,
    }
}

pub(crate) fn starts_group(previous: Option<&CodeActionsItem>, item: &CodeActionsItem) -> bool {
    previous.is_some_and(|previous| item_group(previous) != item_group(item))
}

pub(crate) fn item_icon(item: &CodeActionsItem) -> (IconName, Color) {
    if let CodeActionsItem::CodeAction { action, provider } = item
        && let Some(icon) = provider.icon(action)
    {
        return (icon, Color::Muted);
    }
    match item_group(item) {
        Group::Run => (IconName::PlayOutlined, Color::Success),
        Group::Typo | Group::Fix => (IconName::LightBulb, Color::Warning),
        Group::Change => (IconName::Pencil, Color::Muted),
        Group::Debug => (IconName::Debug, Color::Muted),
        Group::Agent => (IconName::Sparkle, Color::Muted),
    }
}

/// The preview of a language server's action, if it says what it will change.
/// Many send only a command, and make the change when it runs.
pub(crate) fn language_server_preview(
    buffer: &Entity<Buffer>,
    action: &CodeAction,
    cx: &App,
) -> Option<CodeActionPreview> {
    let LspAction::Action(action) = &action.lsp_action else {
        return None;
    };
    let workspace_edit = action.edit.as_ref()?;
    let buffer = buffer.read(cx);
    let path = buffer.file()?.as_local()?.abs_path(cx);
    let uri = lsp::Uri::from_file_path(path).ok()?;

    let mut other_files = 0;
    let mut text_edits: Vec<lsp::TextEdit> = Vec::new();
    for (file, edits) in workspace_edit.changes.iter().flatten() {
        if *file == uri {
            text_edits.extend(edits.iter().cloned());
        } else {
            other_files += 1;
        }
    }
    let mut add = |edit: &lsp::TextDocumentEdit| {
        if edit.text_document.uri == uri {
            text_edits.extend(edit.edits.iter().map(|edit| match edit {
                lsp::Edit::Plain(edit) => edit.clone(),
                lsp::Edit::Annotated(edit) => edit.text_edit.clone(),
                lsp::Edit::Snippet(edit) => lsp::TextEdit {
                    range: edit.range,
                    new_text: edit.snippet.value.clone(),
                },
            }));
        } else {
            other_files += 1;
        }
    };
    match &workspace_edit.document_changes {
        Some(lsp::DocumentChanges::Edits(edits)) => edits.iter().for_each(&mut add),
        Some(lsp::DocumentChanges::Operations(operations)) => {
            // Creating, renaming and deleting files.
            let mut file_operations = 0;
            for operation in operations {
                match operation {
                    lsp::DocumentChangeOperation::Edit(edit) => add(edit),
                    lsp::DocumentChangeOperation::Op(_) => file_operations += 1,
                }
            }
            other_files += file_operations;
        }
        None => {}
    }

    let snapshot = buffer.snapshot();
    let edits = text_edits
        .into_iter()
        .map(|edit| {
            let range = range_from_lsp(edit.range);
            let start = snapshot.clip_point_utf16(range.start, Bias::Left);
            let end = snapshot.clip_point_utf16(range.end, Bias::Left);
            let range = snapshot.anchor_before(start)..snapshot.anchor_after(end);
            (range, edit.new_text)
        })
        .collect();
    let note = match other_files {
        0 => None,
        1 => Some("Also changes another file.".into()),
        count => Some(format!("Also changes {count} other files.").into()),
    };
    Some(CodeActionPreview { edits, note })
}

/// Lines that go and lines that come instead.
#[derive(Debug, PartialEq, Eq)]
struct Hunk {
    old: Vec<String>,
    new: Vec<String>,
}

fn hunks(snapshot: &BufferSnapshot, edits: &[(Range<text::Anchor>, String)]) -> Vec<Hunk> {
    let mut edits: Vec<_> = edits
        .iter()
        .map(|(range, new)| {
            (
                range.start.to_offset(snapshot)..range.end.to_offset(snapshot),
                new,
            )
        })
        .collect();
    edits.sort_by_key(|(range, _)| (range.start, range.end));

    let mut hunks = Vec::new();
    let mut edits = edits.into_iter().peekable();
    while let Some(first) = edits.next() {
        let first_row = first.0.start.to_point(snapshot).row;
        let mut last_row = first.0.end.to_point(snapshot).row;
        let mut together = vec![first];
        while let Some(next) =
            edits.next_if(|(range, _)| range.start.to_point(snapshot).row <= last_row)
        {
            last_row = last_row.max(next.0.end.to_point(snapshot).row);
            together.push(next);
        }

        let start = Point::new(first_row, 0).to_offset(snapshot);
        let end = Point::new(last_row, snapshot.line_len(last_row)).to_offset(snapshot);
        let old: String = snapshot.text_for_range(start..end).collect();
        let mut new = String::new();
        let mut copied = start;
        for (range, text) in together {
            // Overlapping edits are the server's mistake.
            if range.start < copied {
                continue;
            }
            new.extend(snapshot.text_for_range(copied..range.start));
            new.push_str(text);
            copied = range.end;
        }
        new.extend(snapshot.text_for_range(copied..end));

        let mut old: Vec<String> = old.split('\n').map(String::from).collect();
        let mut new: Vec<String> = new.split('\n').map(String::from).collect();
        while old.last().is_some() && old.last() == new.last() {
            old.pop();
            new.pop();
        }
        let same = old.iter().zip(&new).take_while(|(old, new)| old == new);
        let same = same.count();
        old.drain(..same);
        new.drain(..same);
        if !old.is_empty() || !new.is_empty() {
            hunks.push(Hunk { old, new });
        }
    }
    hunks
}

/// The indentation all lines share, in bytes.
fn shared_indent<'a>(lines: impl Iterator<Item = &'a String>) -> usize {
    lines
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start_matches([' ', '\t']).len())
        .min()
        .unwrap_or(0)
}

impl CodeActionsMenu {
    /// "Press F1 to toggle preview", with the key it is really bound to.
    pub(crate) fn render_preview_hint(
        &self,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) -> Option<AnyElement> {
        let focused = window.focused(cx)?;
        let binding =
            window.highest_precedence_binding_for_action_in(&ToggleCodeActionPreview, &focused)?;
        let keys = text_for_keybinding_keystrokes(binding.keystrokes(), cx);
        Some(
            div()
                .px_2()
                .py_1()
                .border_t_1()
                .border_color(cx.theme().colors().border_variant)
                .child(
                    Label::new(format!("Press {keys} to toggle preview"))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn render_preview(
        &self,
        max_size: Size<Pixels>,
        cx: &mut Context<Editor>,
    ) -> Option<AnyElement> {
        if !cx.try_global::<ShowPreview>().is_some_and(|show| show.0) {
            return None;
        }
        let CodeActionsItem::CodeAction { action, provider } =
            self.actions.get(self.selected_item)?
        else {
            return None;
        };
        let preview = provider.preview(&self.buffer, &action, cx);
        let (hunks, note) = match preview {
            Some(preview) => (
                hunks(&self.buffer.read(cx).snapshot(), &preview.edits),
                preview.note,
            ),
            None => (Vec::new(), None),
        };
        let note = note.or_else(|| {
            hunks
                .is_empty()
                .then(|| "No preview for this action.".into())
        });
        let more = hunks.len().saturating_sub(MAX_PREVIEW_HUNKS);
        let status = cx.theme().status();
        let (old_background, new_background) =
            (status.deleted_background, status.created_background);
        let font = ThemeSettings::get_global(cx).buffer_font.clone();

        let lines = |lines: Vec<String>, indent: usize, sign: &'static str, background| {
            let hidden = lines.len().saturating_sub(MAX_PREVIEW_LINES);
            v_flex()
                .bg(background)
                .children(lines.into_iter().take(MAX_PREVIEW_LINES).map(move |line| {
                    let text = line.get(indent..).unwrap_or_default().replace('\t', "    ");
                    div()
                        .px_2()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(format!("{sign} {text}"))
                }))
                .when(hidden > 0, |this| {
                    this.child(div().px_2().child(format!("  … {hidden} more lines")))
                })
        };
        let places = hunks.into_iter().take(MAX_PREVIEW_HUNKS).map(|hunk| {
            let indent = shared_indent(hunk.old.iter().chain(&hunk.new));
            v_flex()
                .child(lines(hunk.old, indent, "-", old_background))
                .child(lines(hunk.new, indent, "+", new_background))
        });
        Some(
            Popover::new()
                .child(
                    v_flex()
                        .id("code_action_preview")
                        .debug_selector(|| "code-action-preview".into())
                        .occlude()
                        .max_w(max_size.width)
                        .max_h(max_size.height)
                        .overflow_hidden()
                        .gap_1()
                        .child(v_flex().gap_1().font(font).text_sm().children(places))
                        .when(more > 0, |this| {
                            this.child(
                                div().px_2().child(
                                    Label::new(format!("… and {more} more places"))
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                ),
                            )
                        })
                        .children(note.map(|note| {
                            div()
                                .px_2()
                                .child(Label::new(note).size(LabelSize::Small).color(Color::Muted))
                        })),
                )
                .into_any_element(),
        )
    }
}

impl Editor {
    pub(crate) fn toggle_code_action_preview(
        &mut self,
        _: &ToggleCodeActionPreview,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(
            self.context_menu.borrow().as_ref(),
            Some(CodeContextMenu::CodeActions(_))
        ) {
            cx.propagate();
            return;
        }
        let show = cx.default_global::<ShowPreview>();
        show.0 = !show.0;
        cx.notify();
    }

    /// The bulb's color: red if there is an error on the cursor's line.
    pub(crate) fn light_bulb_color(&self, cx: &App) -> Color {
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let head = self.selections.newest_anchor().head();
        let row = multi_buffer::ToPoint::to_point(&head, &snapshot).row;
        let line = Point::new(row, 0)
            ..Point::new(row, snapshot.line_len(multi_buffer::MultiBufferRow(row)));
        let has_error = snapshot
            .diagnostics_in_range::<Point>(line)
            .any(|entry| entry.diagnostic.severity == lsp::DiagnosticSeverity::ERROR);
        if has_error {
            Color::Error
        } else {
            Color::Warning
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn preview(text: &str, edits: &[(Range<usize>, &str)], cx: &mut TestAppContext) -> Vec<Hunk> {
        let buffer = cx.new(|cx| Buffer::local(text, cx));
        let snapshot = buffer.read_with(cx, |buffer, _| buffer.snapshot());
        let edits: Vec<_> = edits
            .iter()
            .map(|(range, new)| {
                let range = snapshot.anchor_before(range.start)..snapshot.anchor_after(range.end);
                (range, new.to_string())
            })
            .collect();
        hunks(&snapshot, &edits)
    }

    fn hunk(old: &[&str], new: &[&str]) -> Hunk {
        let lines = |lines: &[&str]| lines.iter().map(|line| line.to_string()).collect();
        Hunk {
            old: lines(old),
            new: lines(new),
        }
    }

    #[gpui::test]
    fn previews_only_the_lines_that_change(cx: &mut TestAppContext) {
        let text = "one two\nthree\nfour\n";
        assert_eq!(
            preview(text, &[(4..7, "2"), (0..3, "1")], cx),
            [hunk(&["one two"], &["1 2"])]
        );
        assert_eq!(
            preview(text, &[(8..8, "new\n"), (14..18, "4")], cx),
            [hunk(&[], &["new"]), hunk(&["four"], &["4"])]
        );
        assert_eq!(preview(text, &[(8..14, "")], cx), [hunk(&["three"], &[])]);
        assert_eq!(preview(text, &[(0..3, "one")], cx), []);
    }

    #[test]
    fn finds_the_shared_indent() {
        let lines = ["    a", "", "  b"].map(String::from);
        assert_eq!(shared_indent(lines.iter()), 2);
        assert_eq!(shared_indent([].iter()), 0);
    }

    #[test]
    fn knows_quick_fixes() {
        assert!(is_quick_fix(Some(&CodeActionKind::QUICKFIX)));
        assert!(is_quick_fix(Some(&CodeActionKind::new("quickfix.import"))));
        assert!(!is_quick_fix(Some(&CodeActionKind::REFACTOR)));
        assert!(!is_quick_fix(None));
    }
}
