//! The strip of formatting buttons above a Markdown editor: the controls of
//! PhpStorm's floating toolbar, always in the same place.

use std::ops::Range;

use editor::{Editor, EditorEvent, MultiBufferOffset};
use gpui::{
    Action, Anchor, App, Context, Entity, EventEmitter, Focusable as _, Subscription, WeakEntity,
    Window,
};
use language::BufferEvent;
use settings::{Settings as _, SettingsStore};
use ui::{ContextMenu, PopoverMenu, Tooltip, prelude::*};
use workspace::{ItemHandle, ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView};

use crate::{
    AlignTableColumnCenter, AlignTableColumnLeft, AlignTableColumnRight, ExportToHtml, ExportToPdf,
    ExportToWord, ImportFromWord, InsertLink, InsertTableColumnLeft, InsertTableColumnRight,
    InsertTableRowAbove, InsertTableRowBelow, MarkdownEditingSettings, MoveTableColumnLeft,
    MoveTableColumnRight, MoveTableRowDown, MoveTableRowUp, ReformatTable, RemoveLink,
    RemoveTableColumn, RemoveTableRow, ToggleBold, ToggleCheckmarkList, ToggleCode, ToggleItalic,
    ToggleOrderedList, ToggleStrikethrough, ToggleUnorderedList,
    folding::heading_level,
    line_edits::{self, ListKind},
    set_header_level, table_column_alignment,
    table_edits::Alignment,
    text_edits::{InlineStyle, is_inline_styled},
};

/// Above this size the selection's formatting isn't worked out.
const MAX_INSPECTED_LEN: usize = 64 * 1024;

/// What the text at the newest selection already is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Formatting {
    header_level: usize,
    bold: bool,
    italic: bool,
    strikethrough: bool,
    code: bool,
    link: bool,
    list: Option<ListKind>,
    table: bool,
}

impl Formatting {
    fn of(text: &str, selection: Range<usize>) -> Self {
        let styled = |style| is_inline_styled(text, selection.clone(), style);
        Self {
            header_level: text.lines().next().and_then(heading_level).unwrap_or(0),
            bold: styled(InlineStyle::Bold),
            italic: styled(InlineStyle::Italic),
            strikethrough: styled(InlineStyle::Strikethrough),
            code: styled(InlineStyle::Code),
            link: line_edits::link_at(text, &selection).is_some(),
            list: line_edits::list_kind(text, &selection),
            table: text.trim_start().starts_with('|'),
        }
    }

    /// Looks only at the selected lines: this runs on every cursor move.
    fn at_selection(editor: &mut Editor, cx: &mut Context<Editor>) -> Self {
        let display_snapshot = editor.display_snapshot(cx);
        let selection = editor
            .selections
            .newest::<MultiBufferOffset>(&display_snapshot)
            .range();
        let Some(buffer) = editor.buffer().read(cx).as_singleton() else {
            return Self::default();
        };
        let snapshot = buffer.read(cx).snapshot();
        let (start, end) = (selection.start.0, selection.end.0);
        let first_row = snapshot.offset_to_point(start).row;
        let last_row = snapshot.offset_to_point(end).row;
        let lines_start = snapshot.point_to_offset(text::Point::new(first_row, 0));
        let lines_end =
            snapshot.point_to_offset(text::Point::new(last_row, snapshot.line_len(last_row)));
        if lines_end - lines_start > MAX_INSPECTED_LEN {
            return Self::default();
        }
        let text: String = snapshot.text_for_range(lines_start..lines_end).collect();
        Self::of(&text, start - lines_start..end - lines_start)
    }
}

pub struct MarkdownFormattingToolbar {
    editor: Option<WeakEntity<Editor>>,
    formatting: Formatting,
    editor_subscriptions: Vec<Subscription>,
    _settings: Subscription,
}

impl MarkdownFormattingToolbar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            editor: None,
            formatting: Formatting::default(),
            editor_subscriptions: Vec::new(),
            _settings: cx.observe_global::<SettingsStore>(Self::update_location),
        }
    }

    fn location(&self, cx: &App) -> ToolbarItemLocation {
        let shown = MarkdownEditingSettings::get_global(cx).formatting_toolbar
            && self
                .editor
                .as_ref()
                .and_then(|editor| editor.upgrade())
                .is_some_and(|editor| {
                    let editor = editor.read(cx);
                    !editor.read_only(cx)
                        && editor
                            .buffer()
                            .read(cx)
                            .as_singleton()
                            .is_some_and(|buffer| {
                                buffer
                                    .read(cx)
                                    .language()
                                    .is_some_and(|language| language.name() == "Markdown")
                            })
                });
        if shown {
            ToolbarItemLocation::Secondary
        } else {
            ToolbarItemLocation::Hidden
        }
    }

    fn update_location(&mut self, cx: &mut Context<Self>) {
        cx.emit(ToolbarItemEvent::ChangeLocation(self.location(cx)));
        self.update_formatting(cx);
    }

    fn update_formatting(&mut self, cx: &mut Context<Self>) {
        if self.location(cx) == ToolbarItemLocation::Hidden {
            return;
        }
        let Some(editor) = self.editor.as_ref().and_then(|editor| editor.upgrade()) else {
            return;
        };
        let formatting = editor.update(cx, Formatting::at_selection);
        if formatting != self.formatting {
            self.formatting = formatting;
            cx.notify();
        }
    }

    fn action_button(
        id: &'static str,
        icon: IconName,
        label: &'static str,
        active: bool,
        action: impl Action + Clone,
        editor: &Entity<Editor>,
        cx: &App,
    ) -> IconButton {
        let focus_handle = editor.focus_handle(cx);
        let tooltip_action = action.clone();
        let tooltip_focus = focus_handle.clone();
        IconButton::new(id, icon)
            .icon_size(IconSize::Small)
            .style(ButtonStyle::Subtle)
            .toggle_state(active)
            .aria_label(label)
            .tooltip(move |_, cx| {
                Tooltip::for_action_in(label, &tooltip_action, &tooltip_focus, cx)
            })
            .on_click(move |_, window, cx| {
                window.focus(&focus_handle, cx);
                focus_handle.dispatch_action(&action, window, cx);
            })
    }

    fn header_style_menu(&self, editor: &Entity<Editor>) -> impl IntoElement {
        let current = self.formatting.header_level;
        let editor = editor.downgrade();
        PopoverMenu::new("markdown-header-style")
            .trigger_with_tooltip(
                Button::new("markdown-header-style-button", header_style_name(current))
                    .label_size(LabelSize::Small)
                    .end_icon(
                        Icon::new(IconName::ChevronDown)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    ),
                Tooltip::text("Set Header Style"),
            )
            .anchor(Anchor::TopLeft)
            .menu(move |window, cx| {
                let editor = editor.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    (0..=6).fold(menu, |menu, level| {
                        let editor = editor.clone();
                        let label = if level == 0 {
                            header_style_name(level).to_string()
                        } else {
                            format!("{} (H{level})", header_style_name(level))
                        };
                        menu.toggleable_entry(
                            label,
                            level == current,
                            IconPosition::Start,
                            None,
                            move |window, cx| {
                                editor
                                    .update(cx, |editor, cx| {
                                        set_header_level(editor, level, window, cx)
                                    })
                                    .ok();
                            },
                        )
                    })
                }))
            })
    }

    fn list_menu(&self, editor: &Entity<Editor>, cx: &App) -> impl IntoElement {
        let current = self.formatting.list;
        let focus_handle = editor.focus_handle(cx);
        PopoverMenu::new("markdown-list")
            .trigger_with_tooltip(
                IconButton::new("markdown-list-button", IconName::ListBulleted)
                    .icon_size(IconSize::Small)
                    .style(ButtonStyle::Subtle)
                    // The popover uses the toggled state for "open".
                    .icon_color(if current.is_some() {
                        Color::Accent
                    } else {
                        Color::Default
                    })
                    .aria_label("Create Or Change List"),
                Tooltip::text("Create Or Change List"),
            )
            .anchor(Anchor::TopLeft)
            .menu(move |window, cx| {
                let focus_handle = focus_handle.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    let entries: [(&str, ListKind, Box<dyn Action>); 3] = [
                        (
                            "Unordered List",
                            ListKind::Unordered,
                            Box::new(ToggleUnorderedList),
                        ),
                        (
                            "Ordered List",
                            ListKind::Ordered,
                            Box::new(ToggleOrderedList),
                        ),
                        (
                            "Checkmark List",
                            ListKind::Checkmark,
                            Box::new(ToggleCheckmarkList),
                        ),
                    ];
                    entries.into_iter().fold(
                        menu.context(focus_handle.clone()),
                        |menu, (label, kind, action)| {
                            let focus_handle = focus_handle.clone();
                            menu.toggleable_entry(
                                label,
                                current == Some(kind),
                                IconPosition::Start,
                                Some(action.boxed_clone()),
                                move |window, cx| {
                                    window.focus(&focus_handle, cx);
                                    focus_handle.dispatch_action(action.as_ref(), window, cx);
                                },
                            )
                        },
                    )
                }))
            })
    }

    fn export_menu(editor: &Entity<Editor>, cx: &App) -> impl IntoElement {
        let focus_handle = editor.focus_handle(cx);
        PopoverMenu::new("markdown-export")
            .trigger_with_tooltip(
                IconButton::new("markdown-export-button", IconName::Share)
                    .icon_size(IconSize::Small)
                    .style(ButtonStyle::Subtle)
                    .aria_label("Export and Import"),
                Tooltip::text("Export and Import"),
            )
            .anchor(Anchor::TopLeft)
            .menu(move |window, cx| {
                let focus_handle = focus_handle.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    menu.context(focus_handle)
                        .action("Export to HTML…", Box::new(ExportToHtml))
                        .action("Export to PDF…", Box::new(ExportToPdf))
                        .action("Export to Word…", Box::new(ExportToWord))
                        .separator()
                        .action("Import from Word…", Box::new(ImportFromWord))
                }))
            })
    }

    fn table_menu(editor: &Entity<Editor>, cx: &App) -> impl IntoElement {
        let focus_handle = editor.focus_handle(cx);
        let editor = editor.downgrade();
        PopoverMenu::new("markdown-table")
            .trigger_with_tooltip(
                IconButton::new("markdown-table-button", IconName::Table)
                    .icon_size(IconSize::Small)
                    .style(ButtonStyle::Subtle)
                    .aria_label("Edit Table"),
                Tooltip::text("Edit Table"),
            )
            .anchor(Anchor::TopLeft)
            .menu(move |window, cx| {
                let focus_handle = focus_handle.clone();
                let alignment = editor
                    .update(cx, |editor, cx| table_column_alignment(editor, cx))
                    .ok()
                    .flatten();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    let menu = menu
                        .context(focus_handle.clone())
                        .action("Insert Row Above", Box::new(InsertTableRowAbove))
                        .action("Insert Row Below", Box::new(InsertTableRowBelow))
                        .action("Move Row Up", Box::new(MoveTableRowUp))
                        .action("Move Row Down", Box::new(MoveTableRowDown))
                        .action("Remove Row", Box::new(RemoveTableRow))
                        .separator()
                        .action("Insert Column Left", Box::new(InsertTableColumnLeft))
                        .action("Insert Column Right", Box::new(InsertTableColumnRight))
                        .action("Move Column Left", Box::new(MoveTableColumnLeft))
                        .action("Move Column Right", Box::new(MoveTableColumnRight))
                        .action("Remove Column", Box::new(RemoveTableColumn))
                        .separator();
                    let alignments: [(&str, Alignment, Box<dyn Action>); 3] = [
                        (
                            "Align Column Left",
                            Alignment::Left,
                            Box::new(AlignTableColumnLeft),
                        ),
                        (
                            "Center Column",
                            Alignment::Center,
                            Box::new(AlignTableColumnCenter),
                        ),
                        (
                            "Align Column Right",
                            Alignment::Right,
                            Box::new(AlignTableColumnRight),
                        ),
                    ];
                    alignments
                        .into_iter()
                        .fold(menu, |menu, (label, column_alignment, action)| {
                            let focus_handle = focus_handle.clone();
                            menu.toggleable_entry(
                                label,
                                alignment == Some(column_alignment),
                                IconPosition::Start,
                                Some(action.boxed_clone()),
                                move |window, cx| {
                                    window.focus(&focus_handle, cx);
                                    focus_handle.dispatch_action(action.as_ref(), window, cx);
                                },
                            )
                        })
                        .separator()
                        .action("Reformat Table", Box::new(ReformatTable))
                }))
            })
    }
}

/// PhpStorm's names for the header levels.
fn header_style_name(level: usize) -> &'static str {
    match level {
        0 => "Normal",
        1 => "Title",
        2 => "Subtitle",
        3 => "Heading 3",
        4 => "Heading 4",
        5 => "Heading 5",
        _ => "Heading 6",
    }
}

impl EventEmitter<ToolbarItemEvent> for MarkdownFormattingToolbar {}

impl ToolbarItemView for MarkdownFormattingToolbar {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.editor_subscriptions.clear();
        let editor = active_pane_item.and_then(|item| item.downcast::<Editor>());
        self.editor = editor.as_ref().map(|editor| editor.downgrade());
        if let Some(editor) = editor {
            self.editor_subscriptions.push(cx.subscribe(
                &editor,
                |this, _, event: &EditorEvent, cx| match event {
                    EditorEvent::SelectionsChanged { .. } | EditorEvent::BufferEdited => {
                        this.update_formatting(cx)
                    }
                    EditorEvent::CapabilityChanged => this.update_location(cx),
                    _ => {}
                },
            ));
            if let Some(buffer) = editor.read(cx).buffer().read(cx).as_singleton() {
                self.editor_subscriptions.push(cx.subscribe(
                    &buffer,
                    |this, _, event: &BufferEvent, cx| {
                        if matches!(event, BufferEvent::LanguageChanged(..)) {
                            this.update_location(cx);
                        }
                    },
                ));
            }
        }
        // The editor may be in the middle of an update here, so look at its
        // selection once that is done.
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            this.update(cx, |this, cx| this.update_formatting(cx)).ok();
        });
        self.location(cx)
    }
}

impl Render for MarkdownFormattingToolbar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(editor) = self.editor.as_ref().and_then(|editor| editor.upgrade()) else {
            return gpui::Empty.into_any_element();
        };
        let formatting = self.formatting;
        let link = if formatting.link {
            Self::action_button(
                "markdown-link",
                IconName::Link,
                "Remove Link",
                true,
                RemoveLink,
                &editor,
                cx,
            )
        } else {
            Self::action_button(
                "markdown-link",
                IconName::Link,
                "Create Link",
                false,
                InsertLink,
                &editor,
                cx,
            )
        };
        h_flex()
            .id("markdown-formatting-strip")
            .w_full()
            .gap_0p5()
            .overflow_x_hidden()
            // As wide as the longest name, so that the buttons after it stay
            // put when the cursor moves between headers and text.
            .child(
                div()
                    .flex_none()
                    .w(rems(6.))
                    .child(self.header_style_menu(&editor)),
            )
            .child(Self::action_button(
                "markdown-bold",
                IconName::TextBold,
                "Bold",
                formatting.bold,
                ToggleBold,
                &editor,
                cx,
            ))
            .child(Self::action_button(
                "markdown-italic",
                IconName::TextItalic,
                "Italic",
                formatting.italic,
                ToggleItalic,
                &editor,
                cx,
            ))
            .child(Self::action_button(
                "markdown-strikethrough",
                IconName::TextStrikethrough,
                "Strikethrough",
                formatting.strikethrough,
                ToggleStrikethrough,
                &editor,
                cx,
            ))
            .child(Self::action_button(
                "markdown-code",
                IconName::Code,
                "Code",
                formatting.code,
                ToggleCode,
                &editor,
                cx,
            ))
            .child(link)
            .child(self.list_menu(&editor, cx))
            .child(Self::export_menu(&editor, cx))
            // Last, so that nothing moves when it comes and goes.
            .when(formatting.table, |strip| {
                strip.child(Self::table_menu(&editor, cx))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_at_a_selection() {
        assert_eq!(Formatting::of("plain", 2..2), Formatting::default());
        assert_eq!(Formatting::of("## Title", 4..4).header_level, 2);
        let bold = Formatting::of("some **words**", 7..12);
        assert!(bold.bold && !bold.italic && !bold.code);
        assert!(Formatting::of("a [b](c)", 3..4).link);
        assert_eq!(
            Formatting::of("- [ ] a", 6..6).list,
            Some(ListKind::Checkmark)
        );
    }
}
