//! VEGA: PhpStorm's question when a project is opened from a window that has
//! one: in a new window, in this window, or attached to the open project. The
//! setting `default_open_behavior` can answer it for good.

use std::path::PathBuf;

use gpui::{App, Context, Global, SharedString, WeakEntity, Window};
use settings::{DefaultOpenBehavior, Settings as _};
use util::ResultExt as _;

use crate::{MultiWorkspace, OpenOptions, OpenVisible, PathList, Workspace, WorkspaceSettings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenProjectChoice {
    /// Add its folders to the project of this window.
    Attach,
    NewWindow,
    ThisWindow,
}

pub type OnOpenProjectChoice = Box<dyn FnOnce(OpenProjectChoice, &mut Window, &mut App)>;

pub struct OpenProjectQuestion {
    pub project: SharedString,
    pub can_attach: bool,
    pub on_choice: OnOpenProjectChoice,
}

/// Shows the question. Set by `vega_project_popup`, which depends on this crate.
#[derive(Clone, Copy)]
pub struct OpenProjectPrompt(
    pub fn(&mut Workspace, OpenProjectQuestion, &mut Window, &mut Context<Workspace>),
);

impl Global for OpenProjectPrompt {}

/// Asks how to open `project`, which would otherwise open in this window.
/// Without a need to ask, the answer is this window. Not called on Cancel.
pub fn ask_how_to_open(
    workspace: &WeakEntity<Workspace>,
    project: SharedString,
    is_local: bool,
    window: &mut Window,
    cx: &mut App,
    on_choice: impl FnOnce(OpenProjectChoice, &mut Window, &mut App) + 'static,
) {
    let prompt = cx.try_global::<OpenProjectPrompt>().copied();
    let asks = WorkspaceSettings::get_global(cx).default_open_behavior == DefaultOpenBehavior::Ask;
    let open_project = workspace.upgrade().and_then(|workspace| {
        let project = workspace.read(cx).project().read(cx);
        project.visible_worktrees(cx).next()?;
        Some(project.is_local())
    });
    let (Some(OpenProjectPrompt(prompt)), true, Some(open_is_local)) = (prompt, asks, open_project)
    else {
        on_choice(OpenProjectChoice::ThisWindow, window, cx);
        return;
    };
    let question = OpenProjectQuestion {
        project,
        can_attach: is_local && open_is_local,
        on_choice: Box::new(on_choice),
    };
    let workspace = workspace.clone();
    // The list the project was chosen in may still be open.
    window.defer(cx, move |window, cx| {
        workspace
            .update(cx, |workspace, cx| prompt(workspace, question, window, cx))
            .log_err();
    });
}

/// Adds folders to the project of this window.
pub fn attach(
    workspace: &WeakEntity<Workspace>,
    paths: Vec<PathBuf>,
    window: &mut Window,
    cx: &mut App,
) {
    let handle = workspace.clone();
    let Some(task) = workspace
        .update(cx, |workspace, cx| {
            let options = OpenOptions {
                visible: Some(OpenVisible::All),
                ..Default::default()
            };
            workspace.open_paths(paths, options, None, window, cx)
        })
        .log_err()
    else {
        return;
    };
    cx.spawn(async move |cx| {
        for result in task.await.into_iter().flatten() {
            if let Err(error) = result {
                handle
                    .update(cx, |workspace, cx| workspace.show_error(error, cx))
                    .log_err();
            }
        }
    })
    .detach();
}

/// Brings the project to the front if any window has it open.
pub(crate) fn activate_if_open(paths: &[PathBuf], window: &Window, cx: &mut App) -> bool {
    let paths = PathList::new(paths);
    let found = cx.windows().into_iter().find_map(|handle| {
        let handle = handle.downcast::<MultiWorkspace>()?;
        // The window being updated can only be read through its root view.
        let multi = if handle.window_id() == window.window_handle().window_id() {
            window.root::<MultiWorkspace>().flatten()?.read(cx)
        } else {
            handle.read(cx).ok()?
        };
        Some((handle, multi.workspace_for_paths(&paths, None, cx)?))
    });
    let Some((handle, workspace)) = found else {
        return false;
    };
    cx.defer(move |cx| {
        handle
            .update(cx, |multi, window, cx| {
                multi.activate(workspace, None, window, cx);
                window.activate_window();
            })
            .log_err();
    });
    true
}
