//! VEGA: the dialogs of the Git Log's commit menu: a commit message, how to
//! reset the branch, and PhpStorm's interactive rebase.

use editor::Editor;
use gpui::{
    App, ClickEvent, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Render,
    ScrollHandle, Window,
};
use ui::{Modal, ModalHeader, Section, Tooltip, WithScrollbar as _, prelude::*};
use vega_dialog::dialog;
use workspace::ModalView;

use crate::vega_git_commands::UnpushedCommit;
use crate::vega_rewrite::{self, Action, ResetMode, Step};

const SHOWN_HASH: usize = 7;

type OnConfirm<T> = Box<dyn FnOnce(T, &mut App)>;

fn message_editor(text: &str, window: &mut Window, cx: &mut App) -> Entity<Editor> {
    cx.new(|cx| {
        let mut editor = Editor::auto_height(6, 14, window, cx);
        editor.set_placeholder_text("Commit message", window, cx);
        editor.set_text(text, window, cx);
        editor.set_show_gutter(false, cx);
        editor.move_to_beginning(&Default::default(), window, cx);
        editor
    })
}

fn message_box(editor: &Entity<Editor>, cx: &App) -> Div {
    let colors = cx.theme().colors();
    div()
        .w_full()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(colors.border_variant)
        .bg(colors.editor_background)
        .child(editor.clone())
}

/// Asks for a commit message of several lines; ⌘Enter confirms.
pub(crate) struct MessageModal {
    title: SharedString,
    button: &'static str,
    editor: Entity<Editor>,
    is_empty: bool,
    on_confirm: Option<OnConfirm<String>>,
}

impl MessageModal {
    pub(crate) fn new(
        title: impl Into<SharedString>,
        button: &'static str,
        message: &str,
        on_confirm: impl FnOnce(String, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            title: title.into(),
            button,
            editor: message_editor(message, window, cx),
            is_empty: false,
            on_confirm: Some(Box::new(on_confirm)),
        }
    }

    fn confirm(&mut self, _: &menu::Confirm, _: &mut Window, cx: &mut Context<Self>) {
        let message = self.editor.read(cx).text(cx).trim().to_string();
        self.is_empty = message.is_empty();
        if self.is_empty {
            cx.notify();
            return;
        }
        if let Some(on_confirm) = self.on_confirm.take() {
            on_confirm(message, cx);
        }
        cx.emit(DismissEvent);
    }
}

impl EventEmitter<DismissEvent> for MessageModal {}
impl ModalView for MessageModal {}

impl Focusable for MessageModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Render for MessageModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.editor.focus_handle(cx);
        v_flex()
            .key_context("VegaCommitMessage")
            .w(rems(36.))
            .elevation_3(cx)
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .child(
                Modal::new("vega-commit-message", None)
                    .header(ModalHeader::new().headline(self.title.clone()))
                    .section(Section::new().child(message_box(&self.editor, cx)).when(
                        self.is_empty,
                        |section| {
                            section.child(
                                Label::new("Enter a message")
                                    .size(LabelSize::Small)
                                    .color(Color::Error),
                            )
                        },
                    ))
                    .footer(dialog::footer(
                        dialog::cancel_button("message-cancel", &focus, cx)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                        dialog::primary_button("message-ok", self.button, &focus, cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.confirm(&menu::Confirm, window, cx)
                            }),
                        ),
                    )),
            )
    }
}

/// Git Reset: which of Git's four ways.
pub(crate) struct ResetModal {
    question: SharedString,
    mode: ResetMode,
    focus_handle: FocusHandle,
    on_confirm: Option<OnConfirm<ResetMode>>,
}

impl ResetModal {
    pub(crate) fn new(
        question: impl Into<SharedString>,
        on_confirm: impl FnOnce(ResetMode, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            question: question.into(),
            mode: ResetMode::default(),
            focus_handle: cx.focus_handle(),
            on_confirm: Some(Box::new(on_confirm)),
        }
    }

    fn confirm(&mut self, _: &menu::Confirm, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(on_confirm) = self.on_confirm.take() {
            on_confirm(self.mode, cx);
        }
        cx.emit(DismissEvent);
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let modes = ResetMode::ALL;
        let ix = modes.iter().position(|mode| *mode == self.mode);
        let ix = ix.unwrap_or(0).saturating_add_signed(by);
        if let Some(mode) = modes.get(ix) {
            self.mode = *mode;
            cx.notify();
        }
    }
}

impl EventEmitter<DismissEvent> for ResetModal {}
impl ModalView for ResetModal {}

impl Focusable for ResetModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ResetModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let accent = cx.theme().status().info;
        let border = cx.theme().colors().border;
        let hover = cx.theme().colors().element_hover;
        let modes = ResetMode::ALL.map(|mode| {
            let is_chosen = mode == self.mode;
            h_flex()
                .id(mode.name())
                .w_full()
                .px_2()
                .py_1()
                .gap_2()
                .items_start()
                .rounded_md()
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .child(
                    div()
                        .flex_none()
                        .mt_1()
                        .size_3()
                        .rounded_full()
                        .border_1()
                        .border_color(if is_chosen { accent } else { border })
                        .when(is_chosen, |dot| {
                            dot.p(px(2.))
                                .child(div().size_full().rounded_full().bg(accent))
                        }),
                )
                .child(
                    v_flex()
                        .min_w_0()
                        .flex_1()
                        .child(Label::new(mode.name()))
                        .child(Label::new(mode.description()).size(LabelSize::Small).color(
                            if is_chosen && mode == ResetMode::Hard {
                                Color::Warning
                            } else {
                                Color::Muted
                            },
                        )),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mode = mode;
                    cx.notify();
                }))
        });
        v_flex()
            .key_context("VegaGitReset")
            .track_focus(&self.focus_handle)
            .w(rems(30.))
            .elevation_3(cx)
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .on_action(cx.listener(|this, _: &menu::SelectNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &menu::SelectPrevious, _, cx| this.step(-1, cx)))
            .child(
                Modal::new("vega-git-reset", None)
                    .header(
                        ModalHeader::new()
                            .headline("Git Reset")
                            .description(self.question.clone()),
                    )
                    .section(Section::new().child(v_flex().w_full().gap_0p5().children(modes)))
                    .footer(dialog::footer(
                        dialog::cancel_button("reset-cancel", &self.focus_handle, cx)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                        dialog::primary_button("reset-ok", "Reset", &self.focus_handle, cx)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm(&menu::Confirm, window, cx)
                            })),
                    )),
            )
    }
}

/// Interactive Rebase: the commits, oldest first, and what happens to each.
pub(crate) struct RebaseModal {
    title: SharedString,
    steps: Vec<Step>,
    selected: usize,
    /// The message of the selected commit, while that is being reworded.
    editor: Option<Entity<Editor>>,
    problem: Option<&'static str>,
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
    on_confirm: Option<OnConfirm<Vec<Step>>>,
}

impl RebaseModal {
    /// `commits` are newest first.
    pub(crate) fn new(
        title: impl Into<SharedString>,
        commits: &[UnpushedCommit],
        on_confirm: impl FnOnce(Vec<Step>, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            title: title.into(),
            steps: vega_rewrite::picks(commits),
            selected: 0,
            editor: None,
            problem: None,
            focus_handle: cx.focus_handle(),
            scroll_handle: ScrollHandle::new(),
            on_confirm: Some(Box::new(on_confirm)),
        }
    }

    /// Takes over what was typed as the selected commit's new message.
    fn store_message(&mut self, cx: &App) {
        if let Some(editor) = &self.editor
            && let Some(step) = self.steps.get_mut(self.selected)
            && let Action::Reword(message) = &mut step.action
        {
            *message = editor.read(cx).text(cx);
        }
    }

    fn select(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.steps.get(ix).map(|step| step.action.clone()) else {
            return;
        };
        if ix != self.selected {
            self.store_message(cx);
            self.editor = None;
        }
        self.selected = ix;
        self.scroll_handle.scroll_to_item(ix);
        match action {
            Action::Reword(message) if self.editor.is_none() => {
                self.editor = Some(message_editor(&message, window, cx));
            }
            Action::Reword(_) => {}
            _ => self.editor = None,
        }
        if self.editor.is_none() {
            self.focus_handle.focus(window, cx);
        }
        cx.notify();
    }

    fn set_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self.selected;
        let Some(step) = self.steps.get_mut(ix) else {
            return;
        };
        let is_reword = matches!(action, Action::Reword(_));
        if is_reword && matches!(step.action, Action::Reword(_)) {
            return;
        }
        step.action = action;
        self.editor = None;
        self.problem = None;
        self.select(ix, window, cx);
        if is_reword && let Some(editor) = &self.editor {
            editor.focus_handle(cx).focus(window, cx);
        }
    }

    fn move_selected(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let (from, Some(to)) = (self.selected, self.selected.checked_add_signed(by)) else {
            return;
        };
        if to >= self.steps.len() {
            return;
        }
        self.store_message(cx);
        self.steps.swap(from, to);
        self.selected = to;
        self.problem = None;
        self.select(to, window, cx);
    }

    fn confirm(&mut self, _: &menu::Confirm, _: &mut Window, cx: &mut Context<Self>) {
        self.store_message(cx);
        self.problem = vega_rewrite::problem(&self.steps);
        if self.problem.is_some() {
            cx.notify();
            return;
        }
        if let Some(on_confirm) = self.on_confirm.take() {
            on_confirm(std::mem::take(&mut self.steps), cx);
        }
        cx.emit(DismissEvent);
    }

    fn render_step(&self, ix: usize, step: &Step, cx: &mut Context<Self>) -> impl IntoElement {
        let is_selected = ix == self.selected;
        let colors = cx.theme().colors();
        let (selected, hover) = (colors.element_selected, colors.element_hover);
        let (label, color) = match &step.action {
            Action::Pick => ("Pick", Color::Muted),
            Action::Reword(_) => ("Reword", Color::Info),
            Action::Squash => ("Squash", Color::Accent),
            Action::Fixup => ("Fixup", Color::Accent),
            Action::Drop => ("Drop", Color::Error),
        };
        let is_dropped = step.action == Action::Drop;
        let is_joined = matches!(step.action, Action::Squash | Action::Fixup);
        let subject = match &step.action {
            Action::Reword(message) => message
                .trim()
                .lines()
                .next()
                .unwrap_or_default()
                .to_string(),
            _ => step.commit.subject().to_string(),
        };
        let hash: String = step.commit.sha.chars().take(SHOWN_HASH).collect();
        h_flex()
            .id(("vega-rebase-step", ix))
            .w_full()
            .h(px(24.))
            .flex_none()
            .px_2()
            .gap_2()
            .overflow_hidden()
            .rounded_sm()
            .when(is_selected, |row| row.bg(selected))
            .when(!is_selected, |row| row.hover(move |style| style.bg(hover)))
            .child(
                div()
                    .flex_none()
                    .w(px(54.))
                    .child(Label::new(label).size(LabelSize::Small).color(color)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(is_joined, |subject| subject.pl_4())
                    .child(
                        Label::new(subject)
                            .when(is_dropped, |label| {
                                label.color(Color::Muted).strikethrough()
                            })
                            .truncate(),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .child(Label::new(hash).size(LabelSize::Small).color(Color::Muted)),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.select(ix, window, cx);
                if event.click_count() >= 2
                    && let Some(message) =
                        this.steps.get(ix).map(|step| step.commit.message.clone())
                {
                    this.set_action(Action::Reword(message), window, cx);
                }
            }))
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let step = self.steps.get(self.selected);
        let action = step.map(|step| &step.action);
        let message = step
            .map(|step| step.commit.message.clone())
            .unwrap_or_default();
        let actions = [
            ("Pick", Action::Pick, "Keep the commit"),
            (
                "Reword",
                Action::Reword(message),
                "Keep the commit with another message",
            ),
            (
                "Squash",
                Action::Squash,
                "Join the commit above, and add the message there",
            ),
            (
                "Fixup",
                Action::Fixup,
                "Join the commit above, whose message stays",
            ),
            ("Drop", Action::Drop, "Remove the commit"),
        ]
        .map(|(label, choice, tooltip)| {
            let is_chosen = action.is_some_and(|action| {
                std::mem::discriminant(action) == std::mem::discriminant(&choice)
            });
            Button::new(label, label)
                .label_size(LabelSize::Small)
                .toggle_state(is_chosen)
                .tooltip(Tooltip::text(tooltip))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_action(choice.clone(), window, cx)
                }))
        });
        h_flex()
            .w_full()
            .gap_1()
            .child(
                IconButton::new("vega-rebase-up", IconName::ArrowUp)
                    .icon_size(IconSize::Small)
                    .disabled(self.selected == 0)
                    .tooltip(Tooltip::text("Move Up"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.move_selected(-1, window, cx)),
                    ),
            )
            .child(
                IconButton::new("vega-rebase-down", IconName::ArrowDown)
                    .icon_size(IconSize::Small)
                    .disabled(self.selected + 1 >= self.steps.len())
                    .tooltip(Tooltip::text("Move Down"))
                    .on_click(cx.listener(|this, _, window, cx| this.move_selected(1, window, cx))),
            )
            .child(div().w_2())
            .children(actions)
    }
}

impl EventEmitter<DismissEvent> for RebaseModal {}
impl ModalView for RebaseModal {}

impl Focusable for RebaseModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RebaseModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The row shows the message as it is typed.
        self.store_message(cx);
        let rows: Vec<_> = self
            .steps
            .iter()
            .enumerate()
            .map(|(ix, step)| self.render_step(ix, step, cx).into_any_element())
            .collect();
        let toolbar = self.render_toolbar(cx).into_any_element();
        let hint = match self.problem {
            Some(problem) => Label::new(problem).color(Color::Error),
            None => Label::new("Oldest commit first. Nothing changes until you start.")
                .color(Color::Muted),
        };
        v_flex()
            .key_context("VegaInteractiveRebase")
            .track_focus(&self.focus_handle)
            .w(rems(44.))
            .elevation_3(cx)
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .on_action(cx.listener(|this, _: &menu::SelectNext, window, cx| {
                this.select(this.selected + 1, window, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::SelectPrevious, window, cx| {
                this.select(this.selected.saturating_sub(1), window, cx)
            }))
            .child(
                Modal::new("vega-interactive-rebase", None)
                    .header(ModalHeader::new().headline(self.title.clone()))
                    .section(
                        Section::new()
                            .child(toolbar)
                            .child(
                                div()
                                    .w_full()
                                    .child(
                                        v_flex()
                                            .id("vega-rebase-steps")
                                            .w_full()
                                            .max_h(px(300.))
                                            .overflow_y_scroll()
                                            .track_scroll(&self.scroll_handle)
                                            .children(rows),
                                    )
                                    .vertical_scrollbar_for(&self.scroll_handle, window, cx),
                            )
                            .children(self.editor.as_ref().map(|editor| message_box(editor, cx)))
                            .child(hint.size(LabelSize::Small)),
                    )
                    .footer(dialog::footer(
                        dialog::cancel_button("rebase-cancel", &self.focus_handle, cx)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                        dialog::primary_button(
                            "rebase-ok",
                            "Start Rebasing",
                            &self.focus_handle,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.confirm(&menu::Confirm, window, cx)
                        })),
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::TestAppContext;
    use settings::SettingsStore;

    use super::*;

    #[gpui::test]
    fn plans_a_rebase(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
        });
        let commits = ["c", "b", "a"].map(|sha| UnpushedCommit {
            sha: sha.into(),
            message: format!("add {sha}"),
        });
        let started = Rc::new(RefCell::new(None));
        let (modal, cx) = cx.add_window_view(|_, cx| {
            let started = started.clone();
            RebaseModal::new(
                "Rebase",
                &commits,
                move |steps, _| *started.borrow_mut() = Some(steps),
                cx,
            )
        });

        modal.update_in(cx, |modal, window, cx| {
            // The oldest commit comes first, and has nothing to join.
            assert_eq!(modal.steps[0].commit.sha, "a");
            modal.set_action(Action::Fixup, window, cx);
            modal.confirm(&menu::Confirm, window, cx);
            assert!(modal.problem.is_some());

            // What is typed stays with its commit, also when that moves.
            let message = modal.steps[0].commit.message.clone();
            modal.set_action(Action::Reword(message), window, cx);
            let editor = modal.editor.clone().unwrap();
            editor.update(cx, |editor, cx| editor.set_text("new a", window, cx));
            modal.move_selected(1, window, cx);
            modal.move_selected(-5, window, cx);
            assert_eq!(modal.selected, 1);
            modal.select(2, window, cx);
            assert!(modal.editor.is_none());
            modal.set_action(Action::Squash, window, cx);
            modal.select(1, window, cx);
            let editor = modal.editor.clone().unwrap();
            assert_eq!(editor.read(cx).text(cx), "new a");
            assert!(started.borrow().is_none());
        });
        cx.run_until_parked();
        modal.update_in(cx, |modal, window, cx| {
            modal.confirm(&menu::Confirm, window, cx)
        });
        let steps = started.borrow_mut().take().unwrap();
        let steps: Vec<(&str, &Action)> = steps
            .iter()
            .map(|step| (step.commit.sha.as_str(), &step.action))
            .collect();
        assert_eq!(
            steps,
            [
                ("b", &Action::Pick),
                ("a", &Action::Reword("new a".into())),
                ("c", &Action::Squash),
            ]
        );
    }
}
