//! VEGA: the question before a push, like PhpStorm's Push dialog: the commits
//! it would send, the files of the selected one, and the tags on them.

use futures::channel::oneshot;
use gpui::{App, DismissEvent, EventEmitter, FocusHandle, Focusable, Render, ScrollHandle, Window};
use ui::{Checkbox, Modal, ModalHeader, Section, ToggleState, WithScrollbar as _, prelude::*};
use vega_dialog::dialog;
use workspace::ModalView;

use crate::vega_git_commands::{ChangedFile, Outgoing};

/// Files shown of one commit.
const SHOWN_FILES: usize = 200;

pub(crate) struct PushModal {
    title: SharedString,
    outgoing: Outgoing,
    is_force: bool,
    selected: usize,
    with_tags: bool,
    focus_handle: FocusHandle,
    commits_scroll: ScrollHandle,
    files_scroll: ScrollHandle,
    answer: Option<oneshot::Sender<Vec<String>>>,
}

impl PushModal {
    /// `answer` gets the tags to push as well. It is dropped on Cancel.
    pub(crate) fn new(
        branch: &str,
        outgoing: Outgoing,
        is_force: bool,
        answer: oneshot::Sender<Vec<String>>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            title: push_title(branch, &outgoing, is_force).into(),
            outgoing,
            is_force,
            selected: 0,
            with_tags: false,
            focus_handle: cx.focus_handle(),
            commits_scroll: ScrollHandle::new(),
            files_scroll: ScrollHandle::new(),
            answer: Some(answer),
        }
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.outgoing.commits.len() && ix != self.selected {
            self.selected = ix;
            self.commits_scroll.scroll_to_item(ix);
            self.files_scroll = ScrollHandle::new();
            cx.notify();
        }
    }

    fn confirm(&mut self, _: &menu::Confirm, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(answer) = self.answer.take() {
            let tags = if self.with_tags {
                std::mem::take(&mut self.outgoing.tags)
            } else {
                Vec::new()
            };
            // Nobody waits any more when the window's panel is gone.
            answer.send(tags).ok();
        }
        cx.emit(DismissEvent);
    }

    fn render_commits(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let colors = cx.theme().colors();
        let (selected, hover) = (colors.element_selected, colors.element_hover);
        let mut rows: Vec<AnyElement> = self
            .outgoing
            .commits
            .iter()
            .enumerate()
            .map(|(ix, commit)| {
                let is_selected = ix == self.selected;
                h_flex()
                    .id(("vega-push-commit", ix))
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
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(commit.subject.clone()).truncate()),
                    )
                    .child(
                        div().flex_none().child(
                            Label::new(commit.hash.clone())
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.select(ix, cx)))
                    .into_any_element()
            })
            .collect();
        let hidden = self.outgoing.count.saturating_sub(rows.len());
        if hidden > 0 {
            rows.push(more(hidden));
        }
        rows
    }

    fn render_files(&self) -> Vec<AnyElement> {
        let files = self
            .outgoing
            .commits
            .get(self.selected)
            .map(|commit| commit.files.as_slice())
            .unwrap_or_default();
        if files.is_empty() {
            return vec![
                div()
                    .px_2()
                    .child(Label::new("No files changed").color(Color::Muted))
                    .into_any_element(),
            ];
        }
        let mut rows: Vec<AnyElement> = files.iter().take(SHOWN_FILES).map(render_file).collect();
        if files.len() > SHOWN_FILES {
            rows.push(more(files.len() - SHOWN_FILES));
        }
        rows
    }
}

fn more(count: usize) -> AnyElement {
    div()
        .px_2()
        .child(
            Label::new(format!("…and {count} more"))
                .size(LabelSize::Small)
                .color(Color::Muted),
        )
        .into_any_element()
}

fn render_file(file: &ChangedFile) -> AnyElement {
    let color = match file.status {
        'A' => Color::Created,
        'D' => Color::Deleted,
        _ => Color::Modified,
    };
    let (folder, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
    h_flex()
        .w_full()
        .h(px(22.))
        .flex_none()
        .px_2()
        .gap_2()
        .overflow_hidden()
        .child(
            div()
                .flex_none()
                .child(Label::new(name.to_string()).color(color)),
        )
        .child(
            div().flex_1().min_w_0().child(
                Label::new(folder.to_string())
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .truncate(),
            ),
        )
        .into_any_element()
}

fn push_title(branch: &str, outgoing: &Outgoing, is_force: bool) -> String {
    let count = match outgoing.count {
        1 => "1 Commit".to_string(),
        count => format!("{count} Commits"),
    };
    let target = match &outgoing.upstream {
        Some(upstream) => format!("to {upstream}"),
        None => format!("as the New Remote Branch {branch}"),
    };
    let push = if is_force { "Force Push" } else { "Push" };
    format!("{push} {count} {target}")
}

fn tags_label(tags: &[String]) -> String {
    match tags {
        [tag] => format!("Push the tag {tag}"),
        tags if tags.len() <= 3 => format!("Push the tags {}", tags.join(", ")),
        tags => format!("Push the {} tags on these commits", tags.len()),
    }
}

impl EventEmitter<DismissEvent> for PushModal {}
impl ModalView for PushModal {}

impl Focusable for PushModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PushModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let commits = self.render_commits(cx);
        let files = self.render_files();
        let border = cx.theme().colors().border_variant;
        let button = if self.is_force { "Force Push" } else { "Push" };
        v_flex()
            .key_context("VegaPush")
            .track_focus(&self.focus_handle)
            .w(rems(44.))
            .elevation_3(cx)
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .on_action(
                cx.listener(|this, _: &menu::SelectNext, _, cx| this.select(this.selected + 1, cx)),
            )
            .on_action(cx.listener(|this, _: &menu::SelectPrevious, _, cx| {
                this.select(this.selected.saturating_sub(1), cx)
            }))
            .child(
                Modal::new("vega-push", None)
                    .header(ModalHeader::new().headline(self.title.clone()))
                    .section(
                        Section::new()
                            .child(
                                div()
                                    .w_full()
                                    .child(
                                        v_flex()
                                            .id("vega-push-commits")
                                            .w_full()
                                            .max_h(px(200.))
                                            .overflow_y_scroll()
                                            .track_scroll(&self.commits_scroll)
                                            .children(commits),
                                    )
                                    .vertical_scrollbar_for(&self.commits_scroll, window, cx),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .pt_2()
                                    .border_t_1()
                                    .border_color(border)
                                    .child(
                                        v_flex()
                                            .id("vega-push-files")
                                            .w_full()
                                            .h(px(150.))
                                            .overflow_y_scroll()
                                            .track_scroll(&self.files_scroll)
                                            .children(files),
                                    )
                                    .vertical_scrollbar_for(&self.files_scroll, window, cx),
                            )
                            .when(!self.outgoing.tags.is_empty(), |section| {
                                section.child(
                                    Checkbox::new(
                                        "vega-push-tags",
                                        ToggleState::from(self.with_tags),
                                    )
                                    .label(tags_label(&self.outgoing.tags))
                                    .on_click(cx.listener(
                                        |this, state: &ToggleState, _, cx| {
                                            this.with_tags = *state == ToggleState::Selected;
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    )
                    .footer(dialog::footer(
                        dialog::cancel_button("push-cancel", &self.focus_handle, cx)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                        dialog::primary_button("push-ok", button, &self.focus_handle, cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.confirm(&menu::Confirm, window, cx)
                            }),
                        ),
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use settings::SettingsStore;

    use super::*;
    use crate::vega_git_commands::OutgoingCommit;

    fn outgoing(upstream: Option<&str>, count: usize) -> Outgoing {
        let commit = OutgoingCommit {
            hash: "abc".into(),
            subject: "Fix".into(),
            files: vec![ChangedFile {
                status: 'M',
                path: "src/a.rs".into(),
            }],
        };
        Outgoing {
            upstream: upstream.map(str::to_string),
            count,
            commits: vec![commit; count.min(2)],
            tags: vec!["v1".into()],
        }
    }

    #[test]
    fn names_the_target() {
        assert_eq!(
            push_title("main", &outgoing(Some("origin/main"), 1), false),
            "Push 1 Commit to origin/main"
        );
        assert_eq!(
            push_title("topic", &outgoing(None, 12), true),
            "Force Push 12 Commits as the New Remote Branch topic"
        );
        let tags = ["a", "b", "c", "d"].map(str::to_string);
        assert_eq!(tags_label(&tags[..1]), "Push the tag a");
        assert_eq!(tags_label(&tags[..2]), "Push the tags a, b");
        assert_eq!(tags_label(&tags), "Push the 4 tags on these commits");
    }

    #[gpui::test]
    async fn answers_with_the_tags_to_push(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
        });
        for (with_tags, expected) in [(false, vec![]), (true, vec!["v1".to_string()])] {
            let (sender, receiver) = oneshot::channel();
            let (modal, cx) = cx.add_window_view(|_, cx| {
                PushModal::new("main", outgoing(None, 3), false, sender, cx)
            });
            modal.update_in(cx, |modal, window, cx| {
                modal.select(1, cx);
                modal.select(9, cx);
                assert_eq!(modal.selected, 1);
                modal.with_tags = with_tags;
                modal.confirm(&menu::Confirm, window, cx);
            });
            assert_eq!(receiver.await, Ok(expected));
        }
    }
}
