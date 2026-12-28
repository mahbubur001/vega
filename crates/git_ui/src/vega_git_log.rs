//! VEGA: PhpStorm's Git tool window: a tree of branches and tags beside the
//! Log, and a History tab for each file it was opened for.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use collections::HashSet;
use db::kvp::KeyValueStore;
use editor::{Editor, EditorEvent};
use git::repository::{Branch, LogSource, RepoPath};
use gpui::{
    Action, Anchor, App, Context, DismissEvent, DragMoveEvent, Entity, EventEmitter, FocusHandle,
    Focusable, Global, MouseButton, MouseDownEvent, Pixels, Point, Render, Subscription, Task,
    UniformListScrollHandle, WeakEntity, Window, actions, anchored, deferred, px, uniform_list,
};
use project::git_store::{GitStore, GitStoreEvent, RepositoryEvent, RepositoryId};
use ui::{ContextMenu, Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::Workspace;
use workspace::dock::{DockPosition, Panel, PanelEvent};

use crate::git_graph::GitGraph;
use crate::git_graph::vega_log::{chevron, short_ref_name};
use crate::vega_git_actions::{GitActions, GitRef, RefKind};
use crate::{vega_favorites, vega_git_commands};

actions!(
    git_log,
    [
        /// Opens the Git window with the log, or hides it.
        ToggleFocus,
        /// Opens the menu of the selected commit at the mouse pointer.
        ShowCommitMenu,
        /// Selects the commit above as well.
        SelectPreviousToo,
        /// Selects the commit below as well.
        SelectNextToo,
    ]
);

const DOCK_POSITION_KEY: &str = "vega_git_log_dock_position";
const HEAD: &str = "HEAD";
const ROW_HEIGHT: Pixels = px(22.);
const MIN_TREE_WIDTH: Pixels = px(130.);

/// Set once `init` gives every workspace the Git window.
struct HasGitLog;

impl Global for HasGitLog {}

pub(crate) fn is_available(cx: &App) -> bool {
    cx.has_global::<HasGitLog>()
}

pub fn init(cx: &mut App) {
    cx.set_global(HasGitLog);
    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        let Some(window) = window else {
            return;
        };
        let git_store = workspace.project().read(cx).git_store().clone();
        let weak_workspace = cx.weak_entity();
        let panel = cx.new(|cx| GitLogPanel::new(git_store, weak_workspace, window, cx));
        workspace.add_panel(panel, window, cx);
        workspace.register_action(|workspace, _: &ToggleFocus, window, cx| {
            workspace.toggle_panel_focus::<GitLogPanel>(window, cx);
        });
    })
    .detach();
}

/// Shows a log in the Git window. `false` when there is no such window, or it
/// can't show `source`.
pub(crate) fn open(
    workspace: &mut Workspace,
    repo_id: RepositoryId,
    source: &LogSource,
    sha: Option<&str>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> bool {
    let file = match source {
        LogSource::All => None,
        LogSource::Path(path) => Some(path.clone()),
        _ => return false,
    };
    let Some(panel) = workspace.panel::<GitLogPanel>(cx) else {
        return false;
    };
    panel.update(cx, |panel, cx| {
        panel.show(repo_id, file, sha, window, cx);
    });
    workspace.focus_panel::<GitLogPanel>(window, cx);
    true
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TreeKind {
    /// A group or folder, by the key it is collapsed with.
    Folder {
        key: String,
        expanded: bool,
    },
    Branch {
        favorite: bool,
        ahead: u32,
        behind: u32,
    },
    Tag,
    Head,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TreeRow {
    depth: usize,
    label: SharedString,
    /// The full ref name, for everything but folders.
    revision: Option<SharedString>,
    is_current: bool,
    kind: TreeKind,
}

#[derive(Default)]
struct RefFolder {
    folders: BTreeMap<String, RefFolder>,
    refs: Vec<TreeRow>,
}

impl RefFolder {
    fn insert(&mut self, name: &str, mut row: TreeRow) {
        match name.split_once('/') {
            Some((folder, rest)) => self
                .folders
                .entry(folder.to_string())
                .or_default()
                .insert(rest, row),
            None => {
                row.label = name.to_string().into();
                self.refs.push(row);
            }
        }
    }

    /// Favorites first, then folders, then the other branches.
    fn flatten(
        mut self,
        depth: usize,
        key: &str,
        collapsed: &HashSet<String>,
        rows: &mut Vec<TreeRow>,
    ) {
        for row in &mut self.refs {
            row.depth = depth;
        }
        let (favorites, others): (Vec<_>, Vec<_>) = self
            .refs
            .into_iter()
            .partition(|row| matches!(row.kind, TreeKind::Branch { favorite: true, .. }));
        rows.extend(favorites);
        for (name, folder) in self.folders {
            folder.flatten_under(name, depth, key, collapsed, rows);
        }
        rows.extend(others);
    }

    fn flatten_under(
        self,
        name: String,
        depth: usize,
        key: &str,
        collapsed: &HashSet<String>,
        rows: &mut Vec<TreeRow>,
    ) {
        let key = format!("{key}/{name}");
        let expanded = !collapsed.contains(&key);
        rows.push(TreeRow {
            depth,
            label: name.into(),
            revision: None,
            is_current: false,
            kind: TreeKind::Folder {
                key: key.clone(),
                expanded,
            },
        });
        if expanded {
            self.flatten(depth + 1, &key, collapsed, rows);
        }
    }
}

fn tree_rows(
    branches: &[Branch],
    tags: &[SharedString],
    favorites: &BTreeSet<String>,
    collapsed: &HashSet<String>,
    query: &str,
) -> Vec<TreeRow> {
    let branch_row = |branch: &Branch| {
        let tracking = branch
            .upstream
            .as_ref()
            .and_then(|upstream| upstream.tracking.status());
        TreeRow {
            depth: 0,
            label: branch.name().to_string().into(),
            revision: Some(branch.ref_name.clone()),
            is_current: branch.is_head,
            kind: TreeKind::Branch {
                favorite: branch.is_head || favorites.contains(branch.name()),
                ahead: tracking.map_or(0, |tracking| tracking.ahead),
                behind: tracking.map_or(0, |tracking| tracking.behind),
            },
        }
    };
    let tag_row = |tag: &SharedString| TreeRow {
        depth: 0,
        label: short_ref_name(tag).to_string().into(),
        revision: Some(tag.clone()),
        is_current: false,
        kind: TreeKind::Tag,
    };
    let mut branches: Vec<&Branch> = branches
        .iter()
        .filter(|branch| !branch.ref_name.ends_with("/HEAD"))
        .collect();
    // The current branch comes first, and has a star like the favorites.
    branches.sort_by_key(|branch| {
        (
            branch.is_remote(),
            !branch.is_head,
            branch.name().to_lowercase(),
        )
    });

    // Search results are one list with full names.
    let query = query.trim().to_lowercase();
    if !query.is_empty() {
        return branches
            .into_iter()
            .map(branch_row)
            .chain(tags.iter().map(tag_row))
            .filter(|row| row.label.to_lowercase().contains(&query))
            .collect();
    }

    let mut rows = vec![TreeRow {
        depth: 0,
        label: "HEAD (Current Branch)".into(),
        revision: Some(HEAD.into()),
        is_current: false,
        kind: TreeKind::Head,
    }];
    let (remote, local): (Vec<_>, Vec<_>) =
        branches.into_iter().partition(|branch| branch.is_remote());
    for (title, refs) in [
        (
            "Local",
            local.into_iter().map(branch_row).collect::<Vec<_>>(),
        ),
        ("Remote", remote.into_iter().map(branch_row).collect()),
        ("Tags", tags.iter().map(tag_row).collect()),
    ] {
        if refs.is_empty() {
            continue;
        }
        let mut group = RefFolder::default();
        for row in refs {
            if title == "Tags" {
                group.refs.push(row);
            } else {
                group.insert(&row.label.clone(), row);
            }
        }
        group.flatten_under(title.to_string(), 0, "", collapsed, &mut rows);
    }
    rows
}

struct DraggedTree;

pub struct GitLogPanel {
    git_store: Entity<GitStore>,
    workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
    position: DockPosition,
    is_zoomed: bool,
    /// Tabs are made when the window is first shown.
    visible: bool,
    tabs: Vec<Entity<GitGraph>>,
    active_tab: usize,
    show_tree: bool,
    tree_width: Pixels,
    tree_filter: Entity<Editor>,
    rows: Arc<Vec<TreeRow>>,
    tags: Vec<SharedString>,
    /// Keys of folders in the tree.
    collapsed: HashSet<String>,
    favorites: BTreeSet<String>,
    context_menu: Option<(Entity<ContextMenu>, Point<Pixels>, Subscription)>,
    scroll_handle: UniformListScrollHandle,
    tags_task: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl GitLogPanel {
    fn new(
        git_store: Entity<GitStore>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let kvp = KeyValueStore::global(cx);
        let position = match kvp
            .read_kvp(DOCK_POSITION_KEY)
            .log_err()
            .flatten()
            .as_deref()
        {
            Some("left") => DockPosition::Left,
            Some("right") => DockPosition::Right,
            _ => DockPosition::Bottom,
        };
        let tree_filter = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Branch or tag", window, cx);
            editor
        });
        let focus_handle = cx.focus_handle();
        let subscriptions = vec![
            cx.subscribe(&tree_filter, |this, _, event: &EditorEvent, cx| {
                if matches!(event, EditorEvent::BufferEdited) {
                    this.update_rows(cx);
                }
            }),
            cx.subscribe_in(&git_store, window, |this, _, event, window, cx| {
                this.git_store_changed(event, window, cx)
            }),
            cx.on_focus(&focus_handle, window, |this, window, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab) {
                    let list = tab.read(cx).vega_list_focus_handle();
                    list.focus(window, cx);
                }
            }),
        ];
        Self {
            git_store,
            workspace,
            focus_handle,
            position,
            is_zoomed: false,
            visible: false,
            tabs: Vec::new(),
            active_tab: 0,
            show_tree: true,
            tree_width: px(236.),
            tree_filter,
            rows: Arc::default(),
            tags: Vec::new(),
            collapsed: HashSet::default(),
            favorites: BTreeSet::new(),
            context_menu: None,
            scroll_handle: UniformListScrollHandle::new(),
            tags_task: Task::ready(()),
            _subscriptions: subscriptions,
        }
    }

    fn git_store_changed(
        &mut self,
        event: &GitStoreEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.visible {
            return;
        }
        match event {
            GitStoreEvent::ActiveRepositoryChanged(_) => self.follow_repository(window, cx),
            GitStoreEvent::RepositoryUpdated(_, event, is_active) if *is_active => match event {
                RepositoryEvent::HeadChanged | RepositoryEvent::BranchListChanged => {
                    self.load_tags(cx);
                    self.forget_missing_revisions(false, cx);
                    self.update_rows(cx);
                }
                RepositoryEvent::TagsChanged => self.load_tags(cx),
                RepositoryEvent::GraphEvent((LogSource::Branch(_), _), _) => {
                    // The commits of the current branch, which the list tints.
                    if let Some(tab) = self.tabs.get(self.active_tab) {
                        tab.update(cx, |_, cx| cx.notify());
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// The Log tabs show the active repository; a file's history stays.
    fn follow_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repository) = self.git_store.read(cx).active_repository() else {
            self.tabs.clear();
            self.tags.clear();
            self.update_rows(cx);
            return;
        };
        let repo_id = repository.read(cx).id;
        if !self
            .tabs
            .iter()
            .any(|tab| tab.read(cx).vega_file().is_none())
        {
            let tab = self.new_tab(repo_id, None, window, cx);
            self.tabs.insert(0, tab);
        }
        self.active_tab = self.active_tab.min(self.tabs.len().saturating_sub(1));
        for tab in &self.tabs {
            if tab.read(cx).vega_file().is_none() {
                tab.update(cx, |tab, cx| tab.vega_set_repository(repo_id, cx));
            }
        }
        self.load_tags(cx);
        self.update_rows(cx);
    }

    fn new_tab(
        &mut self,
        repo_id: RepositoryId,
        file: Option<RepoPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<GitGraph> {
        let tab = cx.new(|cx| {
            GitGraph::vega_new_log(
                repo_id,
                self.git_store.clone(),
                self.workspace.clone(),
                file,
                window,
                cx,
            )
        });
        // The tree marks the tab's branch.
        cx.observe(&tab, |_, _, cx| cx.notify()).detach();
        tab
    }

    fn show(
        &mut self,
        repo_id: RepositoryId,
        file: Option<RepoPath>,
        sha: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.visible = true;
        self.follow_repository(window, cx);
        let shows_file = |tab: &Entity<GitGraph>| {
            let tab = tab.read(cx);
            tab.vega_file() == file.as_ref()
                && (file.is_none() || tab.vega_repository_id() == repo_id)
        };
        // Of several Log tabs, the one in front.
        let existing = self
            .tabs
            .get(self.active_tab)
            .filter(|tab| shows_file(tab))
            .map(|_| self.active_tab)
            .or_else(|| self.tabs.iter().position(shows_file));
        self.active_tab = match existing {
            Some(ix) => ix,
            None => {
                let tab = self.new_tab(repo_id, file, window, cx);
                self.tabs.push(tab);
                self.tabs.len() - 1
            }
        };
        if let Some(sha) = sha
            && let Some(tab) = self.tabs.get(self.active_tab)
        {
            tab.update(cx, |tab, cx| tab.vega_show_commit(sha, window, cx));
        }
        cx.notify();
    }

    fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() || self.tabs.len() == 1 {
            return;
        }
        self.tabs.remove(ix);
        if self.active_tab > ix || self.active_tab == self.tabs.len() {
            self.active_tab -= 1;
        }
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn load_tags(&mut self, cx: &mut Context<Self>) {
        let Some(repository) = self.git_store.read(cx).active_repository() else {
            return;
        };
        let directory = repository.read(cx).work_directory_abs_path.clone();
        let workspace = self.workspace.clone();
        self.tags_task = cx.spawn(async move |this, cx| {
            let is_local = workspace
                .read_with(cx, |workspace, cx| workspace.project().read(cx).is_local())
                .unwrap_or(false);
            if !is_local {
                return;
            }
            let tags = vega_git_commands::run(
                &directory,
                &[
                    "for-each-ref",
                    "--sort=-creatordate",
                    "--format=%(refname)",
                    "refs/tags",
                ],
            )
            .await
            .map(|output| {
                String::from_utf8_lossy(&output)
                    .lines()
                    .map(|name| SharedString::from(name.to_string()))
                    .collect()
            })
            .unwrap_or_default();
            this.update(cx, |this, cx| {
                this.tags = tags;
                this.forget_missing_revisions(true, cx);
                this.update_rows(cx);
            })
            .ok();
        });
    }

    fn update_rows(&mut self, cx: &mut Context<Self>) {
        // Read again each time: the branch popup changes them too.
        if let Some(repository) = self.git_store.read(cx).active_repository() {
            self.favorites = vega_favorites::load(&repository, cx);
        }
        self.rebuild_rows(cx);
    }

    fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        self.rows = match self.git_store.read(cx).active_repository() {
            Some(repository) => Arc::new(tree_rows(
                &repository.read(cx).branch_list,
                &self.tags,
                &self.favorites,
                &self.collapsed,
                &self.tree_filter.read(cx).text(cx),
            )),
            None => Arc::default(),
        };
        cx.notify();
    }

    fn set_all_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        self.collapsed.clear();
        if collapsed {
            self.update_rows(cx);
            self.collapsed = self
                .rows
                .iter()
                .filter_map(|row| match &row.kind {
                    TreeKind::Folder { key, .. } => Some(key.clone()),
                    _ => None,
                })
                .collect();
        }
        self.update_rows(cx);
    }

    /// The branch the Log is limited to, which the tree's buttons act on.
    fn selected_revision(&self, cx: &App) -> Option<SharedString> {
        self.tabs
            .get(self.active_tab)?
            .read(cx)
            .vega_revision()
            .cloned()
    }

    fn actions(&self, cx: &App) -> Option<GitActions> {
        let repository = self.git_store.read(cx).active_repository()?;
        Some(GitActions::new(self.workspace.clone(), repository, cx))
    }

    fn git_ref(&self, revision: &str, cx: &App) -> Option<GitRef> {
        if let Some(tag) = revision.strip_prefix("refs/tags/") {
            return Some(GitRef::tag(tag.to_string().into()));
        }
        let repository = self.git_store.read(cx).active_repository()?;
        let repository = repository.read(cx);
        repository
            .branch_list
            .iter()
            .find(|branch| {
                branch.ref_name.as_ref() == revision || (revision == HEAD && branch.is_head)
            })
            .map(GitRef::from_branch)
    }

    fn selected_ref(&self, cx: &App) -> Option<GitRef> {
        self.git_ref(&self.selected_revision(cx)?, cx)
    }

    fn toggle_favorite(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(repository) = self.git_store.read(cx).active_repository() {
            self.favorites = vega_favorites::toggle(&repository, name, cx);
            self.rebuild_rows(cx);
        }
    }

    /// A branch or tag that was deleted or renamed can't limit the log.
    fn forget_missing_revisions(&mut self, tags_loaded: bool, cx: &mut Context<Self>) {
        for tab in self.tabs.clone() {
            let Some(revision) = tab.read(cx).vega_revision().cloned() else {
                continue;
            };
            let is_missing = if revision.starts_with("refs/tags/") {
                tags_loaded && !self.tags.contains(&revision)
            } else {
                revision.starts_with("refs/") && self.git_ref(&revision, cx).is_none()
            };
            if is_missing {
                tab.update(cx, |tab, cx| tab.vega_set_revision(None, cx));
            }
        }
    }

    fn show_ref_menu(
        &mut self,
        revision: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(actions), Some(target)) = (self.actions(cx), self.git_ref(revision, cx)) else {
            return;
        };
        let is_favorite = self.favorites.contains(target.name.as_ref());
        let panel = cx.weak_entity();
        let menu = ContextMenu::build(window, cx, move |menu, _, cx| {
            let menu = actions.ref_menu(menu, &target, cx);
            if target.kind == RefKind::Tag {
                return menu;
            }
            let label = if is_favorite {
                "Remove from Favorites"
            } else {
                "Add to Favorites"
            };
            menu.separator().entry(label, None, move |_, cx| {
                panel
                    .update(cx, |panel, cx| panel.toggle_favorite(&target.name, cx))
                    .ok();
            })
        });
        window.focus(&menu.focus_handle(cx), cx);
        let subscription =
            cx.subscribe_in(&menu, window, |this, menu, _: &DismissEvent, window, cx| {
                if menu.focus_handle(cx).contains_focused(window, cx) {
                    this.focus_handle.focus(window, cx);
                }
                this.context_menu.take();
                cx.notify();
            });
        self.context_menu = Some((menu, position, subscription));
        cx.notify();
    }

    fn toggle_zoom(&mut self, _: &workspace::ToggleZoom, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(if self.is_zoomed {
            PanelEvent::ZoomOut
        } else {
            PanelEvent::ZoomIn
        });
    }

    fn render_title(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let (selected, hover, border) = (
            colors.element_selected,
            colors.element_hover,
            colors.border_variant,
        );
        let can_close = self.tabs.len() > 1;
        let tabs = self.tabs.iter().enumerate().map(|(ix, tab)| {
            let is_active = ix == self.active_tab;
            let label = match tab.read(cx).vega_file() {
                Some(path) => format!("History: {}", path.file_name().unwrap_or_default()),
                None => match tab.read(cx).vega_revision() {
                    Some(revision) => format!("Log: {}", short_ref_name(revision)),
                    None => "Log".to_string(),
                },
            };
            h_flex()
                .id(("vega-git-tab", ix))
                .flex_none()
                .h(px(24.))
                .px_2()
                .gap_1()
                .rounded_sm()
                .cursor_pointer()
                .when(is_active, |tab| tab.bg(selected))
                .when(!is_active, |tab| tab.hover(move |style| style.bg(hover)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.active_tab = ix;
                    this.focus_handle.focus(window, cx);
                    cx.notify();
                }))
                .child(Label::new(label).color(if is_active {
                    Color::Default
                } else {
                    Color::Muted
                }))
                .when(can_close, |tab| {
                    tab.child(
                        IconButton::new(("vega-git-tab-close", ix), IconName::Close)
                            .icon_size(IconSize::XSmall)
                            .icon_color(Color::Muted)
                            .size(ButtonSize::None)
                            .tooltip(Tooltip::text("Close Tab"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(ix, window, cx)
                            })),
                    )
                })
        });
        h_flex()
            .flex_none()
            .w_full()
            .h(px(32.))
            .pl_2p5()
            .pr_1()
            .gap_1p5()
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .flex_none()
                    .pr_1()
                    .child(Label::new("Git").weight(gpui::FontWeight::SEMIBOLD)),
            )
            .child(
                h_flex()
                    .id("vega-git-tabs")
                    .min_w_0()
                    .gap_1()
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .child(
                IconButton::new("vega-git-new-tab", IconName::Plus)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .tooltip(Tooltip::text("New Log Tab"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let Some(repository) = this.git_store.read(cx).active_repository() else {
                            return;
                        };
                        let repo_id = repository.read(cx).id;
                        let tab = this.new_tab(repo_id, None, window, cx);
                        this.tabs.push(tab);
                        this.active_tab = this.tabs.len() - 1;
                        this.focus_handle.focus(window, cx);
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .child(
                IconButton::new(
                    "vega-git-zoom",
                    if self.is_zoomed {
                        IconName::Minimize
                    } else {
                        IconName::Maximize
                    },
                )
                .icon_size(IconSize::Small)
                .icon_color(Color::Muted)
                .tooltip(Tooltip::text(if self.is_zoomed {
                    "Restore Size"
                } else {
                    "Full Height"
                }))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_zoom(&workspace::ToggleZoom, window, cx)
                })),
            )
            .child(
                IconButton::new("vega-git-hide", IconName::Dash)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Warning)
                    .tooltip(Tooltip::text("Hide"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PanelEvent::Close))),
            )
    }

    fn render_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let button = |id, icon, color| {
            IconButton::new(id, icon)
                .icon_size(IconSize::Small)
                .icon_color(color)
        };
        let selected = self.selected_ref(cx);
        let is_local = self.actions(cx).is_some_and(|actions| actions.is_local());
        let can_favorite = selected
            .as_ref()
            .is_some_and(|target| target.kind != RefKind::Tag);
        let can_update = selected
            .as_ref()
            .is_some_and(|target| target.is_current || (is_local && target.can_update()));
        let can_delete = selected.as_ref().is_some_and(|target| {
            target.can_delete() && (is_local || target.kind == RefKind::Local)
        });
        let can_compare = is_local && selected.as_ref().is_some_and(|target| !target.is_current);
        v_flex()
            .flex_none()
            .w(px(32.))
            .h_full()
            .py_1()
            .gap_1()
            .items_center()
            .border_r_1()
            .border_color(cx.theme().colors().border_variant)
            .child(
                button(
                    "vega-git-tree",
                    if self.show_tree {
                        IconName::ThreadsSidebarLeftOpen
                    } else {
                        IconName::ThreadsSidebarLeftClosed
                    },
                    Color::Info,
                )
                .tooltip(Tooltip::text(if self.show_tree {
                    "Hide Branches"
                } else {
                    "Show Branches"
                }))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_tree = !this.show_tree;
                    cx.notify();
                })),
            )
            .when(self.show_tree, |this| {
                this.child(
                    button("vega-git-new-branch", IconName::Plus, Color::Muted)
                        .tooltip(Tooltip::text("New Branch…"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let Some(actions) = this.actions(cx) else {
                                return;
                            };
                            let base = this.selected_ref(cx).map(|target| target.name.to_string());
                            actions.new_branch(base.clone(), base.as_deref(), window, cx);
                        })),
                )
                .child(
                    button("vega-git-update", IconName::ArrowDown, Color::Info)
                        .disabled(!can_update)
                        .tooltip(Tooltip::text("Update Selected"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let (Some(actions), Some(target)) =
                                (this.actions(cx), this.selected_ref(cx))
                            {
                                actions.update(&target, window, cx);
                            }
                        })),
                )
                .child(
                    button("vega-git-delete", IconName::Trash, Color::Muted)
                        .disabled(!can_delete)
                        .tooltip(Tooltip::text("Delete"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let (Some(actions), Some(target)) =
                                (this.actions(cx), this.selected_ref(cx))
                            {
                                actions.delete(&target, window, cx);
                            }
                        })),
                )
                .child(
                    button("vega-git-compare", IconName::Diff, Color::Info)
                        .disabled(!can_compare)
                        .tooltip(Tooltip::text("Compare with Current"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let (Some(actions), Some(target)) =
                                (this.actions(cx), this.selected_ref(cx))
                            {
                                actions.compare_with_current(&target, window, cx);
                            }
                        })),
                )
            })
            .child(
                button("vega-git-fetch", IconName::ArrowCircle, Color::Success)
                    .tooltip(Tooltip::text("Fetch All Remotes"))
                    .on_click(|_, window, cx| window.dispatch_action(git::Fetch.boxed_clone(), cx)),
            )
            .when(self.show_tree, |this| {
                this.child(
                    button("vega-git-favorite", IconName::Star, Color::Warning)
                        .disabled(!can_favorite)
                        .tooltip(Tooltip::text("Mark or Unmark as Favorite"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(target) = this.selected_ref(cx) {
                                this.toggle_favorite(&target.name, cx);
                            }
                        })),
                )
                .child(
                    button("vega-git-expand", IconName::ExpandVertical, Color::Muted)
                        .tooltip(Tooltip::text("Expand All"))
                        .on_click(cx.listener(|this, _, _, cx| this.set_all_collapsed(false, cx))),
                )
                .child(
                    button("vega-git-collapse", IconName::ListCollapse, Color::Muted)
                        .tooltip(Tooltip::text("Collapse All"))
                        .on_click(cx.listener(|this, _, _, cx| this.set_all_collapsed(true, cx))),
                )
            })
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let border = colors.border_variant;
        let rows = self.rows.clone();
        let selected = self.selected_revision(cx);
        v_flex()
            .flex_none()
            .w(self.tree_width)
            .h_full()
            .child(
                h_flex()
                    .flex_none()
                    .h(px(34.))
                    .w_full()
                    .px_1p5()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        h_flex()
                            .w_full()
                            .h(px(24.))
                            .px_1p5()
                            .gap_1()
                            .overflow_hidden()
                            .rounded_md()
                            .border_1()
                            .border_color(border)
                            .bg(colors.editor_background)
                            .on_action(cx.listener(|this, _: &menu::Cancel, window, cx| {
                                this.tree_filter
                                    .update(cx, |editor, cx| editor.clear(window, cx));
                                this.focus_handle.focus(window, cx);
                            }))
                            .child(
                                Icon::new(IconName::MagnifyingGlass)
                                    .size(IconSize::XSmall)
                                    .color(Color::Muted),
                            )
                            .child(div().flex_1().min_w_0().child(self.tree_filter.clone())),
                    ),
            )
            .child(
                uniform_list(
                    "vega-git-branches",
                    rows.len(),
                    cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                        range
                            .filter_map(|ix| Some((ix, rows.get(ix)?)))
                            .map(|(ix, row)| {
                                let is_selected =
                                    row.revision.is_some() && row.revision == selected;
                                Self::render_tree_row(ix, row, is_selected, cx)
                            })
                            .collect()
                    }),
                )
                .flex_1()
                .min_h_0()
                .w_full()
                .track_scroll(&self.scroll_handle),
            )
    }

    fn render_tree_row(
        ix: usize,
        row: &TreeRow,
        is_selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        let (hover, selected) = (colors.element_hover, colors.element_selected);
        let icon = |icon, color| {
            div()
                .flex_none()
                .child(Icon::new(icon).size(IconSize::Small).color(color))
        };
        let content = h_flex()
            .id(("vega-git-branch", ix))
            .w_full()
            .h(ROW_HEIGHT)
            .pl(px(8. + 16. * row.depth as f32))
            .pr_2()
            .gap_1p5()
            .overflow_hidden()
            .cursor_pointer()
            .when(is_selected, |this| this.bg(selected))
            .when(!is_selected, |this| {
                this.hover(move |style| style.bg(hover))
            })
            .map(|this| match &row.kind {
                TreeKind::Folder { expanded, .. } => {
                    this.child(chevron(*expanded)).when(row.depth > 0, |this| {
                        this.child(icon(IconName::Folder, Color::Muted))
                    })
                }
                kind => this
                    .child(div().flex_none().w(px(12.)))
                    .children(match kind {
                        TreeKind::Branch { favorite: true, .. } => {
                            Some(icon(IconName::Star, Color::Warning))
                        }
                        TreeKind::Branch { .. } => Some(icon(IconName::GitBranch, Color::Info)),
                        TreeKind::Tag => Some(icon(IconName::Bookmark, Color::Success)),
                        _ => None,
                    }),
            })
            .child(
                div().min_w_0().child(
                    Label::new(row.label.clone())
                        .when(row.is_current, |label| {
                            label.weight(gpui::FontWeight::SEMIBOLD)
                        })
                        .truncate(),
                ),
            );
        let count = |arrow: &str, count: u32, color| {
            (count > 0).then(|| {
                div().flex_none().child(
                    Label::new(format!("{arrow}{count}"))
                        .size(LabelSize::Small)
                        .color(color),
                )
            })
        };
        let content = match &row.kind {
            TreeKind::Branch { ahead, behind, .. } => content
                .children(count("↓", *behind, Color::Info))
                .children(count("↑", *ahead, Color::Success)),
            _ => content,
        };
        let clicked = row.clone();
        let menu_for = row.revision.clone();
        content
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if let Some(revision) = &menu_for {
                        this.show_ref_menu(revision, event.position, window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_click(cx.listener(
                move |this, _, _, cx| match (&clicked.kind, &clicked.revision) {
                    (TreeKind::Folder { key, .. }, _) => {
                        if !this.collapsed.remove(key) {
                            this.collapsed.insert(key.clone());
                        }
                        this.update_rows(cx);
                    }
                    (_, Some(revision)) => this.show_revision(revision.clone(), cx),
                    _ => {}
                },
            ))
            .into_any_element()
    }

    /// Limits the log to a branch or tag; the same one again shows everything.
    fn show_revision(&mut self, revision: SharedString, cx: &mut Context<Self>) {
        let is_log = |tab: &Entity<GitGraph>| tab.read(cx).vega_file().is_none();
        if !self.tabs.get(self.active_tab).is_some_and(is_log) {
            self.active_tab = self.tabs.iter().position(is_log).unwrap_or(0);
        }
        let Some(tab) = self.tabs.get(self.active_tab) else {
            return;
        };
        tab.update(cx, |tab, cx| {
            let shown = tab.vega_revision() == Some(&revision);
            tab.vega_set_revision((!shown).then_some(revision), cx);
        });
        cx.notify();
    }
}

impl EventEmitter<PanelEvent> for GitLogPanel {}

impl Focusable for GitLogPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for GitLogPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().colors().border_variant;
        let active = self.tabs.get(self.active_tab).cloned();
        // A file's history is about all branches, as in PhpStorm.
        let is_log = active
            .as_ref()
            .is_some_and(|tab| tab.read(cx).vega_file().is_none());
        let body = match active {
            Some(tab) => h_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .items_start()
                .on_drag_move::<DraggedTree>(cx.listener(
                    |this, event: &DragMoveEvent<DraggedTree>, _, cx| {
                        let width = event.event.position.x - event.bounds.left() - px(32.);
                        let most = (event.bounds.size.width / 2.).max(MIN_TREE_WIDTH);
                        this.tree_width = width.clamp(MIN_TREE_WIDTH, most);
                        cx.notify();
                    },
                ))
                .on_drop::<DraggedTree>(|_, _, _| {})
                .when(is_log, |this| this.child(self.render_strip(cx)))
                .when(is_log && self.show_tree, |this| {
                    this.child(self.render_tree(cx)).child(
                        div()
                            .relative()
                            .flex_none()
                            .w(px(1.))
                            .h_full()
                            .bg(border)
                            .child(
                                div()
                                    .id("vega-git-tree-handle")
                                    .absolute()
                                    .left(px(-3.))
                                    .w(px(7.))
                                    .h_full()
                                    .cursor_col_resize()
                                    .block_mouse_except_scroll()
                                    .on_drag(DraggedTree, |_, _, _, cx| cx.new(|_| gpui::Empty)),
                            ),
                    )
                })
                .child(div().flex_1().min_w_0().h_full().child(tab))
                .into_any_element(),
            None => v_flex()
                .flex_1()
                .p_4()
                .items_center()
                .child(Label::new("This project has no Git repository.").color(Color::Muted))
                .into_any_element(),
        };
        v_flex()
            .id("vega-git-log")
            .key_context("GitLogPanel")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::toggle_zoom))
            .size_full()
            .overflow_hidden()
            .bg(cx.theme().colors().panel_background)
            .child(self.render_title(cx))
            .child(body)
            .children(self.context_menu.as_ref().map(|(menu, position, _)| {
                deferred(
                    anchored()
                        .position(*position)
                        .anchor(Anchor::TopLeft)
                        .snap_to_window_with_margin(px(8.))
                        .child(menu.clone()),
                )
                .with_priority(1)
            }))
    }
}

impl Panel for GitLogPanel {
    fn persistent_name() -> &'static str {
        "GitLogPanel"
    }

    fn panel_key() -> &'static str {
        "GitLogPanel"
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
        px(380.)
    }

    fn icon(&self, _: &Window, _: &App) -> Option<IconName> {
        Some(IconName::GitGraph)
    }

    fn icon_tooltip(&self, _: &Window, _: &App) -> Option<&'static str> {
        Some("Git Log")
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(ToggleFocus)
    }

    fn is_zoomed(&self, _: &Window, _: &App) -> bool {
        self.is_zoomed
    }

    fn set_zoomed(&mut self, zoomed: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.is_zoomed = zoomed;
        cx.notify();
    }

    fn set_active(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.visible = active;
        if active {
            self.follow_repository(window, cx);
        }
    }

    fn activation_priority(&self) -> u32 {
        23
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use fs::FakeFs;
    use git::Oid;
    use git::repository::InitialGraphCommitData;
    use gpui::TestAppContext;
    use project::Project;
    use serde_json::json;
    use settings::SettingsStore;

    use super::*;

    #[gpui::test]
    async fn test_git_window(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
            language_model::init(cx);
            crate::init(cx);
            init(cx);
        });
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            json!({ ".git": {}, "file.txt": "content" }),
        )
        .await;
        let shas = [2, 1].map(|byte| Oid::from_bytes(&[byte; 20]).unwrap());
        fs.set_graph_commits(
            Path::new("/project/.git"),
            shas.iter()
                .map(|sha| {
                    Arc::new(InitialGraphCommitData {
                        sha: *sha,
                        parents: Default::default(),
                        ref_names: Vec::new(),
                    })
                })
                .collect(),
        );
        let project = Project::test(fs, [Path::new("/project")], cx).await;
        cx.run_until_parked();
        let repo_id = project.read_with(cx, |project, cx| {
            project.active_repository(cx).unwrap().read(cx).id
        });
        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace = multi_workspace.read_with(&*cx, |multi, _| multi.workspace().clone());
        cx.run_until_parked();
        let open_log =
            |source: LogSource, sha: Option<String>, cx: &mut gpui::VisualTestContext| {
                workspace.update_in(cx, |workspace, window, cx| {
                    let git_store = workspace.project().read(cx).git_store().clone();
                    crate::git_graph::open_or_reuse_graph(
                        workspace, repo_id, git_store, source, sha, window, cx,
                    );
                });
                cx.run_until_parked();
            };

        // The log opens in the window, not in an editor tab, at the commit.
        open_log(LogSource::All, Some(shas[1].to_string()), cx);
        let panel = workspace.read_with(&*cx, |workspace, cx| {
            assert_eq!(workspace.items(cx).count(), 0);
            assert!(workspace.bottom_dock().read(cx).is_open());
            workspace.panel::<GitLogPanel>(cx).unwrap()
        });
        let log = panel.read_with(&*cx, |panel, _| panel.tabs[0].clone());
        log.read_with(&*cx, |log, _| {
            assert_eq!(
                log.vega_state_for_test(),
                (LogSource::All, 2, Some(shas[1]))
            );
        });

        // ⌘-click adds a commit and takes it out again; ⇧-click makes a range.
        log.update(cx, |log, cx| {
            log.vega_toggle_mark(0, cx);
            assert_eq!(log.vega_selected_commits(), shas);
            log.vega_toggle_mark(0, cx);
            assert_eq!(log.vega_selected_commits(), [shas[1]]);
            log.vega_toggle_mark(1, cx);
            assert_eq!(log.vega_selected_commits(), [shas[1]]);
            log.vega_mark_range(0, cx);
            assert_eq!(log.vega_selected_commits(), shas);
            log.vega_mark_range(1, cx);
            assert_eq!(log.vega_selected_commits(), [shas[1]]);
        });

        // A branch in the tree limits the log; the same one again doesn't.
        let revision = SharedString::from("refs/heads/dev");
        for shown in [true, false] {
            panel.update(cx, |panel, cx| panel.show_revision(revision.clone(), cx));
            cx.run_until_parked();
            log.read_with(&*cx, |log, _| {
                assert_eq!(log.vega_revision().is_some(), shown);
                let (source, commits, selected) = log.vega_state_for_test();
                assert_eq!(matches!(source, LogSource::Filtered(_)), shown);
                assert_eq!((commits, selected), (2, Some(shas[1])));
            });
        }

        // A file gets one tab of its own, and closing it goes back to the Log.
        let file = LogSource::Path(RepoPath::new("file.txt").unwrap());
        open_log(file.clone(), None, cx);
        open_log(LogSource::All, None, cx);
        open_log(file, None, cx);
        panel.update_in(cx, |panel, window, cx| {
            assert_eq!((panel.tabs.len(), panel.active_tab), (2, 1));
            panel.close_tab(1, window, cx);
            assert_eq!((panel.tabs.len(), panel.active_tab), (1, 0));
            panel.close_tab(0, window, cx);
            assert_eq!(panel.tabs.len(), 1);
        });
    }

    fn branch(ref_name: &str, is_head: bool) -> Branch {
        Branch {
            is_head,
            ref_name: ref_name.to_string().into(),
            upstream: None,
            most_recent_commit: None,
        }
    }

    fn labels(rows: &[TreeRow]) -> Vec<String> {
        rows.iter()
            .map(|row| format!("{}{}", "  ".repeat(row.depth), row.label))
            .collect()
    }

    #[test]
    fn test_tree_rows() {
        let branches = [
            branch("refs/remotes/origin/HEAD", false),
            branch("refs/remotes/origin/dev", false),
            branch("refs/heads/fix/ajax", false),
            branch("refs/heads/main", false),
            branch("refs/heads/dev", true),
        ];
        let tags = ["refs/tags/v2".into(), "refs/tags/rel/v1".into()];
        let none = HashSet::default();
        let favorites = BTreeSet::from(["main".to_string()]);
        assert_eq!(
            labels(&tree_rows(&branches, &tags, &favorites, &none, "")),
            [
                "HEAD (Current Branch)",
                "Local",
                "  dev",
                "  main",
                "  fix",
                "    ajax",
                "Remote",
                "  origin",
                "    dev",
                "Tags",
                "  v2",
                "  rel/v1",
            ]
        );
        let collapsed = HashSet::from_iter(["/Local/fix".to_string(), "/Tags".to_string()]);
        let favorites = BTreeSet::new();
        assert_eq!(
            labels(&tree_rows(&branches, &tags, &favorites, &collapsed, "")),
            [
                "HEAD (Current Branch)",
                "Local",
                "  dev",
                "  fix",
                "  main",
                "Remote",
                "  origin",
                "    dev",
                "Tags",
            ]
        );
        assert_eq!(
            labels(&tree_rows(&branches, &tags, &favorites, &collapsed, " DEV")),
            ["dev", "origin/dev"]
        );
    }
}
