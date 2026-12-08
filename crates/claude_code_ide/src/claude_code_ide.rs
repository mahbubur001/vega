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
mod tools;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use editor::{Editor, EditorEvent, MultiBufferOffset};
use futures::StreamExt as _;
use gpui::{App, AppContext as _, Context, Entity, Global, Subscription, Task};
use project::Project;
use settings::{RegisterSetting, Settings, SettingsStore};
use workspace::Workspace;

use crate::protocol::Selection;
use crate::server::Server;
use crate::tools::OpenWorkspaces;

pub use crate::tools::ClaudeDiffToolbar;

/// Selections larger than this are reported without their text (a file-wide
/// select-all would otherwise be sent on every change).
const MAX_SELECTION_TEXT_LEN: usize = 256 * 1024;
/// VS Code waits this long after the selection stops changing.
const SELECTION_DEBOUNCE: Duration = Duration::from_millis(300);
const TERMINAL_VARIABLES: [&str; 2] = ["CLAUDE_CODE_SSE_PORT", "ENABLE_IDE_INTEGRATION"];

#[derive(Clone, Copy, Debug, RegisterSetting)]
struct ClaudeCodeSettings {
    ide_integration: bool,
}

impl Settings for ClaudeCodeSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        Self {
            ide_integration: content
                .claude_code
                .as_ref()
                .and_then(|claude_code| claude_code.ide_integration)
                .unwrap_or(true),
        }
    }
}

/// The running server. Absent while the integration is turned off.
struct ClaudeCodeIde {
    server: Arc<Server>,
    pending_selection: Option<Task<()>>,
    _serve: Task<()>,
    _tool_calls: Task<()>,
    _quit: Subscription,
}

impl Global for ClaudeCodeIde {}

/// Set while the server is being started, so a second start isn't begun.
#[derive(Default)]
struct Starting(bool);

impl Global for Starting {}

pub fn init(cx: &mut App) {
    follow_setting(cx);
    cx.observe_global::<SettingsStore>(follow_setting).detach();

    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        let Some(window) = window else {
            return;
        };
        let weak_workspace = cx.entity().downgrade();
        let project = workspace.project().clone();
        OpenWorkspaces::add(
            weak_workspace.clone(),
            project.downgrade(),
            window.window_handle(),
            cx,
        );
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
            move |workspace, _, event: &workspace::Event, _, cx| match event {
                workspace::Event::ActiveItemChanged => {
                    OpenWorkspaces::used(&weak_workspace, cx);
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
                }
                workspace::Event::ItemRemoved { item_id } => {
                    let item_id = *item_id;
                    cx.defer(move |cx| tools::item_removed(item_id, cx));
                }
                _ => {}
            },
        )
        .detach();
        write_lock_file(cx);
    })
    .detach();
}

/// Starts or stops the server to match `claude_code.ide_integration`.
fn follow_setting(cx: &mut App) {
    let wanted = ClaudeCodeSettings::get_global(cx).ide_integration;
    let running = cx.has_global::<ClaudeCodeIde>();
    if wanted && !running && !cx.default_global::<Starting>().0 {
        start(cx);
    } else if !wanted && running {
        stop(cx);
    }
}

fn start(cx: &mut App) {
    cx.set_global(Starting(true));
    cx.spawn(async move |cx| {
        server::remove_stale_lock_files().await;
        let bound = Server::bind().await;
        cx.update(|cx| {
            cx.set_global(Starting(false));
            let (server, listener, mut tool_calls) = match bound {
                Ok(bound) => bound,
                Err(error) => {
                    log::error!("Claude Code integration is off: {error:#}");
                    return;
                }
            };
            let server = Arc::new(server);
            terminal::set_extra_terminal_env("CLAUDE_CODE_SSE_PORT", server.port().to_string());
            terminal::set_extra_terminal_env("ENABLE_IDE_INTEGRATION", "true".to_string());
            let serve = cx.background_spawn(server.serve(listener));
            let handle_tool_calls = cx.spawn(async move |cx| {
                while let Some(event) = tool_calls.next().await {
                    cx.update(|cx| tools::handle(event, cx));
                }
            });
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
                _tool_calls: handle_tool_calls,
                _quit: quit,
            });
            write_lock_file(cx);
            // The setting may have been turned off while the port was bound.
            follow_setting(cx);
        });
    })
    .detach();
}

fn stop(cx: &mut App) {
    for variable in TERMINAL_VARIABLES {
        terminal::remove_extra_terminal_env(variable);
    }
    let ide = cx.remove_global::<ClaudeCodeIde>();
    ide.server.remove_lock_file();
}

/// Rewrites the lock file with the folders open in every window.
fn write_lock_file(cx: &mut App) {
    let Some(server) = cx
        .try_global::<ClaudeCodeIde>()
        .map(|ide| ide.server.clone())
    else {
        return;
    };
    let projects = OpenWorkspaces::projects(cx);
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
        cx.update(|cx| {
            if let Some(ide) = cx.try_global::<ClaudeCodeIde>() {
                ide.server.set_selection(selection);
            }
        });
    });
    cx.global_mut::<ClaudeCodeIde>().pending_selection = Some(send);
}
