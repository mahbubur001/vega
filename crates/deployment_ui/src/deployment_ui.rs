//! Deployment in VEGA: upload on save, Upload/Download/Compare actions,
//! transfer progress, the Remote Host panel and Sync with Deployed, on top of the `deployment`
//! engine.

mod clipboard;
mod deployment_window;
mod folder_picker;
mod paste_progress;
mod permissions_modal;
mod prompter;
mod remote_edit_bar;
mod remote_host_panel;
mod secret_modal;
mod secrets;
mod server_picker;
mod servers_modal;
mod store;
mod sync_view;
mod transfers_indicator;
mod transfers_panel;

pub(crate) use vega_dialog::{dialog, name_modal};

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context as _;
use deployment::config::AutoUpload;
use deployment::engine::Engine;
use deployment::project::CONFIG_PATH;
use deployment::prompt::Level;
use futures::StreamExt as _;
use futures::channel::mpsc;
use git_ui_core::file_diff_view::FileDiffView;
use gpui::{App, AppContext as _, Entity, Focusable as _, PromptLevel, Window};
use gpui_tokio::Tokio;
use project_panel::ProjectPanel;
use ui::prelude::*;
use util::ResultExt as _;
use workspace::notifications::NotificationId;
use workspace::{MultiWorkspace, OpenOptions, SaveIntent, Toast, Workspace};
use zed_actions::deployment::{
    CancelTransfers, CompareWithDeployedTo, CompareWithDeployedVersion, DownloadFrom,
    DownloadFromDefaultServer, EditRemoteFile, OpenDeploymentConfig, OpenDeploymentOptions,
    OpenDeploymentServers, StartSshSession, SyncWithDeployed, SyncWithDeployedTo,
    ToggleAutomaticUpload, ToggleFileTransfers, ToggleRemoteHost, UploadAllOpenFilesTo,
    UploadAllOpenFilesToDefaultServer, UploadCurrentRemoteFile, UploadTo, UploadToDefaultServer,
};

use crate::server_picker::ServerPicker;

use crate::prompter::{Request, WindowPrompter};
use crate::remote_host_panel::RemoteHostPanel;
use crate::store::DeploymentStore;
use crate::transfers_indicator::TransfersIndicator;

pub use store::TransfersStatus;

/// A starter config for `OpenDeploymentConfig`. See `vega/DEPLOYMENT.md`.
const CONFIG_TEMPLATE: &str = r#"{
  "version": 1,
  "defaultServer": "staging",
  "options": {
    "autoUpload": "onExplicitSave"
  },
  "servers": [
    {
      "id": "staging",
      "name": "Staging",
      "type": "sftp",
      "host": "example.com",
      "port": 22,
      "username": "deploy",
      "rootPath": "/var/www/site",
      "mappings": [{ "local": "", "remote": "" }]
    }
  ]
}
"#;

struct DeploymentToast;

pub fn init(cx: &mut App) {
    store::init(cx);
    paste_progress::init(cx);
    clipboard::init(cx);
    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        let Some(window) = window else {
            return;
        };
        let project = workspace.project().clone();
        if !project.read(cx).is_local() {
            return;
        }

        let (prompter, requests) = WindowPrompter::new();
        let store = cx.new(|cx| DeploymentStore::new(project, Arc::new(prompter), cx));
        show_requests(requests, window, cx);

        // The menu bar's Tools › Deployment follows the active window's project.
        cx.observe_in(&store, window, |workspace, store, window, cx| {
            // Also when nothing has set the menu yet (the first window at launch).
            if window.is_window_active() || !cx.has_global::<zed_actions::deployment::MenuState>() {
                let open = workspace.active_item(cx).is_some();
                update_menu_state(&store, open, cx);
            }
        })
        .detach();
        cx.observe_window_activation(window, {
            let store = store.clone();
            move |workspace, window, cx| {
                if window.is_window_active() {
                    let open = workspace.active_item(cx).is_some();
                    update_menu_state(&store, open, cx);
                }
            }
        })
        .detach();
        cx.subscribe_in(&cx.entity(), window, {
            let store = store.clone();
            move |workspace, _, event: &workspace::Event, window, cx| {
                if matches!(event, workspace::Event::ActiveItemChanged) && window.is_window_active()
                {
                    let open = workspace.active_item(cx).is_some();
                    update_menu_state(&store, open, cx);
                }
            }
        })
        .detach();

        let weak_workspace = cx.weak_entity();
        let indicator =
            cx.new(|cx| TransfersIndicator::new(store.clone(), weak_workspace.clone(), cx));
        workspace.status_bar().update(cx, |status_bar, cx| {
            status_bar.add_right_item(indicator, window, cx);
        });

        let panel = cx.new(|cx| RemoteHostPanel::new(store.clone(), weak_workspace.clone(), cx));
        workspace.add_panel(panel, window, cx);
        let transfers =
            cx.new(|cx| transfers_panel::TransfersPanel::new(store.clone(), weak_workspace, cx));
        workspace.add_panel(transfers, window, cx);

        // The bar above editors showing a server copy, in every pane.
        let add_bar = {
            let store = store.clone();
            move |pane: &Entity<workspace::Pane>, window: &mut Window, cx: &mut App| {
                let bar = cx.new(|_| remote_edit_bar::RemoteEditBar::new(store.clone()));
                pane.update(cx, |pane, cx| {
                    pane.toolbar()
                        .update(cx, |toolbar, cx| toolbar.add_item(bar, window, cx));
                });
            }
        };
        for pane in workspace.panes().to_vec() {
            add_bar(&pane, window, cx);
        }
        cx.subscribe_in(
            &cx.entity(),
            window,
            move |_, _, event: &workspace::Event, window, cx| {
                if let workspace::Event::PaneAdded(pane) = event {
                    add_bar(pane, window, cx);
                }
            },
        )
        .detach();

        register_actions(workspace, store);
    })
    .detach();
}

fn register_actions(workspace: &mut Workspace, store: Entity<DeploymentStore>) {
    workspace.register_action({
        let store = store.clone();
        move |workspace, _: &UploadToDefaultServer, window, cx| {
            run_on_selection(workspace, &store, Operation::Upload, None, window, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |workspace, _: &DownloadFromDefaultServer, window, cx| {
            run_on_selection(workspace, &store, Operation::Download, None, window, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |workspace, _: &CompareWithDeployedVersion, window, cx| {
            run_on_selection(workspace, &store, Operation::Compare, None, window, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |workspace, _: &SyncWithDeployed, window, cx| {
            sync_with_deployed(workspace, &store, None, window, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |workspace, _: &UploadTo, window, cx| {
            pick_server_for(workspace, &store, Operation::Upload, window, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |workspace, _: &DownloadFrom, window, cx| {
            pick_server_for(workspace, &store, Operation::Download, window, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |workspace, _: &CompareWithDeployedTo, window, cx| {
            pick_server_for(workspace, &store, Operation::Compare, window, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |workspace, _: &SyncWithDeployedTo, window, cx| {
            pick_server_for(workspace, &store, Operation::Sync, window, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |workspace, _: &UploadAllOpenFilesToDefaultServer, window, cx| {
            upload_open_files(workspace, &store, None, window, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |workspace, _: &UploadAllOpenFilesTo, window, cx| {
            pick_server_for(workspace, &store, Operation::UploadOpenFiles, window, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |workspace, _: &StartSshSession, window, cx| {
            start_ssh_session(workspace, &store, window, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |workspace, _: &UploadCurrentRemoteFile, window, cx| {
            upload_current_remote_file(workspace, &store, window, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |workspace, _: &EditRemoteFile, window, cx| {
            edit_remote_file(workspace, &store, window, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |workspace, _: &ToggleAutomaticUpload, window, cx| {
            toggle_automatic_upload(workspace, &store, window, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |_, _: &OpenDeploymentOptions, window, cx| {
            let handle = window.window_handle().downcast::<MultiWorkspace>();
            deployment_window::open(store.clone(), handle, true, cx);
        }
    });
    workspace.register_action({
        let store = store.clone();
        move |_, _: &CancelTransfers, _, cx| store.read(cx).cancel_transfers()
    });
    workspace.register_action({
        move |_, _: &OpenDeploymentServers, window, cx| {
            let handle = window.window_handle().downcast::<MultiWorkspace>();
            deployment_window::open(store.clone(), handle, false, cx);
        }
    });
    workspace.register_action(|workspace, _: &ToggleRemoteHost, window, cx| {
        workspace.toggle_panel_focus::<RemoteHostPanel>(window, cx);
    });
    workspace.register_action(|workspace, _: &ToggleFileTransfers, window, cx| {
        workspace.toggle_panel_focus::<transfers_panel::TransfersPanel>(window, cx);
    });
    workspace.register_action(|workspace, _: &OpenDeploymentConfig, window, cx| {
        open_config(workspace, window, cx);
    });
}

fn update_menu_state(store: &Entity<DeploymentStore>, has_open_files: bool, cx: &mut App) {
    let engine = store.read(cx).engines().into_iter().next();
    let mode = engine
        .as_ref()
        .map(|engine| engine.config().options().auto_upload);
    let state = zed_actions::deployment::MenuState {
        default_server: engine
            .as_ref()
            .and_then(|engine| engine.default_server())
            .map(|server| server.server.name),
        automatic_upload: mode.is_some_and(|mode| mode != AutoUpload::Never),
        automatic_upload_mode: match mode {
            Some(AutoUpload::Always) => Some("Always".into()),
            Some(AutoUpload::OnExplicitSave) => Some("On explicit save action".into()),
            _ => None,
        },
        has_open_files,
    };
    zed_actions::deployment::set_menu_state(state, cx);
}

#[derive(Clone, Copy, PartialEq)]
enum Operation {
    Upload,
    UploadOpenFiles,
    Download,
    Compare,
    Sync,
}

impl Operation {
    fn title(self) -> &'static str {
        match self {
            Operation::Upload | Operation::UploadOpenFiles => "Choose Server to Upload To",
            Operation::Download => "Choose Server to Download From",
            Operation::Compare => "Choose Server to Compare With",
            Operation::Sync => "Choose Server to Sync With",
        }
    }
}

/// The engine of the selected file's project folder (or the first one), or a
/// message when the project has no deployment servers.
fn engine_for_selection(
    workspace: &mut Workspace,
    store: &Entity<DeploymentStore>,
    window: &Window,
    cx: &mut Context<Workspace>,
) -> Option<(Option<PathBuf>, Arc<Engine>)> {
    let selected = selected_path(workspace, window, cx);
    let engine = selected
        .as_ref()
        .and_then(|path| store.read(cx).engine_for_path(path))
        .or_else(|| store.read(cx).engines().into_iter().next());
    match engine {
        Some(engine) => Some((selected, engine)),
        None => {
            show_message(
                workspace,
                "This project has no deployment servers. Use Tools › Deployment › Configuration… to add one.",
                cx,
            );
            None
        }
    }
}

/// "Upload to…" and friends: asks which server, then runs `operation` there.
fn pick_server_for(
    workspace: &mut Workspace,
    store: &Entity<DeploymentStore>,
    operation: Operation,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some((_, engine)) = engine_for_selection(workspace, store, window, cx) else {
        return;
    };
    // Groups can receive uploads and downloads, not comparisons.
    let groups = matches!(
        operation,
        Operation::Upload | Operation::UploadOpenFiles | Operation::Download
    );
    // Like PhpStorm, the default server has its own menu entry, so it isn't offered here.
    let default = engine.default_server().map(|server| server.server.id);
    let entries: Vec<_> = server_picker::entries(&engine, groups)
        .into_iter()
        .filter(|entry| Some(&entry.id) != default.as_ref())
        .collect();
    let store = store.clone();
    let this = cx.weak_entity();
    workspace.toggle_modal(window, cx, move |window, cx| {
        ServerPicker::new(
            operation.title(),
            entries,
            move |server_id, window, cx| {
                this.update(cx, |workspace, cx| match operation {
                    Operation::Sync => {
                        sync_with_deployed(workspace, &store, Some(server_id), window, cx)
                    }
                    Operation::UploadOpenFiles => {
                        upload_open_files(workspace, &store, Some(server_id), window, cx)
                    }
                    _ => {
                        run_on_selection(workspace, &store, operation, Some(server_id), window, cx)
                    }
                })
                .ok();
            },
            window,
            cx,
        )
    });
}

/// Tools › Start SSH Session…: PhpStorm's "Select Host to Connect" with the
/// project's SFTP servers, then a terminal on the chosen one at its root path.
fn start_ssh_session(
    workspace: &mut Workspace,
    store: &Entity<DeploymentStore>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some((_, engine)) = engine_for_selection(workspace, store, window, cx) else {
        return;
    };
    let servers: Vec<deployment::config::Server> = engine
        .servers()
        .into_iter()
        .map(|resolved| resolved.server)
        .filter(|server| server.kind == deployment::config::ServerType::Sftp)
        .collect();
    if servers.is_empty() {
        show_message(workspace, "This project has no SFTP servers.", cx);
        return;
    }
    let entries: Vec<_> = server_picker::entries(&engine, false)
        .into_iter()
        .filter(|entry| servers.iter().any(|server| server.id == entry.id))
        .collect();
    let this = cx.weak_entity();
    workspace.toggle_modal(window, cx, move |window, cx| {
        ServerPicker::new(
            "Select Host to Connect",
            entries,
            move |server_id, window, cx| {
                let Some(server) = servers.into_iter().find(|server| server.id == server_id) else {
                    return;
                };
                let dir = match server.root_path.trim() {
                    "" => "~".to_string(),
                    root => root.to_string(),
                };
                let spawn = crate::remote_host_panel::ssh_spawn(&server, &dir);
                this.update(cx, |workspace, cx| {
                    workspace.spawn_in_terminal(spawn, window, cx).detach();
                })
                .ok();
            },
            window,
            cx,
        )
    });
}

/// Upload Current Remote File (⌥⇧Q): saves the server copy being edited, which
/// uploads it, or uploads it as it is when there's nothing to save.
pub(crate) fn upload_current_remote_file(
    workspace: &mut Workspace,
    store: &Entity<DeploymentStore>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(item) = workspace.active_item(cx) else {
        return;
    };
    let Some(local) = item.project_path(cx).and_then(|project_path| {
        workspace
            .project()
            .read(cx)
            .absolute_path(&project_path, cx)
    }) else {
        return;
    };
    let Some(engine) = store.read(cx).engine_for_remote_edit(&local) else {
        show_message(workspace, "This file isn't a server copy.", cx);
        return;
    };
    if item.is_dirty(cx) {
        workspace
            .save_active_item(SaveIntent::Save, window, cx)
            .detach_and_log_err(cx);
    } else {
        Tokio::spawn(cx, async move { engine.on_saved(&local, true).await }).detach();
    }
}

/// Opens the default server's copy of the selected file; saving it uploads it back.
fn edit_remote_file(
    workspace: &mut Workspace,
    store: &Entity<DeploymentStore>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some((Some(path), engine)) = engine_for_selection(workspace, store, window, cx) else {
        return;
    };
    let target = engine
        .targets(None)
        .ok()
        .and_then(|targets| targets.into_iter().next());
    let Some((server_id, remote)) =
        target.and_then(|target| Some((target.server.id.clone(), target.mapper.to_remote(&path)?)))
    else {
        show_message(
            workspace,
            "This file isn't mapped to the default server.",
            cx,
        );
        return;
    };
    let open = Tokio::spawn(cx, async move {
        engine.remote_open(&server_id, &remote, true).await
    });
    cx.spawn_in(window, async move |workspace, cx| {
        let local = match open.await {
            Ok(Ok(local)) => local,
            Ok(Err(error)) => {
                let message = error.to_string();
                workspace
                    .update(cx, |workspace, cx| show_message(workspace, &message, cx))
                    .ok();
                return;
            }
            Err(_) => return,
        };
        workspace
            .update_in(cx, |workspace, window, cx| {
                workspace.open_abs_path(local, OpenOptions::default(), window, cx)
            })
            .ok();
    })
    .detach();
}

/// Tools › Deployment › Automatic Upload: on save ↔ never.
fn toggle_automatic_upload(
    workspace: &mut Workspace,
    store: &Entity<DeploymentStore>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some((_, engine)) = engine_for_selection(workspace, store, window, cx) else {
        return;
    };
    let result = {
        let mut config = engine.config_mut();
        let mut options = config.options().clone();
        // PhpStorm: ticking Automatic Upload means "Always".
        options.auto_upload = match options.auto_upload {
            AutoUpload::Never => AutoUpload::Always,
            AutoUpload::Always | AutoUpload::OnExplicitSave => AutoUpload::Never,
        };
        let state = options.auto_upload;
        config.set_options(options).map(|_| state)
    };
    let message = match result {
        Ok(AutoUpload::Never) => "Automatic upload is off.".to_string(),
        Ok(_) => "Automatic upload is on: changed files go to the default server.".to_string(),
        Err(error) => format!("Couldn't change automatic upload: {error}"),
    };
    engine.reload_config();
    store.update(cx, |_, cx| cx.notify());
    show_message(workspace, &message, cx);
}

/// Runs `operation` on the project panel selection when it has focus,
/// otherwise on the active file.
fn run_on_selection(
    workspace: &mut Workspace,
    store: &Entity<DeploymentStore>,
    operation: Operation,
    server_id: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let paths = selected_paths(workspace, window, cx);
    if paths.is_empty() {
        show_message(workspace, "Select a file to deploy.", cx);
        return;
    }
    run_on_paths(workspace, store, operation, server_id, paths, window, cx);
}

/// Runs `operation` on `paths`; paths outside the first path's project folder
/// are left out (each folder has its own servers).
fn run_on_paths(
    workspace: &mut Workspace,
    store: &Entity<DeploymentStore>,
    operation: Operation,
    server_id: Option<String>,
    mut paths: Vec<PathBuf>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(engine) = paths
        .first()
        .and_then(|path| store.read(cx).engine_for_path(path))
    else {
        show_message(
            workspace,
            "This project has no deployment servers. Use Tools › Deployment › Configuration… to add one.",
            cx,
        );
        return;
    };
    paths.retain(|path| path.starts_with(engine.root()));

    let task = Tokio::spawn(cx, run(engine, operation, server_id, paths));
    cx.spawn_in(window, async move |workspace, cx| {
        let message = match task.await {
            Ok(Ok(Some(message))) => message,
            Ok(Ok(None)) => return,
            Ok(Err(error)) => error.to_string(),
            Err(error) => format!("Deployment task failed: {error}"),
        };
        workspace
            .update(cx, |workspace, cx| show_message(workspace, &message, cx))
            .ok();
    })
    .detach();
}

/// Paths of every file open in the workspace's editors, for "Upload All Open Files".
fn open_file_paths(workspace: &Workspace, cx: &App) -> Vec<PathBuf> {
    let project = workspace.project().read(cx);
    let mut paths: Vec<PathBuf> = workspace
        .items(cx)
        .filter_map(|item| item.project_path(cx))
        .filter_map(|project_path| project.absolute_path(&project_path, cx))
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

fn upload_open_files(
    workspace: &mut Workspace,
    store: &Entity<DeploymentStore>,
    server_id: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let paths = open_file_paths(workspace, cx);
    if paths.is_empty() {
        show_message(workspace, "No files are open.", cx);
        return;
    }
    run_on_paths(
        workspace,
        store,
        Operation::Upload,
        server_id,
        paths,
        window,
        cx,
    );
}

/// Returns a message to show when done, if any.
async fn run(
    engine: Arc<Engine>,
    operation: Operation,
    server_id: Option<String>,
    paths: Vec<PathBuf>,
) -> deployment::Result<Option<String>> {
    let server = match &server_id {
        Some(id) => engine
            .servers()
            .into_iter()
            .find(|resolved| resolved.server.id == *id)
            .map(|resolved| resolved.server.name),
        None => engine.default_server().map(|server| server.server.name),
    }
    .unwrap_or_else(|| "the server".to_string());
    let server_id = server_id.as_deref();
    match operation {
        Operation::Upload | Operation::UploadOpenFiles => {
            let summary = engine.upload(server_id, &paths, true).await?;
            Ok(Some(summary.describe("Uploaded", &server)))
        }
        Operation::Download => {
            let summary = engine.download(server_id, &paths).await?;
            Ok(Some(summary.describe("Downloaded", &server)))
        }
        // The engine opens the diff through the prompter; one file at a time.
        Operation::Compare => match paths.first() {
            Some(path) => engine.compare(server_id, path).await.map(|_| None),
            None => Ok(None),
        },
        // Sync opens its own view (see `sync_with_deployed`).
        Operation::Sync => Ok(None),
    }
}

/// Opens a Sync view for the selected file or folder, or for the whole
/// project when the selection is the project root or there is none.
fn sync_with_deployed(
    workspace: &mut Workspace,
    store: &Entity<DeploymentStore>,
    server_id: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let selected = selected_path(workspace, window, cx);
    let engine = selected
        .as_ref()
        .and_then(|path| store.read(cx).engine_for_path(path))
        .or_else(|| store.read(cx).engines().into_iter().next());
    let Some(engine) = engine else {
        show_message(
            workspace,
            "This project has no deployment servers. Run \"deployment: open deployment servers\" to add one.",
            cx,
        );
        return;
    };
    let roots = selected
        .filter(|path| path.starts_with(engine.root()) && path != engine.root())
        .into_iter()
        .collect();
    sync_view::open(workspace, engine, roots, server_id, window, cx);
}

fn selected_path(workspace: &Workspace, window: &Window, cx: &App) -> Option<PathBuf> {
    let project = workspace.project().read(cx);
    if let Some(panel) = workspace.panel::<ProjectPanel>(cx)
        && panel.focus_handle(cx).contains_focused(window, cx)
        && let Some(project_path) = panel.read(cx).selected_entry_project_path(cx)
    {
        return project.absolute_path(&project_path, cx);
    }
    let project_path = workspace.active_item(cx)?.project_path(cx)?;
    project.absolute_path(&project_path, cx)
}

/// Every selected project panel entry when the panel has focus, otherwise the
/// active file.
fn selected_paths(workspace: &Workspace, window: &Window, cx: &App) -> Vec<PathBuf> {
    if let Some(panel) = workspace.panel::<ProjectPanel>(cx)
        && panel.focus_handle(cx).contains_focused(window, cx)
    {
        let paths = panel.read(cx).vega_selected_paths(cx);
        if !paths.is_empty() {
            return paths;
        }
    }
    selected_path(workspace, window, cx).into_iter().collect()
}

fn open_config(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let roots: Vec<_> = workspace
        .project()
        .read(cx)
        .visible_worktrees(cx)
        .map(|worktree| worktree.read(cx).abs_path())
        .collect();
    let root = selected_path(workspace, window, cx)
        .and_then(|path| roots.iter().find(|root| path.starts_with(root)).cloned())
        .or_else(|| roots.first().cloned());
    let Some(root) = root else {
        show_message(workspace, "Open a folder to set up deployment.", cx);
        return;
    };

    let path = root.join(CONFIG_PATH);
    let fs = workspace.app_state().fs.clone();
    cx.spawn_in(window, async move |workspace, cx| {
        if !fs.is_file(&path).await {
            if let Some(parent) = path.parent() {
                fs.create_dir(parent).await?;
            }
            fs.atomic_write(path.clone(), CONFIG_TEMPLATE.to_string())
                .await
                .context("creating the deployment config")?;
        }
        workspace
            .update_in(cx, |workspace, window, cx| {
                workspace.open_abs_path(path, OpenOptions::default(), window, cx)
            })?
            .await?;
        anyhow::Ok(())
    })
    .detach_and_log_err(cx);
}

/// Shows the engine's questions and messages in the workspace window.
fn show_requests(
    mut requests: mpsc::UnboundedReceiver<Request>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    cx.spawn_in(window, async move |workspace, cx| {
        while let Some(request) = requests.next().await {
            let handled = workspace.update_in(cx, |workspace, window, cx| {
                show_request(request, workspace, window, cx);
            });
            if handled.is_err() {
                break;
            }
        }
    })
    .detach();
}

pub(crate) fn show_request(
    request: Request,
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    match request {
        Request::Secret { request, reply } => {
            crate::secret_modal::open_window(request, reply, window.bounds(), cx);
        }
        Request::Choice {
            level,
            message,
            detail,
            answers,
            reply,
        } => {
            let level = match level {
                Level::Info => PromptLevel::Info,
                Level::Warning => PromptLevel::Warning,
                Level::Error => PromptLevel::Critical,
            };
            let answers: Vec<&str> = answers.iter().map(String::as_str).collect();
            let answer = window.prompt(level, &message, Some(&detail), &answers, cx);
            cx.background_spawn(async move {
                if let Ok(index) = answer.await {
                    reply.send(index).ok();
                }
            })
            .detach();
        }
        Request::Diff { old, new, reply } => {
            let open = FileDiffView::open(old, new, None, cx.weak_entity(), window, cx);
            cx.background_spawn(async move {
                open.await.log_err();
                reply.send(()).ok();
            })
            .detach();
        }
        Request::Notify { level, message } => {
            let toast = Toast::new(NotificationId::unique::<DeploymentToast>(), message);
            let toast = if level == Level::Info {
                toast.autohide()
            } else {
                toast
            };
            workspace.show_toast(toast, cx);
        }
    }
}

fn show_message(workspace: &mut Workspace, message: &str, cx: &mut Context<Workspace>) {
    workspace.show_toast(
        Toast::new(
            NotificationId::unique::<DeploymentToast>(),
            message.to_string(),
        )
        .autohide(),
        cx,
    );
}
