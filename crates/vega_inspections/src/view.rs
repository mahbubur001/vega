//! The Inspect Project tab: problems in groups, each a click away.

use collections::HashSet;
use editor::Editor;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, Render, ScrollStrategy,
    SharedString, Task, UniformListScrollHandle, WeakEntity, Window, uniform_list,
};
use php_settings::{config_for_project, project_root};
use project::Project;
use ui::{ListItem, ListItemSpacing, prelude::*};
use workspace::{Item as WorkspaceItem, Workspace};

use crate::{
    InspectProject,
    inspect::{Group, Item, inspect},
};

const GROUPS: [Group; 4] = [Group::Error, Group::Warning, Group::Style, Group::Typo];

#[derive(Clone, Copy)]
enum Row {
    Group(Group, usize),
    Item(usize),
}

pub struct InspectionsView {
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
    pub(crate) items: Vec<Item>,
    seen: HashSet<(project::ProjectPath, u32, SharedString)>,
    pub(crate) failures: Vec<SharedString>,
    collapsed: HashSet<Group>,
    rows: Vec<Row>,
    selected: Option<usize>,
    /// What it is doing, while it runs.
    pub(crate) progress: Option<SharedString>,
    scroll_handle: UniformListScrollHandle,
    task: Task<()>,
}

pub(crate) fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, _, _| {
        workspace.register_action(|workspace, _: &InspectProject, window, cx| {
            if let Some(view) = workspace.item_of_type::<InspectionsView>(cx) {
                workspace.activate_item(&view, true, true, window, cx);
                view.update(cx, |view, cx| view.run(cx));
                return;
            }
            let project = workspace.project().clone();
            let handle = workspace.weak_handle();
            let view = cx.new(|cx| {
                let mut view = InspectionsView::new(project, handle, cx);
                view.run(cx);
                view
            });
            workspace.add_item_to_active_pane(Box::new(view), None, true, window, cx);
        });
    })
    .detach();
}

impl InspectionsView {
    fn new(
        project: Entity<Project>,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            project,
            workspace,
            focus_handle: cx.focus_handle(),
            items: Vec::new(),
            seen: HashSet::default(),
            failures: Vec::new(),
            // There are many, and none of them breaks anything.
            collapsed: HashSet::from_iter([Group::Style, Group::Typo]),
            rows: Vec::new(),
            selected: None,
            progress: None,
            scroll_handle: UniformListScrollHandle::new(),
            task: Task::ready(()),
        }
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        self.items.clear();
        self.seen.clear();
        self.failures.clear();
        self.selected = None;
        self.rebuild_rows();
        let root = project_root(&self.project, cx).filter(|_| self.project.read(cx).is_local());
        let Some(root) = root else {
            self.add_failure("Open a project folder on this computer first.".into(), cx);
            return;
        };
        self.set_progress("Starting…".into(), cx);
        let project = self.project.clone();
        self.task = cx.spawn(async move |this, cx| {
            // The first call only starts loading them.
            cx.update(|cx| config_for_project(&project, cx));
            cx.background_executor()
                .timer(std::time::Duration::from_millis(100))
                .await;
            let config = cx.update(|cx| config_for_project(&project, cx));
            let result = inspect(this.clone(), project, root, config, cx).await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.add_failure(error.to_string(), cx);
                }
                this.progress = None;
                cx.notify();
            })
            .ok();
        });
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.task = Task::ready(());
        self.progress = None;
        self.add_failure("Stopped before all files were checked.".into(), cx);
    }

    pub(crate) fn set_progress(&mut self, text: String, cx: &mut Context<Self>) {
        self.progress = Some(text.into());
        cx.notify();
    }

    pub(crate) fn add_failure(&mut self, text: String, cx: &mut Context<Self>) {
        self.failures.push(text.into());
        cx.notify();
    }

    pub(crate) fn add(&mut self, items: Vec<Item>, cx: &mut Context<Self>) {
        let count = self.items.len();
        for item in items {
            let key = (item.path.clone(), item.point.row, item.message.clone());
            if self.seen.insert(key) {
                self.items.push(item);
            }
        }
        if self.items.len() != count {
            self.rebuild_rows();
            cx.notify();
        }
    }

    fn rebuild_rows(&mut self) {
        // Rows move while results come in; the choice stays on its problem.
        let chosen = self.selected.and_then(|ix| match self.rows.get(ix) {
            Some(Row::Item(item)) => Some(*item),
            _ => None,
        });
        let mut rows = Vec::new();
        for group in GROUPS {
            let mut items: Vec<usize> = (0..self.items.len())
                .filter(|ix| self.items[*ix].group == group)
                .collect();
            if items.is_empty() {
                continue;
            }
            rows.push(Row::Group(group, items.len()));
            if !self.collapsed.contains(&group) {
                items.sort_by(|a, b| {
                    let (a, b) = (&self.items[*a], &self.items[*b]);
                    (&a.path, a.point).cmp(&(&b.path, b.point))
                });
                rows.extend(items.into_iter().map(Row::Item));
            }
        }
        self.rows = rows;
        if let Some(chosen) = chosen {
            self.selected = self
                .rows
                .iter()
                .position(|row| matches!(row, Row::Item(item) if *item == chosen));
        }
    }

    fn open_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(ix);
        match self.rows.get(ix).copied() {
            Some(Row::Group(group, _)) => {
                if !self.collapsed.remove(&group) {
                    self.collapsed.insert(group);
                }
                self.rebuild_rows();
            }
            Some(Row::Item(item)) => {
                let item = &self.items[item];
                let (path, point) = (item.path.clone(), item.point);
                let Some(workspace) = self.workspace.upgrade() else {
                    return;
                };
                let open = workspace.update(cx, |workspace, cx| {
                    workspace.open_path(path, None, true, window, cx)
                });
                cx.spawn_in(window, async move |_, cx| {
                    if let Some(editor) = open.await?.downcast::<Editor>() {
                        editor.update_in(cx, |editor, window, cx| {
                            editor.go_to_singleton_buffer_point(point, window, cx);
                        })?;
                    }
                    anyhow::Ok(())
                })
                .detach_and_log_err(cx);
            }
            None => {}
        }
        cx.notify();
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.rows.len() {
            self.selected = Some(ix);
            self.scroll_handle
                .scroll_to_item(ix, ScrollStrategy::Center);
            cx.notify();
        }
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(ix).copied() else {
            return div().into_any_element();
        };
        let list_item = ListItem::new(("inspection", ix))
            .toggle_state(self.selected == Some(ix))
            .spacing(ListItemSpacing::Dense);
        match row {
            Row::Group(group, count) => {
                let icon = if self.collapsed.contains(&group) {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                };
                let name = match group {
                    Group::Error => "Errors",
                    Group::Warning => "Warnings",
                    Group::Style => "Code style",
                    Group::Typo => "Typos",
                };
                list_item
                    .start_slot(Icon::new(icon).size(IconSize::Small).color(Color::Muted))
                    .child(
                        h_flex().gap_2().child(Label::new(name)).child(
                            Label::new(count.to_string())
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        ),
                    )
            }
            Row::Item(item) => {
                let item = &self.items[item];
                let (icon, color) = match item.group {
                    Group::Error => (IconName::XCircle, Color::Error),
                    Group::Warning => (IconName::Warning, Color::Warning),
                    Group::Style => (IconName::Info, Color::Muted),
                    Group::Typo => (IconName::Info, Color::Success),
                };
                let place = format!("{}:{}", item.path.path.as_unix_str(), item.point.row + 1);
                list_item
                    .indent_level(1)
                    .indent_step_size(px(16.))
                    .start_slot(Icon::new(icon).size(IconSize::Small).color(color))
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_2()
                            .child(
                                Label::new(item.message.replace('\n', " "))
                                    .size(LabelSize::Small)
                                    .truncate(),
                            )
                            .child(
                                Label::new(place)
                                    .size(LabelSize::Small)
                                    .color(Color::Muted)
                                    .truncate(),
                            ),
                    )
            }
        }
        .on_click(cx.listener(move |this, _, window, cx| this.open_row(ix, window, cx)))
        .into_any_element()
    }

    fn summary(&self) -> SharedString {
        if let Some(progress) = &self.progress {
            return progress.clone();
        }
        match self.items.len() {
            0 if self.failures.is_empty() => "No problems found".into(),
            1 => "1 problem".into(),
            count => format!("{count} problems").into(),
        }
    }
}

impl EventEmitter<()> for InspectionsView {}

impl Focusable for InspectionsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl WorkspaceItem for InspectionsView {
    type Event = ();

    fn tab_content_text(&self, _: usize, _: &App) -> SharedString {
        "Inspect Project".into()
    }

    fn tab_icon(&self, _: &Window, _: &App) -> Option<Icon> {
        Some(Icon::new(IconName::Warning).color(Color::Muted))
    }
}

impl Render for InspectionsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = if self.progress.is_some() {
            Button::new("stop-inspection", "Stop")
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            Button::new("run-inspection", "Run Again")
                .on_click(cx.listener(|this, _, _, cx| this.run(cx)))
        };
        v_flex()
            .size_full()
            .key_context("InspectionsView")
            .track_focus(&self.focus_handle)
            .bg(cx.theme().colors().editor_background)
            .on_action(cx.listener(|this, _: &menu::SelectNext, _, cx| {
                this.select(this.selected.map_or(0, |ix| ix + 1), cx)
            }))
            .on_action(cx.listener(|this, _: &menu::SelectPrevious, _, cx| {
                this.select(this.selected.map_or(0, |ix| ix.saturating_sub(1)), cx)
            }))
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| {
                if let Some(ix) = this.selected {
                    this.open_row(ix, window, cx)
                }
            }))
            .child(
                h_flex()
                    .px_3()
                    .py_1()
                    .gap_2()
                    .border_b_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(
                        div().flex_1().min_w_0().child(
                            Label::new(self.summary())
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        ),
                    )
                    .child(button.label_size(LabelSize::Small)),
            )
            .children(self.failures.iter().map(|failure| {
                h_flex()
                    .px_3()
                    .py_1()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Warning)
                            .size(IconSize::Small)
                            .color(Color::Warning),
                    )
                    .child(Label::new(failure.clone()).size(LabelSize::Small))
            }))
            .child(
                uniform_list(
                    "inspections",
                    self.rows.len(),
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        range.map(|ix| this.render_row(ix, cx)).collect()
                    }),
                )
                .flex_1()
                .size_full()
                .track_scroll(&self.scroll_handle),
            )
    }
}
