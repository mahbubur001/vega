//! The Project widget on the left of the title bar, like PhpStorm's: the
//! project icon (initials on a colour, or `.idea/icon.svg`), its name and a
//! ⌄. Its popup lists "Open…" and "Clone Repository…", then "Open Projects"
//! (every window) and "Recent Projects", each with its path and Git branch;
//! typing filters the list. A right-click offers "Change Project Color",
//! "Set Custom Project Icon…" and "Show Project Gradient". A window without a
//! project has the same popup. File › Recent Projects is in `menu_bar.rs`.

mod looks;
mod menu_bar;
mod open_project_dialog;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs::Fs;
use gpui::{
    AnyElement, App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    PathPromptOptions, Render, SharedString, Subscription, Task, TaskExt as _, WeakEntity, Window,
    WindowHandle, prelude::*, px, rems,
};
use picker::{ErasedEditor, Picker, PickerDelegate};
use remote::RemoteConnectionOptions;
use settings::{DefaultOpenBehavior, Settings as _};
use ui::{
    ButtonLike, ContextMenu, HighlightedLabel, Icon, IconName, IconPosition, IconSize, Label,
    LabelSize, ListItem, ListItemSpacing, PopoverMenu, Tooltip, prelude::*, right_click_menu,
};
use util::ResultExt as _;
use util::paths::PathExt as _;
use workspace::notifications::DetachAndPromptErr as _;
use workspace::vega_open_project::{OpenProjectChoice, ask_how_to_open, attach};
use workspace::{
    MultiWorkspace, OpenMode, OpenOptions, RecentWorkspace, SerializedWorkspaceLocation, Workspace,
    WorkspaceDb, WorkspaceSettings,
};

pub use menu_bar::recent_projects_menu;

const AVATAR_SIZE: f32 = 20.;
const RECENT_LIMIT: usize = 50;

struct Project {
    name: SharedString,
    /// The key the colour is saved under: the first folder.
    key: String,
    /// The first folder when it is on this machine (for `.idea/icon.svg`).
    local_root: Option<PathBuf>,
    path_label: SharedString,
    branch: Option<SharedString>,
}

impl Project {
    fn of_workspace(workspace: &Workspace, cx: &App) -> Self {
        let project = workspace.project().read(cx);
        let roots = workspace.root_paths(cx);
        let name = project
            .visible_worktrees(cx)
            .map(|worktree| worktree.read(cx).root_name_str().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let branch = project.active_repository(cx).and_then(|repository| {
            repository
                .read(cx)
                .branch
                .as_ref()
                .map(|branch| SharedString::from(branch.name().to_string()))
        });
        let first = roots.first().map(|root| root.to_path_buf());
        let path_label = match project.remote_connection_options(cx) {
            Some(connection) => remote_label(&connection, first.as_deref()),
            None => first
                .as_ref()
                .map(|root| root.compact().to_string_lossy().to_string())
                .unwrap_or_default()
                .into(),
        };
        Self {
            name: name.into(),
            key: first
                .as_ref()
                .map(|root| root.to_string_lossy().to_string())
                .unwrap_or_default(),
            local_root: first.filter(|_| project.is_local()),
            path_label,
            branch,
        }
    }
}

fn remote_label(connection: &RemoteConnectionOptions, path: Option<&Path>) -> SharedString {
    let path = path
        .map(|path| path.to_string_lossy().to_string())
        .unwrap_or_default();
    format!("{}: {path}", connection.display_name()).into()
}

/// Lets the trust window show a project's icon.
pub fn init(cx: &mut App) {
    cx.set_global(workspace::vega_trust::ProjectIcon(
        |name, path, is_local, size, cx| {
            let color = looks::color(&path.to_string_lossy(), cx);
            looks::avatar(name, color, is_local.then_some(path), size, cx)
        },
    ));
    menu_bar::init(cx);
    open_project_dialog::init(cx);
}

// ---- the title bar widget -----------------------------------------------------------------------

/// The Project widget for the title bar.
pub fn widget(workspace: &Entity<Workspace>, name: SharedString, cx: &mut App) -> AnyElement {
    let project = Project::of_workspace(workspace.read(cx), cx);
    let color = looks::assign_color(&project.key, cx);
    let avatar = looks::avatar(
        &name,
        color,
        project.local_root.as_deref(),
        px(AVATAR_SIZE - 2.),
        cx,
    );
    let tooltip = project.path_label.clone();
    let weak = workspace.downgrade();
    let focus_handle = workspace.read(cx).focus_handle(cx);

    let popover = PopoverMenu::new("vega-project-popup")
        .menu(move |window, cx| Some(ProjectPopup::build(weak.clone(), window, cx)))
        .trigger_with_tooltip(
            ButtonLike::new("vega-project-widget").child(
                h_flex()
                    .gap_1p5()
                    .child(avatar)
                    .child(Label::new(name.clone()).size(LabelSize::Small))
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    ),
            ),
            move |_, cx| Tooltip::simple(tooltip.clone(), cx),
        )
        .anchor(gpui::Anchor::TopLeft);

    let key = project.key;
    let local_root = project.local_root;
    right_click_menu("vega-project-widget-menu")
        .trigger(move |_, _, _| popover)
        .menu(move |window, cx| {
            context_menu(
                key.clone(),
                local_root.clone(),
                focus_handle.clone(),
                window,
                cx,
            )
        })
        .into_any_element()
}

/// The widget of a window without a project: the same popup.
pub fn empty_widget(workspace: &Entity<Workspace>, label: SharedString) -> AnyElement {
    let weak = workspace.downgrade();
    PopoverMenu::new("vega-project-popup")
        .menu(move |window, cx| Some(ProjectPopup::build(weak.clone(), window, cx)))
        .trigger_with_tooltip(
            ButtonLike::new("vega-project-widget").child(
                h_flex()
                    .gap_1p5()
                    .child(Label::new(label).size(LabelSize::Small).color(Color::Muted))
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    ),
            ),
            |_, cx| Tooltip::for_action("Recent Projects", &zed_actions::OpenRecent::default(), cx),
        )
        .anchor(gpui::Anchor::TopLeft)
        .into_any_element()
}

/// PhpStorm's VCS widget for a project without a repository: "Version
/// Control" with a menu to create one.
pub fn version_control_widget() -> AnyElement {
    PopoverMenu::new("vega-version-control-menu")
        .menu(move |window, cx| {
            Some(ContextMenu::build(window, cx, |menu, _, _| {
                menu.action("Create Git Repository…", Box::new(git::Init))
            }))
        })
        .trigger_with_tooltip(
            ButtonLike::new("vega-version-control").child(
                h_flex()
                    .gap_1()
                    .child(
                        Icon::new(IconName::GitBranch)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child(
                        Label::new("Version Control")
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    ),
            ),
            |_, cx| Tooltip::simple("Configure a version control for the project", cx),
        )
        .anchor(gpui::Anchor::TopLeft)
        .into_any_element()
}

/// The project colour fading out from the left of the title bar, or `None`
/// when "Show Project Gradient" is off. Draw it behind the left items, at
/// [`gradient_width`].
pub fn title_bar_gradient(workspace: &Entity<Workspace>, cx: &mut App) -> Option<gpui::Background> {
    if !looks::gradient_shown(cx) {
        return None;
    }
    let key = Project::of_workspace(workspace.read(cx), cx).key;
    let color = looks::assign_color(&key, cx);
    Some(looks::toolbar_gradient(color, cx))
}

pub fn gradient_width() -> gpui::Pixels {
    looks::TITLE_BAR_GRADIENT_WIDTH
}

/// PhpStorm's main-toolbar right-click menu, the project part of it.
fn context_menu(
    key: String,
    local_root: Option<PathBuf>,
    _focus_handle: FocusHandle,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ContextMenu> {
    let current = looks::assign_color(&key, cx);
    let gradient = looks::gradient_shown(cx);
    let has_icon = local_root
        .as_deref()
        .is_some_and(|root| !looks::custom_icon_files(root).is_empty());
    ContextMenu::build(window, cx, move |menu, _, _| {
        let color_key = key.clone();
        let menu = menu.submenu("Change Project Color", move |mut menu, _, _| {
            for ix in looks::MENU_ORDER {
                let swatch = &looks::PALETTE[ix];
                let label: SharedString = if ix == current {
                    format!("{} (Current)", swatch.name).into()
                } else {
                    swatch.name.into()
                };
                let key = color_key.clone();
                menu = menu.custom_entry(
                    move |_, _| {
                        h_flex()
                            .gap_2()
                            .child(looks::swatch_square(ix, px(12.)))
                            .child(Label::new(label.clone()))
                            .into_any_element()
                    },
                    move |_, cx| {
                        looks::set_color(&key, ix, cx);
                        cx.refresh_windows();
                    },
                );
            }
            menu
        });
        let menu = match local_root.clone() {
            Some(root) => {
                let pick_root = root.clone();
                menu.entry("Set Custom Project Icon…", None, move |_, cx| {
                    set_custom_icon(pick_root.clone(), cx)
                })
                .when(has_icon, |menu| {
                    menu.entry("Remove Custom Project Icon", None, move |_, cx| {
                        for file in looks::custom_icon_files(&root) {
                            std::fs::remove_file(file).log_err();
                        }
                        looks::forget_icons(cx);
                        cx.refresh_windows();
                    })
                })
            }
            None => menu,
        };
        menu.toggleable_entry(
            "Show Project Gradient",
            gradient,
            IconPosition::Start,
            None,
            move |_, cx| {
                looks::set_gradient_shown(!gradient, cx);
                cx.refresh_windows();
            },
        )
    })
}

/// "Set Custom Project Icon…": the chosen SVG or PNG is copied to
/// `.idea/icon.svg` (or `.png`), where PhpStorm looks for it too.
fn set_custom_icon(root: PathBuf, cx: &mut App) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Choose SVG File".into()),
    });
    cx.spawn(async move |cx| {
        let Some(path) = chosen.await.ok()?.log_err()??.into_iter().next() else {
            return None;
        };
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_lowercase)
            .filter(|extension| extension == "svg" || extension == "png")?;
        let idea = root.join(".idea");
        std::fs::create_dir_all(&idea).log_err()?;
        std::fs::copy(&path, idea.join(format!("icon.{extension}"))).log_err()?;
        cx.update(|cx| {
            looks::forget_icons(cx);
            cx.refresh_windows();
        });
        Some(())
    })
    .detach();
}

// ---- the popup ----------------------------------------------------------------------------------

pub struct ProjectPopup {
    picker: Entity<Picker<ProjectPopupDelegate>>,
    _subscription: Subscription,
}

impl ProjectPopup {
    fn build(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let open = open_projects(Some(window), cx);
            let fs = workspace
                .upgrade()
                .map(|workspace| workspace.read(cx).app_state().fs.clone());
            let has_project = open.iter().any(|open| open.workspace == workspace);
            let delegate = ProjectPopupDelegate {
                has_project,
                workspace,
                open,
                recent: Vec::new(),
                rows: Vec::new(),
                selected: 0,
                query: String::new(),
            };
            let picker = cx.new(|cx| {
                let mut picker = Picker::list(delegate, window, cx)
                    .initial_width(rems(24.))
                    .max_height(rems(34.))
                    .show_scrollbar(true);
                picker.refresh(window, cx);
                picker
            });
            if let Some(fs) = fs {
                load_recent(picker.clone(), fs, window, cx);
            }
            picker.focus_handle(cx).focus(window, cx);
            let _subscription = cx.subscribe(&picker, |_, _, _: &DismissEvent, cx| {
                cx.emit(DismissEvent);
            });
            Self {
                picker,
                _subscription,
            }
        })
    }
}

impl EventEmitter<DismissEvent> for ProjectPopup {}

impl Focusable for ProjectPopup {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl Render for ProjectPopup {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("VegaProjectPopup")
            .child(self.picker.clone())
    }
}

struct OpenProject {
    project: Project,
    window: WindowHandle<MultiWorkspace>,
    workspace: WeakEntity<Workspace>,
}

struct RecentProject {
    project: Project,
    recent: RecentWorkspace,
}

/// The projects open in any window.
///
/// `current` is the window being updated: it can't be read through its handle
/// at this point, only through its root view.
fn open_projects(current: Option<&Window>, cx: &App) -> Vec<OpenProject> {
    let mut open = Vec::new();
    for window in cx.windows() {
        let Some(window) = window.downcast::<MultiWorkspace>() else {
            continue;
        };
        let multi = if let Some(current) =
            current.filter(|current| window.window_id() == current.window_handle().window_id())
        {
            match current.root::<MultiWorkspace>().flatten() {
                Some(root) => root.read(cx),
                None => continue,
            }
        } else {
            match window.read(cx) {
                Ok(multi) => multi,
                Err(_) => continue,
            }
        };
        for workspace in multi.workspaces() {
            let project = Project::of_workspace(workspace.read(cx), cx);
            if project.key.is_empty() {
                continue;
            }
            open.push(OpenProject {
                project,
                window,
                workspace: workspace.downgrade(),
            });
        }
    }
    open
}

fn load_recent(
    picker: Entity<Picker<ProjectPopupDelegate>>,
    fs: Arc<dyn Fs>,
    window: &mut Window,
    cx: &mut App,
) {
    let db = WorkspaceDb::global(cx);
    let open_keys: Vec<String> = picker
        .read(cx)
        .delegate
        .open
        .iter()
        .map(|open| open.project.key.clone())
        .collect();
    window
        .spawn(cx, async move |cx| {
            let recent = recent_projects(db, fs, open_keys).await;
            picker
                .update_in(cx, |picker, window, cx| {
                    picker.delegate.recent = recent;
                    picker.refresh(window, cx);
                })
                .log_err();
        })
        .detach();
}

/// The recent projects, without those in `open_keys`.
async fn recent_projects(
    db: WorkspaceDb,
    fs: Arc<dyn Fs>,
    open_keys: Vec<String>,
) -> Vec<RecentProject> {
    let workspaces = db
        .recent_project_workspaces(fs.as_ref())
        .await
        .log_err()
        .unwrap_or_default();
    let mut recent = Vec::new();
    for workspace in workspaces {
        let paths = workspace.paths.paths().to_vec();
        let Some(first) = paths.first().cloned() else {
            continue;
        };
        let key = first.to_string_lossy().to_string();
        if open_keys.contains(&key) {
            continue;
        }
        let name = paths
            .iter()
            .filter_map(|path| path.file_name())
            .map(|name| name.to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let (local_root, path_label, branch) = match &workspace.location {
            SerializedWorkspaceLocation::Local => (
                Some(first.clone()),
                first.compact().to_string_lossy().to_string().into(),
                head_branch(fs.as_ref(), &first).await,
            ),
            SerializedWorkspaceLocation::Remote(connection) => {
                (None, remote_label(connection, Some(&first)), None)
            }
        };
        recent.push(RecentProject {
            project: Project {
                name: name.into(),
                key,
                local_root,
                path_label,
                branch,
            },
            recent: workspace,
        });
        if recent.len() == RECENT_LIMIT {
            break;
        }
    }
    recent
}

/// The branch checked out in a folder on this machine, from `.git/HEAD`.
async fn head_branch(fs: &dyn Fs, root: &Path) -> Option<SharedString> {
    let head = fs.load(&root.join(".git").join("HEAD")).await.ok()?;
    let branch = head.trim().strip_prefix("ref: refs/heads/")?;
    Some(branch.to_string().into())
}

#[derive(Clone, Copy)]
enum Command {
    Open,
    CloneRepository,
    RemoteProjects,
}

impl Command {
    const ALL: [Command; 3] = [
        Command::Open,
        Command::CloneRepository,
        Command::RemoteProjects,
    ];

    fn label(self) -> &'static str {
        match self {
            Command::Open => "Open…",
            Command::CloneRepository => "Clone Repository…",
            Command::RemoteProjects => "Remote Projects…",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Command::Open => IconName::FolderOpen,
            Command::CloneRepository => IconName::GitBranch,
            Command::RemoteProjects => IconName::Server,
        }
    }
}

enum Row {
    Command(Command, Vec<usize>),
    Header(&'static str),
    Open(usize, Vec<usize>),
    Recent(usize, Vec<usize>),
}

struct ProjectPopupDelegate {
    /// Without one, a project opens in this window, and the search field is
    /// always shown.
    has_project: bool,
    workspace: WeakEntity<Workspace>,
    open: Vec<OpenProject>,
    recent: Vec<RecentProject>,
    rows: Vec<Row>,
    selected: usize,
    query: String,
}

/// PhpStorm's speed search: a case-insensitive match in the name (highlighted)
/// or in the path.
fn matches(query: &str, name: &str, path: &str) -> Option<Vec<usize>> {
    if query.is_empty() {
        return Some(Vec::new());
    }
    let query = query.to_lowercase();
    if let Some(start) = name.to_lowercase().find(&query) {
        return Some(
            name.char_indices()
                .map(|(ix, _)| ix)
                .filter(|ix| (start..start + query.len()).contains(ix))
                .collect(),
        );
    }
    path.to_lowercase().contains(&query).then(Vec::new)
}

/// Asks how to open a recent project, unless it's for a new window anyway.
fn open_recent_or_ask(
    workspace: &WeakEntity<Workspace>,
    recent: &RecentProject,
    new_window: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let name = recent.project.name.clone();
    let recent = recent.recent.clone();
    if new_window {
        open_recent(workspace, &recent, true, window, cx);
        return;
    }
    let handle = workspace.clone();
    let is_local = matches!(recent.location, SerializedWorkspaceLocation::Local);
    ask_how_to_open(
        workspace,
        name,
        is_local,
        window,
        cx,
        move |choice, window, cx| match choice {
            OpenProjectChoice::Attach => {
                attach(&handle, recent.paths.paths().to_vec(), window, cx);
            }
            OpenProjectChoice::NewWindow => open_recent(&handle, &recent, true, window, cx),
            OpenProjectChoice::ThisWindow => open_recent(&handle, &recent, false, window, cx),
        },
    );
}

/// Opens a recent project, in this window unless `new_window`.
fn open_recent(
    workspace: &WeakEntity<Workspace>,
    recent: &RecentWorkspace,
    new_window: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(workspace) = workspace.upgrade() else {
        return;
    };
    let paths = recent.paths.paths().to_vec();
    match recent.location.clone() {
        SerializedWorkspaceLocation::Local => {
            if new_window {
                workspace.update(cx, |workspace, cx| {
                    workspace
                        .open_workspace_for_paths(OpenMode::NewWindow, paths, window, cx)
                        .detach_and_prompt_err("Failed to open project", window, cx, |_, _, _| {
                            None
                        });
                });
            } else if let Some(handle) = window.window_handle().downcast::<MultiWorkspace>() {
                cx.defer(move |cx| {
                    if let Some(task) = handle
                        .update(cx, |multi, window, cx| {
                            multi.open_project(paths, OpenMode::Activate, window, cx)
                        })
                        .log_err()
                    {
                        task.detach_and_log_err(cx);
                    }
                });
            }
        }
        SerializedWorkspaceLocation::Remote(mut connection) => {
            let app_state = workspace.read(cx).app_state().clone();
            let requesting_window = if new_window {
                None
            } else {
                window.window_handle().downcast::<MultiWorkspace>()
            };
            if let RemoteConnectionOptions::Ssh(connection) = &mut connection {
                recent_projects::RemoteSettings::get_global(cx)
                    .fill_connection_options_from_settings(connection);
            }
            let open_options = OpenOptions {
                requesting_window,
                ..Default::default()
            };
            window
                .spawn(cx, async move |cx| {
                    recent_projects::open_remote_project(
                        connection,
                        paths,
                        app_state,
                        open_options,
                        cx,
                    )
                    .await
                })
                .detach_and_prompt_err("Failed to open project", window, cx, |_, _, _| None);
        }
    }
}

/// A project's icon, name, path and branch.
fn project_row(project: &Project, positions: &[usize], cx: &mut App) -> Div {
    let color = looks::color(&project.key, cx);
    let avatar = looks::avatar(
        &project.name,
        color,
        project.local_root.as_deref(),
        px(AVATAR_SIZE),
        cx,
    );
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_2()
        .child(div().pt_0p5().child(avatar))
        .child(
            v_flex()
                .min_w_0()
                .flex_1()
                .child(HighlightedLabel::new(project.name.clone(), positions.to_vec()).truncate())
                .child(
                    Label::new(project.path_label.clone())
                        .size(LabelSize::XSmall)
                        .color(Color::Muted)
                        .truncate(),
                )
                .when_some(project.branch.clone(), |this, branch| {
                    this.child(
                        h_flex()
                            .gap_1()
                            .min_w_0()
                            .child(
                                Icon::new(IconName::GitBranch)
                                    .size(IconSize::XSmall)
                                    .color(Color::Muted),
                            )
                            .child(
                                Label::new(branch)
                                    .size(LabelSize::XSmall)
                                    .color(Color::Muted)
                                    .truncate(),
                            ),
                    )
                }),
        )
}

/// Brings an open project to the front.
fn activate(open: &OpenProject, cx: &mut App) {
    let handle = open.window;
    let target = open.workspace.clone();
    cx.defer(move |cx| {
        handle
            .update(cx, |multi, window, cx| {
                if let Some(workspace) = target.upgrade() {
                    multi.activate(workspace, None, window, cx);
                }
                window.activate_window();
            })
            .log_err();
    });
}

fn opens_new_window_by_default(cx: &App) -> bool {
    matches!(
        WorkspaceSettings::get_global(cx).default_open_behavior,
        DefaultOpenBehavior::NewWindow
    )
}

/// A window without a project is there to be filled.
fn opens_in_new_window(has_project: bool, by_default: bool, secondary: bool) -> bool {
    (has_project && by_default) != secondary
}

impl ProjectPopupDelegate {
    fn build_rows(&mut self) {
        let query = self.query.trim().to_string();
        let mut rows = Vec::new();
        for command in Command::ALL {
            if let Some(positions) = matches(&query, command.label(), "") {
                rows.push(Row::Command(command, positions));
            }
        }
        let open: Vec<Row> = self
            .open
            .iter()
            .enumerate()
            .filter_map(|(ix, open)| {
                matches(&query, &open.project.name, &open.project.path_label)
                    .map(|positions| Row::Open(ix, positions))
            })
            .collect();
        if !open.is_empty() {
            rows.push(Row::Header("Open Projects"));
            rows.extend(open);
        }
        let recent: Vec<Row> = self
            .recent
            .iter()
            .enumerate()
            .filter_map(|(ix, recent)| {
                matches(&query, &recent.project.name, &recent.project.path_label)
                    .map(|positions| Row::Recent(ix, positions))
            })
            .collect();
        if !recent.is_empty() {
            rows.push(Row::Header("Recent Projects"));
            rows.extend(recent);
        }
        self.rows = rows;
        let first_project = self
            .rows
            .iter()
            .position(|row| matches!(row, Row::Open(..) | Row::Recent(..)));
        let first = self
            .rows
            .iter()
            .position(|row| !matches!(row, Row::Header(_)));
        self.selected = if query.is_empty() {
            first.unwrap_or(0)
        } else {
            first_project.or(first).unwrap_or(0)
        };
    }

    fn open_in_new_window(&self, secondary: bool, cx: &App) -> bool {
        opens_in_new_window(self.has_project, opens_new_window_by_default(cx), secondary)
    }

    fn open_recent(&self, ix: usize, secondary: bool, window: &mut Window, cx: &mut App) {
        if let Some(recent) = self.recent.get(ix) {
            let new_window = self.open_in_new_window(secondary, cx);
            open_recent_or_ask(&self.workspace, recent, new_window, window, cx);
        }
    }

    fn render_project(
        &self,
        ix: usize,
        project: &Project,
        positions: &[usize],
        selected: bool,
        cx: &mut App,
    ) -> AnyElement {
        ListItem::new(ix)
            .inset(true)
            .spacing(ListItemSpacing::Sparse)
            .toggle_state(selected)
            .child(project_row(project, positions, cx))
            .into_any_element()
    }
}

impl EventEmitter<DismissEvent> for ProjectPopupDelegate {}

impl PickerDelegate for ProjectPopupDelegate {
    type ListItem = AnyElement;

    fn name() -> &'static str {
        "project widget"
    }

    fn placeholder_text(&self, _: &mut Window, _: &mut App) -> Arc<str> {
        "Search projects".into()
    }

    fn match_count(&self) -> usize {
        self.rows.len()
    }

    fn selected_index(&self) -> usize {
        self.selected
    }

    fn set_selected_index(&mut self, ix: usize, _: &mut Window, _: &mut Context<Picker<Self>>) {
        self.selected = ix;
    }

    fn can_select(&self, ix: usize, _: &mut Window, _: &mut Context<Picker<Self>>) -> bool {
        !matches!(self.rows.get(ix), Some(Row::Header(_)))
    }

    fn no_matches_text(&self, _: &mut Window, _: &mut App) -> Option<SharedString> {
        Some("Nothing found".into())
    }

    fn update_matches(
        &mut self,
        query: String,
        _: &mut Window,
        _: &mut Context<Picker<Self>>,
    ) -> Task<()> {
        self.query = query;
        self.build_rows();
        Task::ready(())
    }

    /// No search field until something is typed, like PhpStorm's speed search.
    fn render_editor(
        &self,
        editor: &Arc<dyn ErasedEditor>,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Div> {
        let editor = editor.render(window, cx);
        Some(if self.query.is_empty() && self.has_project {
            div().h_0().overflow_hidden().child(editor)
        } else {
            h_flex()
                .px_2()
                .py_1()
                .gap_1p5()
                .border_b_1()
                .border_color(cx.theme().colors().border_variant)
                .child(
                    Icon::new(IconName::MagnifyingGlass)
                        .size(IconSize::Small)
                        .color(Color::Muted),
                )
                .child(div().flex_1().child(editor))
        })
    }

    fn confirm(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        match self.rows.get(self.selected) {
            Some(Row::Command(command, _)) => {
                let action: Box<dyn gpui::Action> = match command {
                    Command::Open => Box::new(workspace::Open {
                        create_new_window: None,
                    }),
                    Command::CloneRepository => Box::new(git::Clone),
                    Command::RemoteProjects => Box::new(zed_actions::OpenRemote::default()),
                };
                window.dispatch_action(action, cx);
            }
            Some(Row::Open(ix, _)) => {
                let Some(open) = self.open.get(*ix) else {
                    return;
                };
                activate(open, cx);
            }
            Some(Row::Recent(ix, _)) => self.open_recent(*ix, secondary, window, cx),
            Some(Row::Header(_)) | None => return,
        }
        cx.emit(DismissEvent);
    }

    fn dismissed(&mut self, _: &mut Window, _: &mut Context<Picker<Self>>) {}

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        _: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        match self.rows.get(ix)? {
            Row::Command(command, positions) => Some(
                ListItem::new(ix)
                    .inset(true)
                    .spacing(ListItemSpacing::Sparse)
                    .toggle_state(selected)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Icon::new(command.icon())
                                    .size(IconSize::Small)
                                    .color(Color::Muted),
                            )
                            .child(HighlightedLabel::new(command.label(), positions.clone())),
                    )
                    .into_any_element(),
            ),
            Row::Header(title) => Some(
                h_flex()
                    .w_full()
                    .px_2()
                    .pt_1p5()
                    .pb_0p5()
                    .gap_2()
                    .child(
                        Label::new(*title)
                            .size(LabelSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child(div().flex_1().h_px().bg(cx.theme().colors().border_variant))
                    .into_any_element(),
            ),
            Row::Open(project_ix, positions) => {
                let open = self.open.get(*project_ix)?;
                Some(self.render_project(ix, &open.project, positions, selected, cx))
            }
            Row::Recent(project_ix, positions) => {
                let recent = self.recent.get(*project_ix)?;
                Some(self.render_project(ix, &recent.project, positions, selected, cx))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{matches, opens_in_new_window};

    #[test]
    fn speed_search_matches_name_then_path() {
        assert_eq!(matches("", "vega", "~/dev/vega"), Some(vec![]));
        assert_eq!(matches("EG", "vega", "~/dev/vega"), Some(vec![1, 2]));
        assert_eq!(matches("dev", "vega", "~/dev/vega"), Some(vec![]));
        assert_eq!(matches("zzz", "vega", "~/dev/vega"), None);
    }

    #[test]
    fn a_window_without_a_project_is_reused() {
        assert!(!opens_in_new_window(false, true, false));
        assert!(opens_in_new_window(false, true, true));
        assert!(opens_in_new_window(true, true, false));
        assert!(!opens_in_new_window(true, false, false));
    }
}
