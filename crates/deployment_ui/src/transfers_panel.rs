//! File Transfer (PhpStorm's tool window of the same name): the deployment log
//! with a tab per server, "[date] Upload file '…' to '…'" lines, Retry after
//! failures and Cancel while transfers run (their progress is in the status bar).

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use db::kvp::KeyValueStore;
use deployment::engine::Engine;
use deployment::prompt::Level;
use deployment::queue::{TaskInfo, TaskKind, TaskStatus};
use gpui::{
    Action, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Pixels, Render,
    Subscription, UniformListScrollHandle, WeakEntity, Window, px, uniform_list,
};
use gpui_tokio::Tokio;
use time::{OffsetDateTime, UtcOffset};
use ui::{Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::Workspace;
use workspace::dock::{DockPosition, Panel, PanelEvent};
use zed_actions::deployment::ToggleFileTransfers;

use crate::store::DeploymentStore;

const DOCK_POSITION_KEY: &str = "vega_file_transfers_dock_position";

pub struct TransfersPanel {
    store: Entity<DeploymentStore>,
    _workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
    position: DockPosition,
    /// The server tab shown (PhpStorm has one per server); None = the first.
    selected_server: Option<String>,
    local_offset: UtcOffset,
    scroll_handle: UniformListScrollHandle,
    _subscription: Subscription,
}

impl TransfersPanel {
    pub(crate) fn new(
        store: Entity<DeploymentStore>,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(&store, |_, _, cx| cx.notify());
        let position = KeyValueStore::global(cx)
            .read_kvp(DOCK_POSITION_KEY)
            .log_err()
            .flatten()
            .and_then(|value| match value.as_str() {
                "left" => Some(DockPosition::Left),
                "right" => Some(DockPosition::Right),
                "bottom" => Some(DockPosition::Bottom),
                _ => None,
            })
            .unwrap_or(DockPosition::Bottom);
        Self {
            store,
            _workspace: workspace,
            focus_handle: cx.focus_handle(),
            position,
            selected_server: None,
            local_offset: UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC),
            scroll_handle: UniformListScrollHandle::new(),
            _subscription: subscription,
        }
    }

    fn tasks(&self, cx: &App) -> Vec<(Arc<Engine>, TaskInfo)> {
        self.store.read(cx).tasks()
    }

    /// Runs a failed upload or download again.
    fn retry(&mut self, engine: Arc<Engine>, task: TaskInfo, cx: &mut Context<Self>) {
        Tokio::spawn(cx, async move { retry_task(engine, task).await }).detach();
    }

    fn retry_all_failed(&mut self, cx: &mut Context<Self>) {
        for (engine, task) in self.tasks(cx) {
            if can_retry(&task) {
                self.retry(engine, task, cx);
            }
        }
    }

    /// Servers with log lines, in the order they first appeared: one tab each.
    fn servers(&self, cx: &App) -> Vec<String> {
        let mut servers: Vec<String> = Vec::new();
        for line in self.store.read(cx).log() {
            if let Some(server) = &line.server
                && !servers.contains(server)
            {
                servers.push(server.clone());
            }
        }
        servers
    }

    fn current_server(&self, cx: &App) -> Option<String> {
        let servers = self.servers(cx);
        self.selected_server
            .clone()
            .filter(|server| servers.contains(server))
            .or_else(|| servers.last().cloned())
    }

    /// Indices of the log lines shown for the current tab.
    fn visible_lines(&self, cx: &App) -> Vec<usize> {
        let current = self.current_server(cx);
        self.store
            .read(cx)
            .log()
            .iter()
            .enumerate()
            .filter(|(_, line)| line.server.is_none() || line.server == current)
            .map(|(index, _)| index)
            .collect()
    }

    /// PhpStorm's header: "File Transfer" and a tab per server.
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tasks = self.tasks(cx);
        let active = tasks
            .iter()
            .filter(|(_, task)| task.status.is_active())
            .count();
        let current = self.current_server(cx);
        let colors = cx.theme().colors();
        let tab_bg = colors.element_selected;
        let tab_border = colors.border_variant;
        h_flex()
            .px_2()
            .py_1()
            .gap_2()
            .child(
                Label::new("File Transfer")
                    .size(LabelSize::Small)
                    .weight(gpui::FontWeight::SEMIBOLD),
            )
            .children(self.servers(cx).into_iter().map(|server| {
                let selected = current.as_deref() == Some(server.as_str());
                let id = SharedString::from(format!("transfer-tab-{server}"));
                div()
                    .id(id)
                    .cursor_pointer()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .border_1()
                    .border_color(if selected {
                        tab_border
                    } else {
                        gpui::transparent_black()
                    })
                    .when(selected, |tab| tab.bg(tab_bg))
                    .child(Label::new(server.clone()).size(LabelSize::Small))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_server = Some(server.clone());
                        cx.notify();
                    }))
            }))
            .child(div().flex_1())
            .when(active > 0, |row| {
                row.child(
                    IconButton::new("cancel-all", IconName::Stop)
                        .icon_size(IconSize::Small)
                        .icon_color(Color::Error)
                        .tooltip(Tooltip::text("Cancel All Transfers"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            for engine in this.store.read(cx).engines() {
                                engine.cancel(None);
                            }
                        })),
                )
            })
            .child(
                IconButton::new("clear-transfers", IconName::Trash)
                    .icon_size(IconSize::Small)
                    .tooltip(Tooltip::text("Clear All"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |store, cx| store.clear_log(cx));
                    })),
            )
    }

    /// PhpStorm's log lines: "[27/12/26, 12:26 PM] Upload to Production".
    fn render_log(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let visible = self.visible_lines(cx);
        let store = self.store.read(cx);
        let log = store.log();
        let now = OffsetDateTime::now_utc();
        range
            .filter_map(|row| {
                let line = log.get(*visible.get(row)?)?;
                let color = match line.level {
                    Level::Error => Color::Error,
                    Level::Warning => Color::Warning,
                    Level::Info => Color::Default,
                };
                let at = crate::remote_host_panel::format_mtime(line.at, now, self.local_offset);
                Some(
                    h_flex()
                        .px_2()
                        .child(
                            Label::new(format!("[{at}] {}", line.message))
                                .size(LabelSize::Small)
                                .color(color)
                                .buffer_font(cx)
                                .truncate(),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }
}

/// Failed uploads and downloads can run again.
fn can_retry(task: &TaskInfo) -> bool {
    task.status == TaskStatus::Failed && matches!(task.kind, TaskKind::Upload | TaskKind::Download)
}

async fn retry_task(engine: Arc<Engine>, task: TaskInfo) {
    let result = match task.kind {
        TaskKind::Upload => engine
            .upload(Some(&task.server_id), &[PathBuf::from(&task.source)], true)
            .await
            .map(drop),
        TaskKind::Download => engine
            .remote_download(&task.server_id, std::slice::from_ref(&task.source))
            .await
            .map(drop),
        _ => Ok(()),
    };
    if let Err(error) = result {
        engine.log_line(Level::Error, format!("Retry of {}: {error}", task.source));
    }
}

impl Focusable for TransfersPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<PanelEvent> for TransfersPanel {}

impl Render for TransfersPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.visible_lines(cx).len();
        let failed = self
            .tasks(cx)
            .iter()
            .filter(|(_, task)| can_retry(task))
            .count();
        v_flex()
            .key_context("FileTransfers")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().colors().panel_background)
            .child(self.render_toolbar(cx))
            .child(if count == 0 {
                h_flex()
                    .p_3()
                    .child(Label::new("No file transfers yet.").color(Color::Muted))
                    .into_any_element()
            } else {
                uniform_list(
                    "deployment-log",
                    count,
                    cx.processor(|this, range: Range<usize>, _, cx| this.render_log(range, cx)),
                )
                .flex_1()
                .track_scroll(&self.scroll_handle)
                .into_any_element()
            })
            // PhpStorm: "Some operations have failed. Retry?"
            .when(failed > 0, |column| {
                column.child(
                    h_flex()
                        .px_2()
                        .py_1()
                        .gap_1()
                        .child(
                            Label::new("Some operations have failed.")
                                .size(LabelSize::Small)
                                .color(Color::Error),
                        )
                        .child(
                            Button::new("retry-failed", "Retry")
                                .style(ButtonStyle::Transparent)
                                .color(Color::Accent)
                                .label_size(LabelSize::Small)
                                .on_click(cx.listener(|this, _, _, cx| this.retry_all_failed(cx))),
                        ),
                )
            })
    }
}

impl Panel for TransfersPanel {
    fn persistent_name() -> &'static str {
        "FileTransfersPanel"
    }

    fn panel_key() -> &'static str {
        "FileTransfersPanel"
    }

    fn position(&self, _: &Window, _: &App) -> DockPosition {
        self.position
    }

    fn position_is_valid(&self, _: DockPosition) -> bool {
        true
    }

    fn set_position(&mut self, position: DockPosition, _: &mut Window, cx: &mut Context<Self>) {
        self.position = position;
        let value = match position {
            DockPosition::Left => "left",
            DockPosition::Right => "right",
            DockPosition::Bottom => "bottom",
        };
        let kvp = KeyValueStore::global(cx);
        db::write_and_log(cx, move || async move {
            kvp.write_kvp(DOCK_POSITION_KEY.into(), value.into()).await
        });
        cx.notify();
    }

    fn default_size(&self, _: &Window, _: &App) -> Pixels {
        px(220.)
    }

    /// Shown once the project has a deployment server.
    fn icon(&self, _: &Window, cx: &App) -> Option<IconName> {
        (!self.store.read(cx).engines().is_empty()).then_some(IconName::ArrowRightLeft)
    }

    fn icon_tooltip(&self, _: &Window, _: &App) -> Option<&'static str> {
        Some("File Transfer")
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(ToggleFileTransfers)
    }

    fn activation_priority(&self) -> u32 {
        21
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(kind: TaskKind, status: TaskStatus) -> TaskInfo {
        TaskInfo {
            id: 1,
            kind,
            server_id: "s".into(),
            server_name: "S".into(),
            source: "/p/a.php".into(),
            target: "/www/a.php".into(),
            status,
            bytes: 0,
            total: 0,
            error: None,
            queued_at: 0,
            started_at: None,
            finished_at: None,
        }
    }

    #[test]
    fn only_failed_transfers_can_be_retried() {
        assert!(can_retry(&task(TaskKind::Upload, TaskStatus::Failed)));
        assert!(can_retry(&task(TaskKind::Download, TaskStatus::Failed)));
        assert!(!can_retry(&task(TaskKind::Upload, TaskStatus::Done)));
        assert!(!can_retry(&task(TaskKind::Delete, TaskStatus::Failed)));
    }
}
