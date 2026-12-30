//! Asks what the refactoring needs and lists every change it would make.

use std::{ops::Range, sync::Arc, time::Duration};

use editor::Editor;
use gpui::{
    App, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Render, Task,
    UniformListScrollHandle, WeakEntity, Window, uniform_list,
};
use php_refactor::Plan;
use project::{Project, ProjectPath, WorktreeId};
use ui::{Modal, ModalHeader, Section, prelude::*};
use ui_input::InputField;
use util::rel_path::RelPath;
use vega_dialog::dialog::{cancel_button, footer, primary_button};
use workspace::{ModalView, Workspace};

use crate::{
    files::{make_changes, read_files},
    kinds::{ProjectFiles, Refactoring},
};

const TYPING: Duration = Duration::from_millis(250);
const LINE_LEN: usize = 160;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Row {
    File(SharedString, usize),
    Old(SharedString),
    New(SharedString),
    /// A place that stands in the way.
    Blocker(SharedString),
}

pub(crate) enum State {
    Reading,
    Working,
    Ready(Arc<Plan>),
    Problem(SharedString),
    Applying,
}

pub struct RefactorDialog {
    refactoring: Arc<dyn Refactoring>,
    project: Entity<Project>,
    worktree_id: WorktreeId,
    workspace: WeakEntity<Workspace>,
    pub(crate) inputs: Vec<Entity<InputField>>,
    files: Option<Arc<ProjectFiles>>,
    pub(crate) state: State,
    pub(crate) rows: Vec<Row>,
    focus_handle: FocusHandle,
    scroll_handle: UniformListScrollHandle,
    task: Task<()>,
}

impl RefactorDialog {
    pub fn new(
        refactoring: Arc<dyn Refactoring>,
        project: Entity<Project>,
        worktree_id: WorktreeId,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut inputs = Vec::new();
        for field in refactoring.fields() {
            let input = cx.new(|cx| {
                let input = InputField::new(window, cx, field.label).label(field.label);
                input.set_text(&field.initial, window, cx);
                input
            });
            let editor = input.read(cx).editor().clone();
            let this = cx.weak_entity();
            editor
                .subscribe(
                    Box::new(move |event, _, cx| {
                        if matches!(event, ui_input::ErasedEditorEvent::BufferEdited) {
                            this.update(cx, |this, cx| this.make_plan(TYPING, cx)).ok();
                        }
                    }),
                    window,
                    cx,
                )
                .detach();
            inputs.push(input);
        }
        let read = cx.spawn({
            let project = project.clone();
            async move |this, cx| {
                let files = read_files(&project, worktree_id, cx).await;
                this.update(cx, |this: &mut Self, cx| match files {
                    Ok(files) => {
                        this.files = Some(Arc::new(files));
                        this.make_plan(Duration::ZERO, cx);
                    }
                    Err(error) => {
                        this.state = State::Problem(error.to_string().into());
                        cx.notify();
                    }
                })
                .ok();
            }
        });
        // Typing would replace `task`.
        read.detach();
        Self {
            refactoring,
            project,
            worktree_id,
            workspace,
            inputs,
            files: None,
            state: State::Reading,
            rows: Vec::new(),
            focus_handle: cx.focus_handle(),
            scroll_handle: UniformListScrollHandle::new(),
            task: Task::ready(()),
        }
    }

    fn make_plan(&mut self, wait: Duration, cx: &mut Context<Self>) {
        let Some(files) = self.files.clone() else {
            return;
        };
        if matches!(self.state, State::Applying) {
            return;
        }
        self.state = State::Working;
        cx.notify();
        let refactoring = self.refactoring.clone();
        let values: Vec<String> = self
            .inputs
            .iter()
            .map(|input| input.read(cx).text(cx))
            .collect();
        self.task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let result = cx
                .background_executor()
                .spawn(async move {
                    let plan = refactoring.plan(&files, &values)?;
                    let rows = rows(&files, &plan);
                    anyhow::Ok((plan, rows))
                })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok((plan, rows)) => {
                        this.state = State::Ready(Arc::new(plan));
                        this.rows = rows;
                    }
                    Err(error) => {
                        this.state = State::Problem(error.to_string().into());
                        this.rows.clear();
                    }
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn confirm(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        let State::Ready(plan) = &self.state else {
            return;
        };
        if !plan.blockers.is_empty() {
            return;
        }
        let (plan, Some(files)) = (plan.clone(), self.files.clone()) else {
            return;
        };
        self.state = State::Applying;
        cx.notify();
        let (project, worktree_id) = (self.project.clone(), self.worktree_id);
        let workspace = self.workspace.clone();
        self.task = cx.spawn_in(window, async move |this, cx| {
            let result = make_changes(&project, worktree_id, &files, &plan, cx).await;
            if let Err(error) = result {
                this.update(cx, |this, cx| {
                    this.state = State::Problem(format!("{error:#}").into());
                    this.rows.clear();
                    cx.notify();
                })
                .ok();
                return;
            }
            // An editor of the old file follows it; this is for one that had none.
            if let Some((_, to)) = &plan.moved_file
                && let Ok(path) = RelPath::from_unix_str(to)
            {
                let path = ProjectPath {
                    worktree_id,
                    path: path.into(),
                };
                workspace
                    .update_in(cx, |workspace, window, cx| {
                        let is_open = workspace.items_of_type::<Editor>(cx).any(|editor| {
                            workspace::ItemHandle::project_path(&editor, cx).as_ref() == Some(&path)
                        });
                        if !is_open {
                            workspace
                                .open_path(path, None, true, window, cx)
                                .detach_and_log_err(cx);
                        }
                    })
                    .ok();
            }
            this.update(cx, |_, cx| cx.emit(DismissEvent)).ok();
        });
    }

    fn status(&self) -> (SharedString, Color) {
        match &self.state {
            State::Reading => ("Reading the project…".into(), Color::Muted),
            State::Working => ("Looking for uses…".into(), Color::Muted),
            State::Applying => ("Changing files…".into(), Color::Muted),
            State::Problem(problem) => (problem.clone(), Color::Error),
            State::Ready(plan) if !plan.blockers.is_empty() => {
                let text = match plan.blockers.len() {
                    1 => "This place stands in the way, so nothing can change yet:".to_string(),
                    count => {
                        format!("These {count} places stand in the way, so nothing can change yet:")
                    }
                };
                (text.into(), Color::Error)
            }
            State::Ready(plan) if plan.changes.is_empty() && plan.deleted_file.is_some() => {
                ("The file goes to the Trash".into(), Color::Muted)
            }
            State::Ready(plan) => {
                let places: usize = plan.changes.iter().map(|change| change.edits.len()).sum();
                let files = plan.changes.len();
                let text = format!(
                    "{places} {} in {files} {}",
                    if places == 1 { "change" } else { "changes" },
                    if files == 1 { "file" } else { "files" },
                );
                (text.into(), Color::Muted)
            }
        }
    }

    fn render_rows(&self, range: Range<usize>, cx: &App) -> Vec<AnyElement> {
        range
            .filter_map(|ix| self.rows.get(ix))
            .map(|row| {
                let line = h_flex().w_full().h_5().px_2().overflow_hidden();
                match row {
                    Row::File(path, count) => line
                        .gap_2()
                        .child(Label::new(path.clone()).size(LabelSize::Small).truncate())
                        .child(
                            Label::new(count.to_string())
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        ),
                    Row::Blocker(text) => line.child(code(text.to_string(), cx)),
                    Row::Old(text) => line
                        .bg(cx.theme().status().deleted_background)
                        .child(code(format!("- {text}"), cx)),
                    Row::New(text) => line
                        .bg(cx.theme().status().created_background)
                        .child(code(format!("+ {text}"), cx)),
                }
                .into_any_element()
            })
            .collect()
    }
}

fn code(text: String, cx: &App) -> Label {
    Label::new(text)
        .size(LabelSize::Small)
        .inline_code(cx)
        .truncate()
}

/// Each file with its changed lines, before and after.
fn rows(project: &ProjectFiles, plan: &Plan) -> Vec<Row> {
    let mut rows = Vec::new();
    if !plan.blockers.is_empty() {
        return plan
            .blockers
            .iter()
            .map(|spot| {
                let text: String = spot.text.chars().take(LINE_LEN).collect();
                Row::Blocker(format!("{}:{}  {text}", spot.path, spot.line).into())
            })
            .collect();
    }
    if let Some(path) = &plan.deleted_file {
        rows.push(Row::File("File".into(), 1));
        rows.push(Row::Old(path.clone().into()));
    }
    if let Some((from, to)) = &plan.moved_file {
        rows.push(Row::File("File".into(), 1));
        rows.push(Row::Old(from.clone().into()));
        rows.push(Row::New(to.clone().into()));
    }
    let shown = |text: &str| -> SharedString {
        let line: String = text.trim().chars().take(LINE_LEN).collect();
        line.replace('\t', " ").into()
    };
    for change in &plan.changes {
        let Some(file) = project.files.iter().find(|file| file.path == change.path) else {
            continue;
        };
        rows.push(Row::File(change.path.clone().into(), change.edits.len()));
        let text = &file.text;
        let mut edits = change.edits.iter().peekable();
        while let Some(first) = edits.next() {
            // All edits of the same lines together.
            let start = text[..first.range.start].rfind('\n').map_or(0, |at| at + 1);
            let line_end = |at: usize| text[at..].find('\n').map_or(text.len(), |found| at + found);
            let mut end = line_end(first.range.end);
            let mut group = vec![first];
            while let Some(next) = edits.next_if(|next| next.range.start <= end) {
                end = line_end(next.range.end);
                group.push(next);
            }
            let mut new = String::new();
            let mut at = start;
            for edit in group {
                new.push_str(&text[at..edit.range.start]);
                new.push_str(&edit.new);
                at = edit.range.end;
            }
            new.push_str(&text[at..end]);
            let old: Vec<&str> = text[start..end].lines().collect();
            let new: Vec<&str> = new.lines().collect();
            // Lines that stay needn't be shown twice.
            let is_kept =
                |line: &str, others: &[&str]| line.trim().is_empty() || others.contains(&line);
            rows.extend(
                old.iter()
                    .filter(|line| !is_kept(line, &new))
                    .map(|line| Row::Old(shown(line))),
            );
            rows.extend(
                new.iter()
                    .filter(|line| !is_kept(line, &old))
                    .map(|line| Row::New(shown(line))),
            );
        }
    }
    rows
}

impl Focusable for RefactorDialog {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.inputs.first() {
            Some(input) => input.focus_handle(cx),
            None => self.focus_handle.clone(),
        }
    }
}

impl EventEmitter<DismissEvent> for RefactorDialog {}
impl ModalView for RefactorDialog {}

impl Render for RefactorDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus_handle(cx);
        let (status, color) = self.status();
        let warnings = match &self.state {
            State::Ready(plan) => plan.warnings.clone(),
            _ => Vec::new(),
        };
        v_flex()
            .key_context("VegaRefactor")
            .track_focus(&self.focus_handle)
            .w(rems(48.))
            .elevation_3(cx)
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .child(
                Modal::new("vega-refactor", None)
                    .header(ModalHeader::new().headline(self.refactoring.title()))
                    .section(
                        Section::new().child(
                            v_flex()
                                .w_full()
                                .min_w_0()
                                .gap_3()
                                .children(self.inputs.iter().cloned())
                                .child(Label::new(status).size(LabelSize::Small).color(color))
                                .children(warnings.into_iter().take(6).map(|warning| {
                                    h_flex()
                                        .items_start()
                                        .gap_2()
                                        .child(
                                            Icon::new(IconName::Warning)
                                                .size(IconSize::Small)
                                                .color(Color::Warning),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .child(Label::new(warning).size(LabelSize::Small)),
                                        )
                                }))
                                .child(
                                    div()
                                        .w_full()
                                        .h(rems(18.))
                                        .overflow_hidden()
                                        .border_1()
                                        .border_color(cx.theme().colors().border)
                                        .rounded_sm()
                                        .bg(cx.theme().colors().editor_background)
                                        .child(
                                            uniform_list(
                                                "refactor-changes",
                                                self.rows.len(),
                                                cx.processor(|this, range, _, cx| {
                                                    this.render_rows(range, cx)
                                                }),
                                            )
                                            .size_full()
                                            .track_scroll(&self.scroll_handle),
                                        ),
                                ),
                        ),
                    )
                    .footer(footer(
                        cancel_button("refactor-cancel", &focus, cx)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                        // Pressing it does nothing until there is a plan.
                        primary_button("refactor-ok", "Refactor", &focus, cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.confirm(&menu::Confirm, window, cx)
                            }),
                        ),
                    )),
            )
    }
}
