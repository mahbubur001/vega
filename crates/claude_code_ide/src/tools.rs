//! The tools Claude Code calls in the editor: showing an edit as a diff that
//! the user accepts or rejects, closing those diffs, and reading diagnostics.

use std::path::{Path, PathBuf};

use collections::HashSet;
use futures::channel::oneshot;
use git_ui_core::file_diff_view::FileDiffView;
use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Context, Entity, EntityId, EventEmitter,
    Global, IntoElement, ParentElement as _, Render, Styled as _, Subscription, WeakEntity, Window,
};
use language::PointUtf16;
use project::Project;
use serde_json::{Value, json};
use ui::{Button, ButtonStyle, Color, Label, LabelSize, TintColor, prelude::*};
use workspace::{
    ItemHandle, SaveIntent, ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView, Workspace,
};

use crate::protocol;
use crate::server::{CallKey, ServerEvent, ToolResult};

/// Diagnostics for "all files" stop after this many files.
const MAX_DIAGNOSTIC_FILES: usize = 50;

/// The open windows, the one used last at the end.
#[derive(Default)]
pub(crate) struct OpenWorkspaces(Vec<OpenWorkspace>);

#[derive(Clone)]
struct OpenWorkspace {
    workspace: WeakEntity<Workspace>,
    /// Kept beside the workspace, which can't be read while it is being updated.
    project: WeakEntity<Project>,
    window: AnyWindowHandle,
}

impl Global for OpenWorkspaces {}

impl OpenWorkspaces {
    pub(crate) fn add(
        workspace: WeakEntity<Workspace>,
        project: WeakEntity<Project>,
        window: AnyWindowHandle,
        cx: &mut App,
    ) {
        cx.default_global::<Self>().0.push(OpenWorkspace {
            workspace,
            project,
            window,
        });
    }

    /// Moves `workspace` to the end: it is the one the user is working in.
    pub(crate) fn used(workspace: &WeakEntity<Workspace>, cx: &mut App) {
        let workspaces = &mut cx.default_global::<Self>().0;
        if let Some(index) = workspaces
            .iter()
            .position(|open| &open.workspace == workspace)
        {
            let open = workspaces.remove(index);
            workspaces.push(open);
        }
    }

    fn live(cx: &mut App) -> Vec<(OpenWorkspace, Entity<Project>)> {
        let workspaces = &mut cx.default_global::<Self>().0;
        workspaces.retain(|open| open.workspace.is_upgradable());
        workspaces
            .iter()
            .filter_map(|open| Some((open.clone(), open.project.upgrade()?)))
            .collect()
    }

    pub(crate) fn projects(cx: &mut App) -> Vec<Entity<Project>> {
        Self::live(cx)
            .into_iter()
            .map(|(_, project)| project)
            .collect()
    }

    /// The window whose project holds `path`, or else the one used last.
    fn for_path(path: &Path, cx: &mut App) -> Option<(OpenWorkspace, Entity<Project>)> {
        let live = Self::live(cx);
        live.iter()
            .rev()
            .find(|(_, project)| project.read(cx).find_worktree(path, cx).is_some())
            .or(live.last())
            .cloned()
    }
}

/// A diff Claude Code is waiting on.
struct PendingDiff {
    key: CallKey,
    tab_name: String,
    /// The file the change is for, shown in the toolbar.
    file_name: String,
    item_id: EntityId,
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    window: AnyWindowHandle,
    /// The temporary file holding the proposed text (the diff's right side).
    proposed_path: PathBuf,
    temp_folder: PathBuf,
    respond: Option<oneshot::Sender<ToolResult>>,
}

/// The diffs opened for Claude Code that are still on screen.
#[derive(Default)]
pub(crate) struct Diffs {
    pending: Vec<PendingDiff>,
    /// Calls whose diff view is still being opened.
    opening: HashSet<CallKey>,
    /// Calls cancelled while their diff view was being opened.
    cancelled_while_opening: HashSet<CallKey>,
}

impl Global for Diffs {}

pub(crate) fn handle(event: ServerEvent, cx: &mut App) {
    match event {
        ServerEvent::ToolCall {
            key,
            name,
            arguments,
            respond,
        } => match name.as_str() {
            "openDiff" => open_diff(key, &arguments, respond, cx),
            "getDiagnostics" => get_diagnostics(&arguments, respond, cx),
            "close_tab" => {
                let tab_name = arguments["tab_name"].as_str().unwrap_or_default();
                close_diffs(|diff| diff.tab_name == tab_name, cx);
                respond.send(Ok(vec!["TAB_CLOSED".to_string()])).ok();
            }
            "closeAllDiffTabs" => {
                let closed = close_diffs(|_| true, cx);
                respond
                    .send(Ok(vec![format!("CLOSED_{closed}_DIFF_TABS")]))
                    .ok();
            }
            other => {
                respond
                    .send(Err(format!("VEGA has no tool named {other}")))
                    .ok();
            }
        },
        ServerEvent::Cancelled { key } => {
            let diffs = cx.default_global::<Diffs>();
            if diffs.opening.contains(&key) {
                diffs.cancelled_while_opening.insert(key);
            } else {
                close_diffs(|diff| diff.key == key, cx);
            }
        }
    }
}

fn rejected(tab_name: &str) -> ToolResult {
    Ok(vec!["DIFF_REJECTED".to_string(), tab_name.to_string()])
}

fn open_diff(key: CallKey, arguments: &Value, respond: oneshot::Sender<ToolResult>, cx: &mut App) {
    let text = |name: &str| arguments[name].as_str().map(str::to_string);
    let (Some(old_path), Some(new_path), Some(new_contents)) = (
        text("old_file_path"),
        text("new_file_path"),
        text("new_file_contents"),
    ) else {
        respond
            .send(Err(
                "openDiff needs old_file_path, new_file_path and new_file_contents".into(),
            ))
            .ok();
        return;
    };
    let old_path = PathBuf::from(old_path);
    let new_path = PathBuf::from(new_path);
    let tab_name = text("tab_name").unwrap_or_else(|| new_path.to_string_lossy().into_owned());
    let Some((open, project)) = OpenWorkspaces::for_path(&new_path, cx) else {
        respond.send(Err("VEGA has no window open".into())).ok();
        return;
    };
    let file_name = new_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    // Both sides keep the file's name, so the diff is highlighted like the file.
    let temp_folder = paths::temp_dir()
        .join("claude-code-diffs")
        .join(uuid::Uuid::new_v4().to_string());
    let proposed_path = temp_folder.join("proposed").join(&file_name);
    let empty_original = temp_folder.join("original").join(&file_name);

    cx.default_global::<Diffs>().opening.insert(key.clone());
    let weak_workspace = open.workspace;
    let window = open.window;
    cx.spawn(async move |cx| {
        let opened = open_diff_view(
            old_path,
            proposed_path.clone(),
            empty_original,
            new_contents,
            weak_workspace.clone(),
            window,
            cx,
        )
        .await;
        cx.update(|cx| {
            let diffs = cx.default_global::<Diffs>();
            diffs.opening.remove(&key);
            let cancelled = diffs.cancelled_while_opening.remove(&key);
            let diff_view = match opened {
                Ok(diff_view) => diff_view,
                Err(error) => {
                    remove_temp_folder(temp_folder, cx);
                    respond
                        .send(Err(format!("VEGA couldn't open the diff: {error:#}")))
                        .ok();
                    return;
                }
            };
            cx.default_global::<Diffs>().pending.push(PendingDiff {
                key: key.clone(),
                tab_name,
                file_name,
                item_id: diff_view.entity_id(),
                workspace: weak_workspace,
                project,
                window,
                proposed_path,
                temp_folder,
                respond: Some(respond),
            });
            if cancelled {
                close_diffs(|diff| diff.key == key, cx);
            }
        });
    })
    .detach();
}

async fn open_diff_view(
    old_path: PathBuf,
    proposed_path: PathBuf,
    empty_original: PathBuf,
    new_contents: String,
    workspace: WeakEntity<Workspace>,
    window: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> anyhow::Result<Entity<FileDiffView>> {
    let original_path = cx
        .background_spawn({
            let proposed_path = proposed_path.clone();
            async move {
                let write = |path: &Path, contents: &str| -> std::io::Result<()> {
                    if let Some(folder) = path.parent() {
                        std::fs::create_dir_all(folder)?;
                    }
                    std::fs::write(path, contents)
                };
                write(&proposed_path, &new_contents)?;
                // A file Claude Code is creating has nothing to compare with.
                if old_path.is_file() {
                    anyhow::Ok(old_path)
                } else {
                    write(&empty_original, "")?;
                    Ok(empty_original)
                }
            }
        })
        .await?;
    let open = window.update(cx, |_, window, cx| {
        FileDiffView::open(original_path, proposed_path, None, workspace, window, cx)
    })?;
    open.await
}

fn remove_temp_folder(folder: PathBuf, cx: &mut App) {
    cx.background_spawn(async move {
        std::fs::remove_dir_all(folder).ok();
    })
    .detach();
}

/// Closes the diffs `matches` picks; Claude Code is told they were rejected
/// if it is still waiting. Returns how many were closed.
fn close_diffs(matches: impl Fn(&PendingDiff) -> bool, cx: &mut App) -> usize {
    let diffs = &mut cx.default_global::<Diffs>().pending;
    let mut closing = Vec::new();
    let mut index = 0;
    while index < diffs.len() {
        if matches(&diffs[index]) {
            closing.push(diffs.remove(index));
        } else {
            index += 1;
        }
    }
    let closed = closing.len();
    for mut diff in closing {
        if let Some(respond) = diff.respond.take() {
            respond.send(rejected(&diff.tab_name)).ok();
        }
        close_tab(&diff, cx);
        remove_temp_folder(diff.temp_folder, cx);
    }
    closed
}

fn close_tab(diff: &PendingDiff, cx: &mut App) {
    let item_id = diff.item_id;
    let workspace = diff.workspace.clone();
    diff.window
        .update(cx, |_, window, cx| {
            let Some(workspace) = workspace.upgrade() else {
                return;
            };
            let Some(pane) = workspace.read(cx).pane_for_item_id(item_id) else {
                return;
            };
            pane.update(cx, |pane, cx| {
                pane.close_item_by_id(item_id, SaveIntent::Skip, window, cx)
            })
            .detach_and_log_err(cx);
        })
        .ok();
}

/// The user closed a tab: if it was a diff, that rejects the change.
pub(crate) fn item_removed(item_id: EntityId, cx: &mut App) {
    if !cx.has_global::<Diffs>() {
        return;
    }
    close_diffs(|diff| diff.item_id == item_id, cx);
}

/// The user pressed Accept or Reject on the diff shown in tab `item_id`.
fn answer(item_id: EntityId, accepted: bool, cx: &mut App) {
    if !accepted {
        close_diffs(|diff| diff.item_id == item_id, cx);
        return;
    }
    let diffs = &mut cx.default_global::<Diffs>().pending;
    let Some(index) = diffs.iter().position(|diff| diff.item_id == item_id) else {
        return;
    };
    let mut diff = diffs.remove(index);
    let Some(respond) = diff.respond.take() else {
        return;
    };
    let project = diff.project.clone();
    cx.spawn(async move |cx| {
        // The proposed side can be edited before accepting; its buffer has
        // the text as it stands.
        let text = async {
            let buffer = project
                .update(cx, |project, cx| {
                    project.open_local_buffer(&diff.proposed_path, cx)
                })
                .await
                .ok()?;
            Some(buffer.read_with(cx, |buffer, _| buffer.text()))
        }
        .await;
        let result = match text {
            Some(text) => Ok(vec!["FILE_SAVED".to_string(), text]),
            None => Err("VEGA couldn't read the accepted text".to_string()),
        };
        respond.send(result).ok();
        cx.update(|cx| {
            close_tab(&diff, cx);
            remove_temp_folder(diff.temp_folder, cx);
        });
    })
    .detach();
}

fn get_diagnostics(arguments: &Value, respond: oneshot::Sender<ToolResult>, cx: &mut App) {
    let projects = OpenWorkspaces::projects(cx);
    let mut files: Vec<(Entity<Project>, PathBuf)> = Vec::new();
    match arguments["uri"].as_str() {
        Some(uri) => {
            let path = protocol::path_from_uri(uri);
            let project = OpenWorkspaces::for_path(&path, cx).map(|(_, project)| project);
            files.extend(project.map(|project| (project, path)));
        }
        None => {
            for project in &projects {
                let paths: Vec<PathBuf> = {
                    let project = project.read(cx);
                    project
                        .diagnostic_summaries(false, cx)
                        .filter(|(_, _, summary)| summary.error_count + summary.warning_count > 0)
                        .filter_map(|(path, _, _)| project.absolute_path(&path, cx))
                        .collect()
                };
                for path in paths {
                    if files.len() < MAX_DIAGNOSTIC_FILES
                        && !files.iter().any(|(_, listed)| listed == &path)
                    {
                        files.push((project.clone(), path));
                    }
                }
            }
        }
    }
    cx.spawn(async move |cx| {
        let mut report = Vec::new();
        for (project, path) in files {
            let Ok(buffer) = project
                .update(cx, |project, cx| project.open_local_buffer(&path, cx))
                .await
            else {
                continue;
            };
            let entry = buffer.read_with(cx, |buffer, _| {
                let snapshot = buffer.snapshot();
                let position =
                    |point: PointUtf16| json!({ "line": point.row, "character": point.column });
                let diagnostics: Vec<Value> = snapshot
                    .diagnostics_in_range::<_, PointUtf16>(0..snapshot.len(), false)
                    .map(|entry| {
                        json!({
                            "message": entry.diagnostic.message,
                            "severity": severity_name(entry.diagnostic.severity),
                            "range": {
                                "start": position(entry.range.start),
                                "end": position(entry.range.end),
                            },
                            "source": entry.diagnostic.source,
                            "code": entry.diagnostic.code,
                        })
                    })
                    .collect();
                json!({
                    "uri": protocol::file_url(&path),
                    "linesInFile": snapshot.max_point().row + 1,
                    "diagnostics": diagnostics,
                })
            });
            report.push(entry);
        }
        let report = serde_json::to_string_pretty(&report).unwrap_or_else(|_| "[]".to_string());
        respond.send(Ok(vec![report])).ok();
    })
    .detach();
}

/// VS Code's names for the severities.
fn severity_name(severity: language::DiagnosticSeverity) -> &'static str {
    match severity {
        language::DiagnosticSeverity::ERROR => "Error",
        language::DiagnosticSeverity::WARNING => "Warning",
        language::DiagnosticSeverity::INFORMATION => "Information",
        _ => "Hint",
    }
}

/// Accept and Reject for a diff Claude Code is waiting on, shown above it.
pub struct ClaudeDiffToolbar {
    item_id: Option<EntityId>,
    _observe_diffs: Subscription,
}

impl ClaudeDiffToolbar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.default_global::<Diffs>();
        Self {
            item_id: None,
            _observe_diffs: cx.observe_global::<Diffs>(|this, cx| {
                cx.emit(ToolbarItemEvent::ChangeLocation(this.location(cx)));
                cx.notify();
            }),
        }
    }

    fn file_name(&self, cx: &App) -> Option<String> {
        let item_id = self.item_id?;
        cx.try_global::<Diffs>()?
            .pending
            .iter()
            .find(|diff| diff.item_id == item_id && diff.respond.is_some())
            .map(|diff| diff.file_name.clone())
    }

    fn location(&self, cx: &App) -> ToolbarItemLocation {
        if self.file_name(cx).is_some() {
            ToolbarItemLocation::Secondary
        } else {
            ToolbarItemLocation::Hidden
        }
    }
}

impl EventEmitter<ToolbarItemEvent> for ClaudeDiffToolbar {}

impl ToolbarItemView for ClaudeDiffToolbar {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.item_id = active_pane_item.map(|item| item.item_id());
        self.location(cx)
    }
}

impl Render for ClaudeDiffToolbar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (Some(item_id), Some(file_name)) = (self.item_id, self.file_name(cx)) else {
            return gpui::Empty.into_any_element();
        };
        // Answering closes the tab, which updates this toolbar: it has to
        // happen after the click is handled, not inside it.
        let answer_on_click = move |accepted: bool| {
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                cx.defer(move |cx| answer(item_id, accepted, cx));
            }
        };
        h_flex()
            .w_full()
            .gap_2()
            .child(
                h_flex().flex_1().min_w_0().child(
                    Label::new(format!("Claude Code wants to change {file_name}"))
                        .size(LabelSize::Small)
                        .color(Color::Muted)
                        .truncate(),
                ),
            )
            .child(
                Button::new("claude-diff-reject", "Reject")
                    .label_size(LabelSize::Small)
                    .on_click(answer_on_click(false)),
            )
            .child(
                Button::new("claude-diff-accept", "Accept")
                    .label_size(LabelSize::Small)
                    .style(ButtonStyle::Tinted(TintColor::Accent))
                    .on_click(answer_on_click(true)),
            )
            .into_any_element()
    }
}
