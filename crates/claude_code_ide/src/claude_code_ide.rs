//! VEGA: lets Claude Code, run in VEGA's terminal, see the file and selection
//! of the active editor, as it does in VS Code and JetBrains IDEs.
//!
//! VEGA runs a local WebSocket server, writes `~/.claude/ide/<port>.lock` and
//! sets `CLAUDE_CODE_SSE_PORT` in its terminals; Claude Code finds the server
//! through those and VEGA then sends it `selection_changed` notifications.
//! One server serves every window: it reports the selection of the editor
//! used last.

mod protocol;
mod server;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use editor::{Editor, EditorEvent, MultiBufferOffset};
use gpui::{App, AppContext as _, Context, Entity, Global, Subscription, Task, WeakEntity};
use project::Project;
use workspace::Workspace;

use crate::protocol::Selection;
use crate::server::Server;

/// Selections larger than this are reported without their text (a file-wide
/// select-all would otherwise be sent on every change).
const MAX_SELECTION_TEXT_LEN: usize = 256 * 1024;
/// VS Code waits this long after the selection stops changing.
const SELECTION_DEBOUNCE: Duration = Duration::from_millis(300);

struct ClaudeCodeIde {
    server: Arc<Server>,
    pending_selection: Option<Task<()>>,
    _serve: Task<()>,
    _quit: Subscription,
}

impl Global for ClaudeCodeIde {}

pub fn init(cx: &mut App) {
    cx.spawn(async move |cx| {
        server::remove_stale_lock_files().await;
        let (server, listener) = match Server::bind().await {
            Ok(bound) => bound,
            Err(error) => {
                log::error!("Claude Code integration is off: {error:#}");
                return;
            }
        };
        let server = Arc::new(server);
        cx.update(|cx| {
            terminal::set_extra_terminal_env("CLAUDE_CODE_SSE_PORT", server.port().to_string());
            terminal::set_extra_terminal_env("ENABLE_IDE_INTEGRATION", "true".to_string());
            let serve = cx.background_spawn(server.serve(listener));
            let quit = cx.on_app_quit({
                let server = server.clone();
                move |_| {
                    server.remove_lock_file();
                    async {}
                }
            });
            cx.set_global(ClaudeCodeIde {
                server,
                pending_selection: None,
                _serve: serve,
                _quit: quit,
            });
            write_lock_file(cx);
        });
    })
    .detach();

    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        let Some(window) = window else {
            return;
        };
        let project = workspace.project().clone();
        cx.default_global::<OpenProjects>()
            .0
            .push(project.downgrade());
        cx.subscribe(&project, |_, _, event: &project::Event, cx| {
            if matches!(
                event,
                project::Event::WorktreeAdded(_) | project::Event::WorktreeRemoved(_)
            ) {
                write_lock_file(cx);
            }
        })
        .detach();
        cx.on_release(|_, cx| cx.defer(write_lock_file)).detach();
        // The active editor's selection is followed for as long as it is active.
        let active_editor: Rc<RefCell<Option<Subscription>>> = Rc::default();
        let workspace_entity = cx.entity();
        cx.subscribe_in(
            &workspace_entity,
            window,
            move |workspace, _, event: &workspace::Event, _, cx| {
                if !matches!(event, workspace::Event::ActiveItemChanged) {
                    return;
                }
                let editor = workspace
                    .active_item(cx)
                    .and_then(|item| item.act_as::<Editor>(cx));
                *active_editor.borrow_mut() = editor.map(|editor| {
                    report_selection(&editor, cx);
                    cx.subscribe(&editor, |_, editor, event: &EditorEvent, cx| {
                        if matches!(event, EditorEvent::SelectionsChanged { .. }) {
                            report_selection(&editor, cx);
                        }
                    })
                });
            },
        )
        .detach();
        write_lock_file(cx);
    })
    .detach();
}

/// The projects of the open windows. Kept here because the windows themselves
/// can't be read while one of them is being updated.
#[derive(Default)]
struct OpenProjects(Vec<WeakEntity<Project>>);

impl Global for OpenProjects {}

/// Rewrites the lock file with the folders open in every window.
fn write_lock_file(cx: &mut App) {
    let Some(server) = cx
        .try_global::<ClaudeCodeIde>()
        .map(|ide| ide.server.clone())
    else {
        return;
    };
    let projects = cx.default_global::<OpenProjects>();
    projects.0.retain(|project| project.is_upgradable());
    let projects: Vec<Entity<Project>> = projects
        .0
        .iter()
        .filter_map(|project| project.upgrade())
        .collect();
    let mut folders: Vec<PathBuf> = projects
        .iter()
        .flat_map(|project| workspace_folders(project, cx))
        .collect();
    folders.sort();
    folders.dedup();
    cx.background_spawn(async move {
        if let Err(error) = server.write_lock_file(&folders) {
            log::error!("couldn't write Claude Code's lock file: {error:#}");
        }
    })
    .detach();
}

fn workspace_folders(project: &Entity<Project>, cx: &App) -> Vec<PathBuf> {
    project
        .read(cx)
        .visible_worktrees(cx)
        .map(|worktree| worktree.read(cx).abs_path().to_path_buf())
        .collect()
}

fn selection_of(editor: &mut Editor, cx: &mut Context<Editor>) -> Option<Selection> {
    if !editor.mode().is_full() {
        return None;
    }
    let path = editor.target_file_abs_path(cx)?;
    let display_snapshot = editor.display_snapshot(cx);
    let range = editor
        .selections
        .newest::<MultiBufferOffset>(&display_snapshot)
        .range();
    let buffer = display_snapshot.buffer_snapshot();
    let position = |offset| {
        let point = buffer.offset_to_point_utf16(offset);
        (point.row, point.column)
    };
    let text = if range.end.0 - range.start.0 <= MAX_SELECTION_TEXT_LEN {
        buffer.text_for_range(range.clone()).collect()
    } else {
        String::new()
    };
    Some(Selection {
        path,
        text,
        start: position(range.start),
        end: position(range.end),
    })
}

fn report_selection(editor: &Entity<Editor>, cx: &mut App) {
    if !cx.has_global::<ClaudeCodeIde>() {
        return;
    }
    let Some(selection) = editor.update(cx, selection_of) else {
        return;
    };
    let send = cx.spawn(async move |cx| {
        cx.background_executor().timer(SELECTION_DEBOUNCE).await;
        cx.update(|cx| cx.global::<ClaudeCodeIde>().server.set_selection(selection));
    });
    cx.global_mut::<ClaudeCodeIde>().pending_selection = Some(send);
}
