//! VEGA: Reload Window, like VS Code's "Developer: Reload Window".
//!
//! Rebuilds the window inside the running app instead of restarting it: the
//! layout is saved, a fresh workspace is opened on the *same* project (so
//! unsaved edits stay in memory and nothing asks to save), and the old window
//! closes. Crates with live state register a hook that runs before the swap:
//! the terminal panel parks its running terminals there so the restored panel
//! picks them up instead of starting new shells. Afterwards extensions are
//! reloaded and language servers restarted.

use std::rc::Rc;

use anyhow::Context as _;
use gpui::{App, Context, Entity, Global, Task, TaskExt as _, Window, WindowBounds};
use util::ResultExt as _;

use crate::persistence::WorkspaceDb;
use crate::{MultiWorkspace, Workspace, open_workspace_window};

type ReloadHook = Rc<dyn Fn(&Entity<Workspace>, &mut Window, &mut App) -> Task<()>>;

#[derive(Default)]
struct ReloadHooks(Vec<ReloadHook>);

impl Global for ReloadHooks {}

/// Runs `hook` before a window reloads, with the workspace that is going away.
/// The returned task should finish once its state is saved.
pub fn on_before_reload(
    hook: impl Fn(&Entity<Workspace>, &mut Window, &mut App) -> Task<()> + 'static,
    cx: &mut App,
) {
    cx.default_global::<ReloadHooks>().0.push(Rc::new(hook));
}

/// Reloads the window that holds `workspace`.
pub fn reload_window(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let old_window = window.window_handle();
    if let Some(multi) = old_window.downcast::<MultiWorkspace>()
        && multi
            .read(cx)
            .is_ok_and(|multi| multi.workspaces().count() > 1)
    {
        workspace.show_toast(
            crate::Toast::new(
                crate::notifications::NotificationId::unique::<ReloadHooks>(),
                "Reload Window works on a window with one project. Use Restart to reload everything.",
            ),
            cx,
        );
        return;
    }
    let Some(workspace_id) = workspace.database_id() else {
        return;
    };
    let project = workspace.project().clone();
    let app_state = workspace.app_state().clone();
    let bounds = window.window_bounds();
    let display = window.display(cx).and_then(|display| display.uuid().ok());

    let flushed = workspace.flush_serialization(window, cx);
    let hooks = cx
        .try_global::<ReloadHooks>()
        .map(|hooks| hooks.0.clone())
        .unwrap_or_default();
    let this = cx.entity();

    let db = WorkspaceDb::global(cx);
    cx.spawn(async move |_, cx| {
        // The hooks run once this action's update of the workspace is over,
        // so they can read it.
        let mut saving = vec![flushed];
        old_window.update(cx, |_, window, cx| {
            for hook in &hooks {
                saving.push(hook(&this, window, cx));
            }
        })?;
        futures::future::join_all(saving).await;
        let serialized = db.workspace_for_id(workspace_id);
        let mut options = cx.update(|cx| (app_state.build_window_options)(display, cx));
        options.window_bounds = Some(match bounds {
            WindowBounds::Windowed(bounds) => WindowBounds::Windowed(bounds),
            other => other,
        });
        let (new_window, new_workspace, opening_items) = open_workspace_window(
            options,
            {
                let project = project.clone();
                move |window, cx| Workspace::new(Some(workspace_id), project, app_state, window, cx)
            },
            serialized,
            Vec::new(),
            cx,
        )
        .await
        .context("reopening the window")?;
        new_window
            .update(cx, |_, window, cx| {
                new_workspace.update(cx, |_, cx| opening_items.open(window, cx))
            })?
            .await
            .log_err();
        old_window
            .update(cx, |_, window, _| window.remove_window())
            .log_err();
        new_window
            .update(cx, |_, window, cx| {
                window.activate_window();
                // What VS Code's reload restarts: extensions and language servers.
                if let Ok(action) = cx.build_action("zed::ReloadExtensions", None) {
                    window.dispatch_action(action, cx);
                }
                project.update(cx, |project, cx| {
                    project
                        .lsp_store()
                        .update(cx, |store, cx| store.restart_all_language_servers(cx));
                });
            })
            .log_err();
        anyhow::Ok(())
    })
    .detach_and_log_err(cx);
}
