//! The branch popup of the title bar, like PhpStorm's: a search field for
//! branches and actions; Update Project, Commit and Push; New Branch and
//! Checkout Tag or Revision; then Recent, Local, Remote and Tags groups. Each
//! branch shows its incoming and outgoing commits and its upstream, and has a
//! menu (›) with Checkout, New Branch from…, Compare, Merge, Rebase, Rename,
//! Delete and favorites (★, listed first). The commands are in `git_ui`
//! (`vega_git_actions`), shared with the Git window.
//!
//! Tags, recent checkouts, checking out a remote branch or a revision, compare,
//! merge and rebase run `git` in the repository folder, so they are only offered for
//! local projects.

mod entries;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use collections::HashSet;
use entries::{ActionKind, BranchInfo, Data, Entry, Group};
use git_ui::vega_favorites;
use git_ui::vega_git_actions::{GitActions, GitRef, RefKind};
use gpui::{
    Action, AnyElement, App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    Render, SharedString, Subscription, Task, WeakEntity, Window, prelude::*, rems,
};
use picker::{Picker, PickerDelegate};
use project::git_store::Repository;
use ui::{
    ContextMenu, HighlightedLabel, Icon, IconButton, IconName, IconSize, KeyBinding, Label,
    LabelSize, ListItem, ListItemSpacing, PopoverMenu, PopoverMenuHandle, prelude::*,
};
use util::ResultExt as _;
use workspace::Workspace;

/// The popup the title bar's branch button opens.
pub fn build(
    workspace: WeakEntity<Workspace>,
    repository: Option<Entity<Repository>>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<BranchPopup> {
    cx.new(|cx| BranchPopup::new(workspace, repository, window, cx))
}

pub struct BranchPopup {
    picker: Entity<Picker<BranchPopupDelegate>>,
    _subscription: Subscription,
}

impl BranchPopup {
    fn new(
        workspace: WeakEntity<Workspace>,
        repository: Option<Entity<Repository>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let delegate = BranchPopupDelegate {
            actions: repository.map(|repository| GitActions::new(workspace, repository, cx)),
            data: Data::default(),
            expanded: Group::ALL
                .into_iter()
                .filter(|group| group.expanded_by_default())
                .collect(),
            query: String::new(),
            rows: Vec::new(),
            selected: 0,
            submenu: PopoverMenuHandle::default(),
        };
        let picker = cx.new(|cx| {
            let mut picker = Picker::list(delegate, window, cx)
                .initial_width(rems(30.))
                .max_height(rems(32.))
                .show_scrollbar(true);
            picker.delegate.load(window, cx);
            picker.refresh(window, cx);
            picker
        });
        let _subscription = cx.subscribe(&picker, |_, _, _: &DismissEvent, cx| {
            cx.emit(DismissEvent);
        });
        Self {
            picker,
            _subscription,
        }
    }
}

impl EventEmitter<DismissEvent> for BranchPopup {}

impl Focusable for BranchPopup {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl Render for BranchPopup {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("VegaBranchPopup")
            .child(self.picker.clone())
    }
}

// ---- the list -----------------------------------------------------------------------------------

pub struct BranchPopupDelegate {
    actions: Option<GitActions>,
    data: Data,
    expanded: HashSet<Group>,
    query: String,
    rows: Vec<Entry>,
    selected: usize,
    submenu: PopoverMenuHandle<ContextMenu>,
}

impl BranchPopupDelegate {
    /// Loads branches (and, for local projects, tags and recent checkouts).
    fn load(&mut self, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some(actions) = self.actions.clone() else {
            return;
        };
        let repository = actions.repository();
        let branches = repository.update(cx, |repository, _| repository.branches());
        let work_dir = actions.directory().cloned();
        let favorites = vega_favorites::load(repository, cx);
        cx.spawn_in(window, async move |picker, cx| {
            let branches = branches
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result)
                .log_err()
                .map(|result| result.branches)
                .unwrap_or_default();
            let (recent, tags) = match work_dir {
                Some(dir) => (
                    git_output(&dir, &["reflog", "--format=%gs", "-n", "300"]).await,
                    git_output(&dir, &["tag", "--sort=-creatordate"]).await,
                ),
                None => (String::new(), String::new()),
            };
            let data = Data {
                branches: branches
                    .iter()
                    .map(|branch| branch_info(branch, &favorites))
                    .collect(),
                recent: entries::parse_recent(&recent),
                tags: tags
                    .lines()
                    .map(str::trim)
                    .filter(|tag| !tag.is_empty())
                    .map(|tag| SharedString::from(tag.to_string()))
                    .collect(),
            };
            picker
                .update_in(cx, |picker, window, cx| {
                    picker.delegate.data = data;
                    picker.refresh(window, cx);
                })
                .ok();
        })
        .detach();
    }

    fn rebuild(&mut self) {
        self.rows = entries::entries(&self.data, &self.query, &self.expanded);
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
    }

    fn toggle_favorite(&mut self, name: &SharedString, cx: &mut Context<Picker<Self>>) {
        let Some(actions) = &self.actions else {
            return;
        };
        let favorites = vega_favorites::toggle(actions.repository(), name, cx);
        for branch in &mut self.data.branches {
            branch.is_favorite = favorites.contains(branch.name.as_ref());
        }
        self.rebuild();
        cx.notify();
    }

    fn run_action(&self, action: ActionKind, window: &mut Window, cx: &mut App) {
        match action {
            ActionKind::UpdateProject => window.dispatch_action(git::Pull.boxed_clone(), cx),
            ActionKind::Commit => window.dispatch_action(git::ExpandCommitEditor.boxed_clone(), cx),
            ActionKind::Push => window.dispatch_action(git::Push.boxed_clone(), cx),
            ActionKind::NewBranch => {
                if let Some(actions) = &self.actions {
                    actions.new_branch(None, None, window, cx);
                }
            }
            ActionKind::CheckoutRevision => {
                if let Some(actions) = &self.actions {
                    actions.ask_revision(window, cx);
                }
            }
        }
    }

    fn branch_menu(
        &self,
        target: MenuTarget,
        picker: WeakEntity<Picker<Self>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<ContextMenu>> {
        let actions = self.actions.clone()?;
        Some(ContextMenu::build(window, cx, move |menu, _, cx| {
            let menu = actions.ref_menu(menu, &target.git_ref(), cx);
            let MenuTarget::Branch(branch) = target else {
                return menu;
            };
            let label = if branch.is_favorite {
                "Remove from Favorites"
            } else {
                "Add to Favorites"
            };
            menu.separator().entry(label, None, move |_, cx| {
                picker
                    .update(cx, |picker, cx| {
                        picker.delegate.toggle_favorite(&branch.name, cx)
                    })
                    .ok();
            })
        }))
    }
}

/// What a branch row's › menu is for.
#[derive(Clone)]
enum MenuTarget {
    Branch(BranchInfo),
    Tag(SharedString),
}

impl MenuTarget {
    fn git_ref(&self) -> GitRef {
        match self {
            MenuTarget::Branch(branch) => branch_ref(branch),
            MenuTarget::Tag(tag) => GitRef::tag(tag.clone()),
        }
    }
}

fn branch_ref(branch: &BranchInfo) -> GitRef {
    GitRef {
        name: branch.name.clone(),
        kind: if branch.is_remote {
            RefKind::Remote
        } else {
            RefKind::Local
        },
        is_current: branch.is_current,
        upstream: branch.upstream.clone(),
    }
}

fn branch_info(branch: &git::repository::Branch, favorites: &BTreeSet<String>) -> BranchInfo {
    let tracking = branch
        .upstream
        .as_ref()
        .and_then(|upstream| upstream.tracking.status());
    BranchInfo {
        name: branch.name().to_string().into(),
        is_current: branch.is_head,
        is_remote: branch.is_remote(),
        is_favorite: favorites.contains(branch.name()),
        behind: tracking.map_or(0, |tracking| tracking.behind),
        ahead: tracking.map_or(0, |tracking| tracking.ahead),
        upstream: branch.upstream.as_ref().map(|upstream| {
            upstream
                .ref_name
                .strip_prefix("refs/remotes/")
                .unwrap_or(upstream.ref_name.as_ref())
                .to_string()
                .into()
        }),
    }
}

async fn git_output(dir: &Path, args: &[&str]) -> String {
    util::command::new_command("git")
        .args(args)
        .current_dir(dir)
        .output()
        .await
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default()
}

fn count(n: u32) -> String {
    if n > 99 { "99+".into() } else { n.to_string() }
}

impl PickerDelegate for BranchPopupDelegate {
    type ListItem = AnyElement;

    fn name() -> &'static str {
        "vega-branch-popup"
    }

    fn placeholder_text(&self, _: &mut Window, _: &mut App) -> Arc<str> {
        "Search for branches and actions".into()
    }

    fn no_matches_text(&self, _: &mut Window, _: &mut App) -> Option<SharedString> {
        Some("Nothing found".into())
    }

    fn has_another_open_menu(&self, window: &Window, cx: &App) -> bool {
        self.submenu.is_deployed() || self.submenu.is_focused(window, cx)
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

    fn separators_after_indices(&self) -> Vec<usize> {
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(ix, row)| match row {
                Entry::Action(action, _) if action.ends_block() => Some(ix),
                _ => None,
            })
            .collect()
    }

    fn update_matches(
        &mut self,
        query: String,
        _: &mut Window,
        _: &mut Context<Picker<Self>>,
    ) -> Task<()> {
        if query != self.query {
            self.selected = 0;
        }
        self.query = query;
        self.rebuild();
        Task::ready(())
    }

    fn confirm(&mut self, _secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some(row) = self.rows.get(self.selected).cloned() else {
            return;
        };
        match row {
            Entry::Header(group, _) => {
                if !self.expanded.remove(&group) {
                    self.expanded.insert(group);
                }
                self.rebuild();
                cx.notify();
            }
            Entry::Action(action, _) => {
                cx.emit(DismissEvent);
                self.run_action(action, window, cx);
            }
            Entry::Branch(_, branch, _) => {
                cx.emit(DismissEvent);
                if branch.is_current {
                    // Already checked out: a click pulls what's waiting (↓N).
                    if branch.behind > 0 {
                        window.dispatch_action(git::Pull.boxed_clone(), cx);
                    }
                } else if let Some(actions) = &self.actions {
                    actions.checkout(&branch_ref(&branch), cx);
                }
            }
            Entry::Tag(tag, _) => {
                cx.emit(DismissEvent);
                if let Some(actions) = &self.actions {
                    actions.checkout(&GitRef::tag(tag), cx);
                }
            }
        }
    }

    fn dismissed(&mut self, _: &mut Window, cx: &mut Context<Picker<Self>>) {
        cx.emit(DismissEvent);
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        _: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        let row = self.rows.get(ix)?;
        let item = ListItem::new(ix)
            .inset(true)
            .spacing(ListItemSpacing::Sparse)
            .toggle_state(selected);
        let element =
            match row {
                Entry::Action(action, positions) => {
                    let (icon, color) = match action {
                        ActionKind::UpdateProject => (Some(IconName::ArrowDown), Color::Accent),
                        ActionKind::Commit => (Some(IconName::GitCommit), Color::Accent),
                        ActionKind::Push => (Some(IconName::ArrowUp), Color::Success),
                        ActionKind::NewBranch => (Some(IconName::Plus), Color::Muted),
                        ActionKind::CheckoutRevision => (None, Color::Muted),
                    };
                    let binding = match action {
                        ActionKind::UpdateProject => Some(KeyBinding::for_action(&git::Pull, cx)),
                        ActionKind::Commit => {
                            Some(KeyBinding::for_action(&git::ExpandCommitEditor, cx))
                        }
                        ActionKind::Push => Some(KeyBinding::for_action(&git::Push, cx)),
                        _ => None,
                    };
                    item.start_slot(h_flex().w_4().children(
                        icon.map(|icon| Icon::new(icon).size(IconSize::Small).color(color)),
                    ))
                    .child(HighlightedLabel::new(action.label(), positions.clone()))
                    .end_slot::<KeyBinding>(binding)
                    .into_any_element()
                }
                Entry::Header(group, open) => item
                    .start_slot(
                        Icon::new(if *open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(IconSize::Small)
                        .color(Color::Muted),
                    )
                    .child(Label::new(group.label()).color(Color::Muted))
                    .into_any_element(),
                Entry::Branch(group, branch, positions) => {
                    let icon = if branch.is_current {
                        Icon::new(IconName::Check)
                            .size(IconSize::Small)
                            .color(Color::Accent)
                    } else if branch.is_favorite {
                        Icon::new(IconName::StarFilled)
                            .size(IconSize::Small)
                            .color(Color::Warning)
                    } else {
                        Icon::new(IconName::GitBranch)
                            .size(IconSize::Small)
                            .color(Color::Muted)
                    };
                    let target = MenuTarget::Branch(branch.clone());
                    item.indent_level(1)
                        .start_slot(icon)
                        .child(
                            h_flex()
                                .gap_2()
                                .child(HighlightedLabel::new(
                                    branch.name.clone(),
                                    positions.clone(),
                                ))
                                .when(branch.behind > 0, |row| {
                                    row.child(
                                        Label::new(format!("↓{}", count(branch.behind)))
                                            .size(LabelSize::Small)
                                            .color(Color::Accent),
                                    )
                                })
                                .when(branch.ahead > 0, |row| {
                                    row.child(
                                        Label::new(format!("↑{}", count(branch.ahead)))
                                            .size(LabelSize::Small)
                                            .color(Color::Success),
                                    )
                                }),
                        )
                        .end_slot(
                            h_flex()
                                .gap_1()
                                .when_some(branch.upstream.clone(), |row, upstream| {
                                    row.child(
                                        Label::new(upstream)
                                            .size(LabelSize::Small)
                                            .color(Color::Muted),
                                    )
                                })
                                .child(self.menu_button(ix, *group, target, cx)),
                        )
                        .into_any_element()
                }
                Entry::Tag(tag, positions) => {
                    let target = MenuTarget::Tag(tag.clone());
                    item.indent_level(1)
                        .start_slot(
                            Icon::new(IconName::Hash)
                                .size(IconSize::Small)
                                .color(Color::Muted),
                        )
                        .child(HighlightedLabel::new(tag.clone(), positions.clone()))
                        .end_slot(self.menu_button(ix, Group::Tags, target, cx))
                        .into_any_element()
                }
            };
        Some(element)
    }
}

impl BranchPopupDelegate {
    fn menu_button(
        &self,
        ix: usize,
        group: Group,
        target: MenuTarget,
        cx: &mut Context<Picker<Self>>,
    ) -> impl IntoElement {
        let picker = cx.entity().downgrade();
        PopoverMenu::new(SharedString::from(format!(
            "branch-menu-{}-{ix}",
            group.label()
        )))
        .with_handle(self.submenu.clone())
        .anchor(gpui::Anchor::TopLeft)
        .trigger(
            IconButton::new(
                SharedString::from(format!("branch-menu-button-{ix}")),
                IconName::ChevronRight,
            )
            .icon_size(IconSize::Small)
            .icon_color(Color::Muted),
        )
        .menu(move |window, cx| {
            let picker = picker.upgrade()?;
            let target = target.clone();
            let weak_picker = picker.downgrade();
            picker.update(cx, |picker, cx| {
                picker.delegate.branch_menu(target, weak_picker, window, cx)
            })
        })
    }
}
