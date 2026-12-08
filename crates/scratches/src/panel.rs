//! The Scratches panel in the left dock (PhpStorm calls its node "Scratches
//! and Consoles"; VEGA has no database consoles, so just "Scratches"): every
//! scratch file, most recently changed first.
//!
//! The scratches folder is loaded as a hidden worktree of the project, so
//! scratch files get the project's language servers and renames carry their
//! open tabs along.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use db::kvp::KeyValueStore;
use editor::{Editor, EditorEvent};
use file_icons::FileIcons;
use fs::{RemoveOptions, RenameOptions};
use gpui::{
    Action, AnyElement, App, ClickEvent, ClipboardItem, Context, DismissEvent, Entity, EntityId,
    EventEmitter, FocusHandle, Focusable, MouseButton, MouseDownEvent, Pixels, Point, PromptLevel,
    Render, Subscription, Task, UniformListScrollHandle, WeakEntity, Window, anchored, deferred,
    px, uniform_list,
};
use project::{Project, ProjectPath, Worktree};
use project_panel::project_panel_settings::ProjectPanelSettings;
use settings::{DockSide, Settings as _, SettingsStore};
use ui::{ContextMenu, ListItem, ListItemSpacing, Tooltip, prelude::*};
use util::ResultExt as _;
use util::paths::PathStyle;
use util::rel_path::RelPath;
use vega_dialog::NameModal;
use workspace::dock::{DockPosition, Panel, PanelEvent};
use workspace::{ItemHandle, SaveIntent, Workspace};
use zed_actions::scratches::{NewScratchFile, ToggleFocus};

use crate::naming::{extension_of, free_name, run_command, stem_of, with_extension};
use crate::{
    language_for_file, new_scratch_file, notify, open_scratch, run_scratch, save_if_dirty,
    scratch_file_for, scratches_dir,
};
use language_selector::LanguageSelector;

const DOCK_POSITION_KEY: &str = "vega_scratches_dock_position";

#[derive(Clone, Debug)]
struct Row {
    /// The file's path in the scratches folder.
    path: Arc<RelPath>,
    /// The file name, without its folders.
    name: SharedString,
    /// What the row shows: the path, so files in folders can be told apart.
    label: SharedString,
    modified: Option<SystemTime>,
}

pub struct ScratchesPanel {
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    focus_handle: FocusHandle,
    /// The side the user moved the panel to; `None` follows the project panel.
    position: Option<DockPosition>,
    /// The scratches folder as a hidden worktree (held so it stays loaded).
    worktree: Option<Entity<Worktree>>,
    search: Entity<Editor>,
    /// The scratch files matching the search, most recently changed first.
    rows: Vec<Row>,
    has_scratches: bool,
    selected: Option<Arc<RelPath>>,
    context_menu: Option<(Entity<ContextMenu>, Point<Pixels>, Subscription)>,
    /// Open scratch tabs, to delete scratches that are empty when closed.
    open_scratches: HashMap<EntityId, PathBuf>,
    scroll_handle: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
    _load: Task<()>,
}

impl ScratchesPanel {
    pub(crate) fn new(
        workspace: &Workspace,
        workspace_entity: Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let project = workspace.project().clone();
        let position = KeyValueStore::global(cx)
            .read_kvp(DOCK_POSITION_KEY)
            .log_err()
            .flatten()
            .and_then(|value| match value.as_str() {
                "left" => Some(DockPosition::Left),
                "right" => Some(DockPosition::Right),
                _ => None,
            });
        let search = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Search scratches…", window, cx);
            editor
        });
        let subscriptions = vec![
            cx.subscribe(&workspace_entity, Self::on_workspace_event),
            // The dock moves the panel when it notifies with a new position.
            cx.observe_global::<SettingsStore>(|_, cx| cx.notify()),
            cx.subscribe(&search, |this, _, event: &EditorEvent, cx| {
                if matches!(event, EditorEvent::BufferEdited) {
                    this.rebuild(cx);
                }
            }),
        ];
        let fs = project.read(cx).fs().clone();
        let load_project = project.clone();
        let load =
            cx.spawn(async move |this, cx| {
                let root = scratches_dir();
                if let Err(error) = fs.create_dir(&root).await {
                    log::warn!("couldn't create the scratches folder: {error}");
                    return;
                }
                let task = load_project.update(cx, |project, cx| {
                    project.find_or_create_worktree(&root, false, cx)
                });
                let Some((worktree, _)) = task.await.log_err() else {
                    return;
                };
                this.update(cx, |this, cx| {
                    this._subscriptions
                        .push(cx.subscribe(&worktree, |this, _, event, cx| match event {
                            worktree::Event::UpdatedEntries(_)
                            | worktree::Event::DeletedEntry(_) => this.rebuild(cx),
                            _ => {}
                        }));
                    this.worktree = Some(worktree);
                    this.rebuild(cx);
                })
                .ok();
            });
        Self {
            workspace: workspace.weak_handle(),
            project,
            focus_handle: cx.focus_handle(),
            position,
            worktree: None,
            search,
            rows: Vec::new(),
            has_scratches: false,
            selected: None,
            context_menu: None,
            open_scratches: HashMap::default(),
            scroll_handle: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
            _load: load,
        }
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let mut rows: Vec<Row> = self
            .worktree
            .as_ref()
            .map(|worktree| {
                worktree
                    .read(cx)
                    .files(true, 0)
                    .filter_map(|entry| {
                        let name = entry.path.file_name()?;
                        (name != ".DS_Store").then(|| Row {
                            path: entry.path.clone(),
                            name: name.to_string().into(),
                            label: entry.path.as_unix_str().to_string().into(),
                            modified: entry.mtime.map(|mtime| mtime.timestamp_for_user()),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.has_scratches = !rows.is_empty();
        let query = self.search.read(cx).text(cx).trim().to_lowercase();
        if !query.is_empty() {
            rows.retain(|row| row.label.to_lowercase().contains(&query));
        }
        rows.sort_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
        });
        self.rows = rows;
        cx.notify();
    }

    fn abs_path(&self, row: &Row, cx: &App) -> PathBuf {
        let root = self
            .worktree
            .as_ref()
            .map(|worktree| worktree.read(cx).abs_path().to_path_buf())
            .unwrap_or_else(scratches_dir);
        root.join(row.path.as_std_path())
    }

    /// Names of the entries in `folder`.
    fn sibling_names(&self, folder: &RelPath, cx: &App) -> HashSet<String> {
        self.worktree
            .as_ref()
            .map(|worktree| {
                worktree
                    .read(cx)
                    .child_entries(folder)
                    .filter_map(|entry| entry.path.file_name().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn click(
        &mut self,
        row: &Row,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = Some(row.path.clone());
        cx.notify();
        let path = self.abs_path(row, cx);
        let focus = event.click_count() > 1;
        let workspace = self.workspace.clone();
        window
            .spawn(cx, async move |cx| {
                open_scratch(&workspace, path, focus, cx).await
            })
            .detach();
    }

    fn deploy_menu(
        &mut self,
        row: Row,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = Some(row.path.clone());
        let this = cx.entity().downgrade();
        let runnable = run_command(extension_of(&row.name), "php").is_some();
        let menu = ContextMenu::build(window, cx, move |menu, _, _| {
            let act = |operation: fn(&mut Self, &Row, &mut Window, &mut Context<Self>)| {
                let this = this.clone();
                let row = row.clone();
                move |window: &mut Window, cx: &mut App| {
                    this.update(cx, |this, cx| operation(this, &row, window, cx))
                        .ok();
                }
            };
            menu.when(runnable, |menu| {
                menu.entry(format!("Run '{}'", row.name), None, act(Self::run))
                    .separator()
            })
            .entry("Change Language…", None, act(Self::change_language))
            .entry("Rename…", None, act(Self::rename))
            .entry("Copy…", None, act(Self::copy))
            .entry("Move to Project…", None, act(Self::move_to_project))
            .entry("Delete", None, act(Self::delete))
            .separator()
            .entry("Reveal in Finder", None, act(Self::reveal))
            .entry("Copy Path", None, act(Self::copy_path))
        });
        window.focus(&menu.focus_handle(cx), cx);
        let subscription = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.context_menu = None;
            cx.notify();
        });
        self.context_menu = Some((menu, position, subscription));
        cx.notify();
    }

    fn run(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.abs_path(row, cx);
        self.workspace
            .update(cx, |workspace, cx| run_scratch(workspace, path, window, cx))
            .ok();
    }

    fn reveal(&mut self, row: &Row, _: &mut Window, cx: &mut Context<Self>) {
        cx.reveal_path(&self.abs_path(row, cx));
    }

    fn copy_path(&mut self, row: &Row, _: &mut Window, cx: &mut Context<Self>) {
        let path = self.abs_path(row, cx).to_string_lossy().into_owned();
        cx.write_to_clipboard(ClipboardItem::new_string(path));
    }

    /// Asks for a name with `NameModal`, then calls `then` with it.
    fn ask_name(
        &self,
        title: &'static str,
        initial: String,
        then: impl FnOnce(&mut Self, String, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, move |window, cx| {
                    NameModal::new(
                        title,
                        &initial,
                        move |name, window, cx| {
                            this.update(cx, |this, cx| then(this, name, window, cx))
                                .ok();
                        },
                        window,
                        cx,
                    )
                })
            })
            .ok();
    }

    fn rename(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        let path = row.path.clone();
        self.ask_name(
            "Rename",
            row.name.to_string(),
            move |this, name, _, cx| this.rename_entry(&path, &name, cx),
            window,
            cx,
        );
    }

    /// Renames `path` to `name` in the same folder; open tabs follow.
    fn rename_entry(&mut self, path: &Arc<RelPath>, name: &str, cx: &mut Context<Self>) {
        let Some(worktree) = &self.worktree else {
            return;
        };
        let (Some(entry), Some(parent), Ok(name_path)) = (
            worktree.read(cx).entry_for_path(path).map(|entry| entry.id),
            path.parent(),
            RelPath::new(Path::new(name), PathStyle::local()),
        ) else {
            return;
        };
        let new_path = parent.join(&name_path).as_rel_path().into_arc();
        let worktree_id = worktree.read(cx).id();
        let task = self.project.update(cx, |project, cx| {
            project.rename_entry(
                entry,
                ProjectPath {
                    worktree_id,
                    path: new_path.clone(),
                },
                cx,
            )
        });
        self.selected = Some(new_path);
        self.report_failure(task, "Couldn't rename", cx);
    }

    fn report_failure<T: 'static>(
        &self,
        task: Task<anyhow::Result<T>>,
        what: &'static str,
        cx: &mut Context<Self>,
    ) {
        let workspace = self.workspace.clone();
        cx.spawn(async move |_, cx| {
            if let Err(error) = task.await {
                workspace
                    .update(cx, |workspace, cx| {
                        notify(workspace, format!("{what}: {error}"), cx)
                    })
                    .ok();
            }
        })
        .detach();
    }

    fn change_language(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        let path = row.path.clone();
        let Some(parent) = path.parent() else {
            return;
        };
        let siblings = self.sibling_names(parent, cx);
        let name = row.name.to_string();
        let registry = self.project.read(cx).languages().clone();
        let current = language_for_file(&registry, &name);
        let this = cx.entity().downgrade();
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, move |window, cx| {
                    LanguageSelector::pick(
                        registry.clone(),
                        current,
                        move |language, _, cx| {
                            let (stem, extension) = scratch_file_for(&registry, language.as_ref());
                            let mut new_name = if extension.is_empty() {
                                stem
                            } else {
                                with_extension(&name, &extension)
                            };
                            if new_name != name && siblings.contains(&new_name) {
                                new_name = free_name(
                                    stem_of(&new_name),
                                    extension_of(&new_name),
                                    &siblings,
                                );
                            }
                            if new_name != name {
                                this.update(cx, |this, cx| this.rename_entry(&path, &new_name, cx))
                                    .ok();
                            }
                        },
                        window,
                        cx,
                    )
                })
            })
            .ok();
    }

    fn copy(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        let path = row.path.clone();
        let Some(parent) = path.parent().map(RelPath::into_arc) else {
            return;
        };
        let initial = free_name(
            stem_of(&row.name),
            extension_of(&row.name),
            &self.sibling_names(&parent, cx),
        );
        self.ask_name(
            "Copy",
            initial,
            move |this, name, window, cx| {
                let (Some(worktree), Ok(name_path)) = (
                    this.worktree.clone(),
                    RelPath::new(Path::new(&name), PathStyle::local()),
                ) else {
                    return;
                };
                let Some(entry) = worktree
                    .read(cx)
                    .entry_for_path(&path)
                    .map(|entry| entry.id)
                else {
                    return;
                };
                let new_path = parent.join(&name_path).as_rel_path().into_arc();
                let worktree_id = worktree.read(cx).id();
                let target = worktree.read(cx).abs_path().join(new_path.as_std_path());
                let task = this.project.update(cx, |project, cx| {
                    project.copy_entry(
                        entry,
                        ProjectPath {
                            worktree_id,
                            path: new_path.clone(),
                        },
                        cx,
                    )
                });
                this.selected = Some(new_path);
                let workspace = this.workspace.clone();
                window
                    .spawn(cx, async move |cx| match task.await {
                        Ok(_) => open_scratch(&workspace, target, false, cx).await,
                        Err(error) => {
                            crate::report(&workspace, format!("Couldn't copy: {error}"), cx)
                        }
                    })
                    .detach();
            },
            window,
            cx,
        );
    }

    /// Moves a scratch into the project (a path relative to its first folder).
    fn move_to_project(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.abs_path(row, cx);
        let Some(project_root) = self
            .project
            .read(cx)
            .visible_worktrees(cx)
            .next()
            .map(|worktree| worktree.read(cx).abs_path().to_path_buf())
        else {
            self.workspace
                .update(cx, |workspace, cx| {
                    notify(workspace, "Open a project folder first.", cx)
                })
                .ok();
            return;
        };
        let this = cx.entity().downgrade();
        let initial = row.name.to_string();
        let project_name = project_root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, move |window, cx| {
                    NameModal::new_path(
                        format!("Move to Project ({project_name})"),
                        "Path in project",
                        &initial,
                        move |relative, window, cx| {
                            let target = project_root.join(relative);
                            this.update(cx, |this, cx| this.move_file(source, target, window, cx))
                                .ok();
                        },
                        window,
                        cx,
                    )
                })
            })
            .ok();
    }

    fn move_file(
        &mut self,
        source: PathBuf,
        target: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fs = self.project.read(cx).fs().clone();
        let save = save_if_dirty(&self.project, &source, cx);
        let workspace = self.workspace.clone();
        let this = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let moved = async {
                    save.await?;
                    fs.rename(
                        &source,
                        &target,
                        RenameOptions {
                            overwrite: false,
                            ignore_if_exists: false,
                            create_parents: true,
                        },
                    )
                    .await
                }
                .await;
                if let Err(error) = moved {
                    crate::report(&workspace, format!("Couldn't move: {error}"), cx);
                    return;
                }
                this.update_in(cx, |this, window, cx| {
                    this.close_tabs_under(&source, window, cx)
                })
                .ok();
                open_scratch(&workspace, target, true, cx).await;
            })
            .detach();
    }

    fn delete(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.abs_path(row, cx);
        let fs = self.project.read(cx).fs().clone();
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Delete \"{}\"?", row.name),
            Some("It moves to the Trash."),
            &["Move to Trash", "Cancel"],
            cx,
        );
        let workspace = self.workspace.clone();
        cx.spawn_in(window, async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            let options = RemoveOptions {
                recursive: false,
                ignore_if_not_exists: true,
            };
            if let Err(error) = fs.trash(&path, options).await {
                crate::report(&workspace, format!("Couldn't delete: {error}"), cx);
                return;
            }
            this.update_in(cx, |this, window, cx| {
                this.close_tabs_under(&path, window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// Closes the tabs of files at or under `path` (moved or deleted).
    fn close_tabs_under(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.project.clone();
        self.workspace
            .update(cx, |workspace, cx| {
                for pane in workspace.panes().to_vec() {
                    let items: Vec<EntityId> = pane
                        .read(cx)
                        .items()
                        .filter(|item| {
                            item_path(item.as_ref(), &project, cx)
                                .is_some_and(|item_path| item_path.starts_with(path))
                        })
                        .map(|item| item.item_id())
                        .collect();
                    for item in items {
                        pane.update(cx, |pane, cx| {
                            pane.close_item_by_id(item, SaveIntent::Skip, window, cx)
                        })
                        .detach_and_log_err(cx);
                    }
                }
            })
            .ok();
    }

    fn on_workspace_event(
        &mut self,
        workspace: Entity<Workspace>,
        event: &workspace::Event,
        cx: &mut Context<Self>,
    ) {
        match event {
            workspace::Event::ItemAdded { item } => {
                if let Some(path) = item_path(item.as_ref(), &self.project, cx)
                    && path.starts_with(scratches_dir())
                {
                    self.open_scratches.insert(item.item_id(), path);
                }
            }
            workspace::Event::ItemRemoved { item_id } => {
                let Some(path) = self.open_scratches.remove(item_id) else {
                    return;
                };
                let still_open = workspace.read(cx).items(cx).any(|item| {
                    item_path(item.as_ref(), &self.project, cx).as_ref() == Some(&path)
                });
                if !still_open {
                    self.delete_if_empty(path, cx);
                }
            }
            workspace::Event::ActiveItemChanged => self.reveal_active(workspace, cx),
            _ => {}
        }
    }

    /// Closing an empty scratch deletes it, like PhpStorm.
    fn delete_if_empty(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let fs = self.project.read(cx).fs().clone();
        cx.background_spawn(async move {
            if let Ok(Some(metadata)) = fs.metadata(&path).await
                && !metadata.is_dir
                && metadata.len == 0
            {
                fs.remove_file(
                    &path,
                    RemoveOptions {
                        recursive: false,
                        ignore_if_not_exists: true,
                    },
                )
                .await
                .log_err();
            }
        })
        .detach();
    }

    /// Selects the active editor's scratch in the tree (expanding its folders).
    fn reveal_active(&mut self, workspace: Entity<Workspace>, cx: &mut Context<Self>) {
        let Some(path) = workspace
            .read(cx)
            .active_item(cx)
            .and_then(|item| item_path(item.as_ref(), &self.project, cx))
        else {
            return;
        };
        let Some(relative) = path
            .strip_prefix(scratches_dir())
            .ok()
            .and_then(|relative| RelPath::new(relative, PathStyle::local()).ok())
            .map(|relative| relative.into_arc())
        else {
            return;
        };
        if let Some(index) = self.rows.iter().position(|row| row.path == relative) {
            self.scroll_handle
                .scroll_to_item(index, gpui::ScrollStrategy::Center);
        }
        self.selected = Some(relative);
        cx.notify();
    }

    fn new_scratch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |workspace, cx| new_scratch_file(workspace, window, cx))
            .ok();
    }

    fn selected_index(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.rows.iter().position(|row| &row.path == selected)
    }

    fn select_index(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        self.selected = Some(row.path.clone());
        self.scroll_handle
            .scroll_to_item(index, gpui::ScrollStrategy::Center);
        cx.notify();
    }

    fn select_next(&mut self, _: &menu::SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        let next = self.selected_index().map_or(0, |index| index + 1);
        self.select_index(next.min(self.rows.len().saturating_sub(1)), cx);
    }

    fn select_previous(
        &mut self,
        _: &menu::SelectPrevious,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self
            .selected_index()
            .map_or(0, |index| index.saturating_sub(1));
        self.select_index(previous, cx);
    }

    fn confirm(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected_index().and_then(|index| self.rows.get(index)) else {
            return;
        };
        let path = self.abs_path(row, cx);
        let workspace = self.workspace.clone();
        window
            .spawn(cx, async move |cx| {
                open_scratch(&workspace, path, true, cx).await
            })
            .detach();
    }

    fn render_row(&self, index: usize, now: SystemTime, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(index).cloned() else {
            return div().into_any_element();
        };
        let selected = self.selected.as_ref() == Some(&row.path);
        let icon = FileIcons::get_icon(Path::new(row.name.as_ref()), cx)
            .map(Icon::from_path)
            .unwrap_or_else(|| Icon::new(IconName::File))
            .color(Color::Muted);
        let age = row.modified.map(|modified| age_label(now, modified));
        let click_row = row.clone();
        let menu_row = row.clone();
        ListItem::new(("scratch-row", index))
            .toggle_state(selected)
            .spacing(ListItemSpacing::Dense)
            .start_slot(icon)
            .child(
                h_flex()
                    .min_w_0()
                    .flex_1()
                    .child(Label::new(row.label).single_line().truncate()),
            )
            .when_some(age, |item, age| {
                item.end_slot(
                    Label::new(age)
                        .size(LabelSize::Small)
                        .color(Color::Muted)
                        .single_line(),
                )
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.click(&click_row, event, window, cx)
            }))
            .on_secondary_mouse_down(cx.listener(
                move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.deploy_menu(menu_row.clone(), event.position, window, cx)
                },
            ))
            .into_any_element()
    }
}

/// How long ago `modified` was, for the right edge of a row.
fn age_label(now: SystemTime, modified: SystemTime) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    let seconds = now
        .duration_since(modified)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    match seconds {
        seconds if seconds < MINUTE => "just now".to_string(),
        seconds if seconds < HOUR => format!("{} min ago", seconds / MINUTE),
        seconds if seconds < DAY => format!("{} h ago", seconds / HOUR),
        seconds if seconds < 2 * DAY => "yesterday".to_string(),
        seconds if seconds < 60 * DAY => format!("{} days ago", seconds / DAY),
        seconds if seconds < 730 * DAY => format!("{} months ago", seconds / (30 * DAY)),
        seconds => format!("{} years ago", seconds / (365 * DAY)),
    }
}

fn item_path(item: &dyn ItemHandle, project: &Entity<Project>, cx: &App) -> Option<PathBuf> {
    let project_path = item.project_path(cx)?;
    project.read(cx).absolute_path(&project_path, cx)
}

impl Focusable for ScratchesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<PanelEvent> for ScratchesPanel {}

impl Render for ScratchesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = h_flex()
            .pl_3()
            .pr_1()
            .py_1()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Label::new("Scratches").size(LabelSize::Small).truncate()),
            )
            .child(
                IconButton::new("scratches-new", IconName::Plus)
                    .icon_size(IconSize::Small)
                    .tooltip(|_, cx| Tooltip::for_action("New Scratch File", &NewScratchFile, cx))
                    .on_click(cx.listener(|this, _, window, cx| this.new_scratch(window, cx))),
            );
        let search = div().p_2().child(
            h_flex()
                .h_7()
                .px_2()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().colors().border_variant)
                .bg(cx.theme().colors().editor_background)
                .child(self.search.clone()),
        );
        let body = if self.rows.is_empty() {
            let message = if self.has_scratches {
                "No scratch file matches the search."
            } else {
                "No scratch files yet."
            };
            v_flex()
                .flex_1()
                .p_3()
                .gap_2()
                .items_start()
                .child(Label::new(message).color(Color::Muted))
                .when(!self.has_scratches, |body| {
                    body.child(
                        Button::new("scratches-empty-new", "New Scratch File")
                            .style(ButtonStyle::Outlined)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.new_scratch(window, cx)),
                            ),
                    )
                })
                .into_any_element()
        } else {
            let now = SystemTime::now();
            uniform_list(
                "scratch-rows",
                self.rows.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range.map(|index| this.render_row(index, now, cx)).collect()
                }),
            )
            .flex_1()
            .size_full()
            .track_scroll(&self.scroll_handle)
            .into_any_element()
        };
        v_flex()
            .id("scratches-panel")
            .key_context("ScratchesPanel")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::confirm))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.search.focus_handle(cx).is_focused(window) {
                        window.focus(&this.focus_handle, cx);
                    }
                }),
            )
            .size_full()
            .bg(cx.theme().colors().panel_background)
            .child(header)
            .child(search)
            .child(body)
            .children(self.context_menu.as_ref().map(|(menu, position, _)| {
                deferred(
                    anchored()
                        .position(*position)
                        .anchor(gpui::Anchor::TopLeft)
                        .child(menu.clone()),
                )
                .with_priority(1)
            }))
    }
}

impl Panel for ScratchesPanel {
    fn persistent_name() -> &'static str {
        "ScratchesPanel"
    }

    fn panel_key() -> &'static str {
        "ScratchesPanel"
    }

    fn position(&self, _: &Window, cx: &App) -> DockPosition {
        self.position
            .unwrap_or_else(|| match ProjectPanelSettings::get_global(cx).dock {
                DockSide::Left => DockPosition::Left,
                DockSide::Right => DockPosition::Right,
            })
    }

    fn position_is_valid(&self, position: DockPosition) -> bool {
        matches!(position, DockPosition::Left | DockPosition::Right)
    }

    fn set_position(&mut self, position: DockPosition, _: &mut Window, cx: &mut Context<Self>) {
        self.position = Some(position);
        let value = match position {
            DockPosition::Left | DockPosition::Bottom => "left",
            DockPosition::Right => "right",
        };
        let kvp = KeyValueStore::global(cx);
        db::write_and_log(cx, move || async move {
            kvp.write_kvp(DOCK_POSITION_KEY.into(), value.into()).await
        });
        cx.notify();
    }

    fn default_size(&self, _: &Window, _: &App) -> Pixels {
        px(260.)
    }

    fn icon(&self, _: &Window, _: &App) -> Option<IconName> {
        Some(IconName::Notepad)
    }

    fn icon_tooltip(&self, _: &Window, _: &App) -> Option<&'static str> {
        Some("Scratches")
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(ToggleFocus)
    }

    fn activation_priority(&self) -> u32 {
        23
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages_read_like_a_file_list() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let ago = |seconds: u64| age_label(now, now - Duration::from_secs(seconds));
        assert_eq!(ago(5), "just now");
        assert_eq!(ago(125), "2 min ago");
        assert_eq!(ago(3 * 3600 + 10), "3 h ago");
        assert_eq!(ago(30 * 3600), "yesterday");
        assert_eq!(ago(5 * 86400), "5 days ago");
        assert_eq!(ago(90 * 86400), "3 months ago");
        assert_eq!(ago(800 * 86400), "2 years ago");
        // A clock that moved back must not panic.
        assert_eq!(age_label(now, now + Duration::from_secs(60)), "just now");
    }
}
