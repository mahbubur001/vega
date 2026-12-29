//! File › Recent Projects in the menu bar, like PhpStorm's: each project with
//! its Git branch, without those that a window shows.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Action, App, Global, Menu, MenuItem, Task, TaskExt as _, WindowHandle};
use settings::Settings as _;
use util::ResultExt as _;
use workspace::{
    AppState, HistoryManager, MultiWorkspace, MultiWorkspaceEvent, OpenOptions,
    SerializedWorkspaceLocation, Workspace, WorkspaceDb, WorkspaceId,
};
use zed_actions::deployment::ReloadMenus;

use crate::{
    Project, RecentProject, activate, open_projects, open_recent_or_ask, opens_in_new_window,
    opens_new_window_by_default, recent_projects,
};

/// Several things happen at once when a project opens.
const REFRESH_DELAY: Duration = Duration::from_millis(100);

/// Opens a project from File › Recent Projects.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = projects, no_json, no_register)]
struct OpenRecentProject {
    id: WorkspaceId,
}

#[derive(Default)]
struct RecentMenu {
    projects: Rc<Vec<RecentProject>>,
    labels: Vec<String>,
    refresh: Option<Task<()>>,
}

impl Global for RecentMenu {}

pub(crate) fn init(cx: &mut App) {
    cx.set_global(RecentMenu::default());
    cx.on_action(|action: &OpenRecentProject, cx| {
        // The window that the menu belongs to is being updated.
        let id = action.id;
        cx.defer(move |cx| open(id, cx));
    });
    cx.observe_new(|_: &mut MultiWorkspace, window, cx| {
        cx.subscribe(&cx.entity(), |_, _, event: &MultiWorkspaceEvent, cx| {
            if matches!(event, MultiWorkspaceEvent::ActiveWorkspaceChanged { .. }) {
                refresh(cx);
            }
        })
        .detach();
        if let Some(window) = window {
            // Branches may have changed outside VEGA.
            cx.observe_window_activation(window, |_, window, cx| {
                if window.is_window_active() {
                    refresh(cx);
                }
            })
            .detach();
        }
    })
    .detach();
    cx.observe_new(|_: &mut Workspace, _, cx| {
        if let Some(history) = HistoryManager::global(cx) {
            cx.observe(&history, |_, _, cx| refresh(cx)).detach();
        }
        cx.on_release(|_, cx| refresh(cx)).detach();
        refresh(cx);
    })
    .detach();
}

/// The projects shown in a window. A window also keeps earlier projects open in
/// the background; the menu lists those, as a way back to them.
fn visible_projects(cx: &App) -> Vec<String> {
    cx.windows()
        .into_iter()
        .filter_map(|window| {
            let multi = window.downcast::<MultiWorkspace>()?.read(cx).ok()?;
            Some(Project::of_workspace(multi.workspace().read(cx), cx).key)
        })
        .collect()
}

/// Reads the projects again, and rebuilds the menu bar if they changed.
fn refresh(cx: &mut App) {
    // Only the app has a menu bar, tests don't.
    if !cx.has_global::<ReloadMenus>() {
        return;
    }
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(REFRESH_DELAY).await;
        let Some((db, fs, open)) = cx.update(|cx| {
            let fs = AppState::try_global(cx)?.fs.clone();
            let open = visible_projects(cx);
            Some((WorkspaceDb::global(cx), fs, open))
        }) else {
            return;
        };
        let projects = recent_projects(db, fs, open).await;
        cx.update(|cx| {
            let labels = labels(projects.iter().map(|recent| &recent.project));
            let menu = cx.global_mut::<RecentMenu>();
            let ids = |projects: &[RecentProject]| {
                projects
                    .iter()
                    .map(|recent| recent.recent.workspace_id)
                    .collect::<Vec<_>>()
            };
            let changed = menu.labels != labels || ids(&menu.projects) != ids(&projects);
            menu.projects = Rc::new(projects);
            menu.labels = labels;
            if changed && let Some(reload) = cx.try_global::<ReloadMenus>().cloned() {
                (reload.0)(cx);
            }
        });
    });
    cx.global_mut::<RecentMenu>().refresh = Some(task);
}

/// "name  [branch]", with the folder when two projects have the same name.
fn labels<'a>(projects: impl Iterator<Item = &'a Project> + Clone) -> Vec<String> {
    let mut count = HashMap::new();
    for project in projects.clone() {
        *count.entry(project.name.clone()).or_insert(0) += 1;
    }
    projects
        .map(|project| {
            let mut label = project.name.to_string();
            if count.get(&project.name).is_some_and(|count| *count > 1) {
                label.push_str(&format!(" ({})", project.path_label));
            }
            if let Some(branch) = &project.branch {
                label.push_str(&format!("  [{branch}]"));
            }
            label
        })
        .collect()
}

/// The submenu for the File menu.
pub fn recent_projects_menu(cx: &App) -> MenuItem {
    let mut items = Vec::new();
    if let Some(menu) = cx.try_global::<RecentMenu>() {
        for (recent, label) in menu.projects.iter().zip(&menu.labels) {
            let id = recent.recent.workspace_id;
            items.push(MenuItem::action(label.clone(), OpenRecentProject { id }));
        }
    }
    if !items.is_empty() {
        items.push(MenuItem::separator());
    }
    items.push(MenuItem::action(
        "Search Projects…",
        zed_actions::OpenRecent::default(),
    ));
    MenuItem::submenu(Menu::new("Recent Projects").items(items))
}

fn open(id: WorkspaceId, cx: &mut App) {
    let projects = cx.global::<RecentMenu>().projects.clone();
    let Some(recent) = projects
        .iter()
        .find(|recent| recent.recent.workspace_id == id)
    else {
        return;
    };
    // Opened since the menu was built.
    if let Some(open) = open_projects(None, cx)
        .into_iter()
        .find(|open| open.project.key == recent.project.key)
    {
        activate(&open, cx);
        return;
    }
    let window = cx
        .active_window()
        .and_then(|window| window.downcast::<MultiWorkspace>())
        .or_else(|| any_window(cx));
    if let Some(window) = window {
        window
            .update(cx, |multi, window, cx| {
                let workspace = multi.workspace().clone();
                let has_project = workspace
                    .read(cx)
                    .project()
                    .read(cx)
                    .visible_worktrees(cx)
                    .next()
                    .is_some();
                let new_window =
                    opens_in_new_window(has_project, opens_new_window_by_default(cx), false);
                open_recent_or_ask(&workspace.downgrade(), recent, new_window, window, cx);
            })
            .log_err();
        return;
    }
    // All windows are closed.
    let Some(app_state) = AppState::try_global(cx) else {
        return;
    };
    let paths = recent.recent.paths.paths().to_vec();
    match recent.recent.location.clone() {
        SerializedWorkspaceLocation::Local => {
            workspace::open_paths(&paths, app_state, OpenOptions::default(), cx)
                .detach_and_log_err(cx);
        }
        SerializedWorkspaceLocation::Remote(mut connection) => {
            if let remote::RemoteConnectionOptions::Ssh(connection) = &mut connection {
                ::recent_projects::RemoteSettings::get_global(cx)
                    .fill_connection_options_from_settings(connection);
            }
            cx.spawn(async move |cx| {
                ::recent_projects::open_remote_project(
                    connection,
                    paths,
                    app_state,
                    OpenOptions::default(),
                    cx,
                )
                .await
            })
            .detach_and_log_err(cx);
        }
    }
}

fn any_window(cx: &App) -> Option<WindowHandle<MultiWorkspace>> {
    cx.windows()
        .into_iter()
        .find_map(|window| window.downcast::<MultiWorkspace>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_have_the_branch_and_tell_equal_names_apart() {
        let project =
            |name: &'static str, path: &'static str, branch: Option<&'static str>| Project {
                name: name.into(),
                key: path.into(),
                local_root: None,
                path_label: path.into(),
                branch: branch.map(Into::into),
            };
        let projects = [
            project("shop", "~/a/shop", Some("main")),
            project("notes", "~/notes", None),
            project("shop", "~/b/shop", None),
        ];
        assert_eq!(
            labels(projects.iter()),
            ["shop (~/a/shop)  [main]", "notes", "shop (~/b/shop)"]
        );
    }
}
