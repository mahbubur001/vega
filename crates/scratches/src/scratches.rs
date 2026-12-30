//! Scratch files, like PhpStorm's "Scratches and Consoles": files kept
//! outside projects in VEGA's config folder, listed in a section below the
//! project tree that the Scratches button in the panel strip shows and hides.
//! New Scratch File
//! asks for a language; scratch buffers are plain text and reused after five.

mod list_picker;
mod naming;
mod new_scratch_picker;
mod run_bar;
mod section;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::Context as _;
use db::kvp::KeyValueStore;
use editor::{Editor, actions::MoveToEnd};
use file_icons::FileIcons;
use fs::Fs;
use futures::StreamExt as _;
use gpui::{
    App, AppContext as _, AsyncWindowContext, Context, Entity, Global, Render, Task, TaskExt as _,
    WeakEntity, Window,
};
use language::LanguageRegistry;
use project::{Project, ProjectPath};
use project_panel::ProjectPanel;
use project_panel::project_panel_settings::ProjectPanelSettings;
use settings::{DockSide, Settings as _};
use settings::{SeedQuerySetting, SettingsStore};
use ui::Tooltip;
use ui::prelude::*;
use util::ResultExt as _;
use workspace::notifications::NotificationId;
use workspace::searchable::SearchableItem as _;
use workspace::{
    HideStatusItem, ItemHandle, OpenOptions, OpenVisible, Pane, Panel as _, StatusItemView,
    StripButton, Toast, Workspace, show_strip_button, strip_button_hidden, strip_button_look,
    strip_enabled,
};
use zed_actions::scratches::{
    NewScratchBuffer, NewScratchFile, RevealScratchesFolder, RunScratch, ShowScratchFiles,
    ToggleFocus,
};

use crate::list_picker::{ListPicker, PickerEntry};
use crate::naming::{extension_of, free_name, next_buffer_name, run_command};
use crate::new_scratch_picker::{NewScratchPicker, load_recent, recent_from_scratches};
use crate::run_bar::RunBar;

/// Where scratch files live (outside every project).
pub fn scratches_dir() -> PathBuf {
    paths::config_dir().join("scratches")
}

pub fn init(cx: &mut App) {
    // Like IntelliJ: scratch files save as you type and never ask on close.
    cx.default_global::<workspace::item::AlwaysAutosaveFolders>()
        .0
        .push(scratches_dir());
    cx.observe_new(|workspace: &mut Workspace, _, _| {
        workspace
            .register_action(|workspace, _: &NewScratchFile, window, cx| {
                new_scratch_file(workspace, window, cx)
            })
            .register_action(|workspace, _: &NewScratchBuffer, window, cx| {
                new_scratch_buffer(workspace, window, cx)
            })
            .register_action(|workspace, _: &ShowScratchFiles, window, cx| {
                show_scratch_files(workspace, window, cx)
            })
            .register_action(|workspace, _: &RunScratch, window, cx| {
                match active_scratch(workspace, cx) {
                    Some(path) => run_scratch(workspace, path, window, cx),
                    None => notify(workspace, "The active file isn't a scratch file.", cx),
                }
            })
            .register_action(|_, _: &RevealScratchesFolder, _, cx| {
                cx.reveal_path(&scratches_dir())
            });
    })
    .detach();

    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        let Some(window) = window else {
            return;
        };
        if !workspace.project().read(cx).is_local() {
            return;
        }
        workspace.register_action(|workspace, _: &ToggleFocus, window, cx| {
            toggle_scratches(workspace, window, cx)
        });
        let handle = cx.entity().downgrade();
        let view = cx
            .new(|cx| ScratchesButton::new(handle.clone(), true, cx))
            .into();
        let button = StripButton {
            name: BUTTON_NAME,
            label: "Scratches",
            view,
        };
        workspace.add_strip_button(button, cx);
        // The Run bar, in every pane.
        let weak_workspace = cx.entity().downgrade();
        let project = workspace.project().clone();
        let add_bar = move |pane: &Entity<Pane>, window: &mut Window, cx: &mut App| {
            let bar = cx.new(|_| RunBar::new(weak_workspace.clone(), project.clone()));
            pane.update(cx, |pane, cx| {
                pane.toolbar()
                    .update(cx, |toolbar, cx| toolbar.add_item(bar, window, cx));
            });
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
        // Without the strip, it sits with the project panel's own button.
        let on_right = ProjectPanelSettings::get_global(cx).dock == DockSide::Right;
        let button = cx.new(|cx| ScratchesButton::new(handle, false, cx));
        workspace.status_bar().update(cx, |status_bar, cx| {
            if on_right {
                status_bar.add_right_item(button, window, cx);
            } else {
                status_bar.add_left_item(button, window, cx);
            }
        });
    })
    .detach();

    cx.observe_new(|panel: &mut ProjectPanel, window, cx| {
        let Some(window) = window else {
            return;
        };
        if !panel.project().read(cx).is_local() {
            return;
        }
        let workspace = panel.workspace();
        let project = panel.project().clone();
        let panel_handle = cx.entity().downgrade();
        let section = cx
            .new(|cx| section::ScratchesSection::new(workspace, project, panel_handle, window, cx));
        if scratches_visible(cx) {
            panel.set_bottom_section(Some(section.clone().into()), cx);
        }
        // The section also keeps the scratches folder loaded while it's hidden.
        cx.on_release(move |_, _| drop(section)).detach();
    })
    .detach();
}

const VISIBLE_KEY: &str = "vega_scratches_section_visible";

/// Whether the Scratches section is shown under the project tree (in every window).
pub(crate) struct ScratchesVisible(bool);

impl Global for ScratchesVisible {}

pub(crate) fn scratches_visible(cx: &mut App) -> bool {
    if !cx.has_global::<ScratchesVisible>() {
        let visible = KeyValueStore::global(cx)
            .read_kvp(VISIBLE_KEY)
            .log_err()
            .flatten()
            .is_some_and(|value| value == "1");
        cx.set_global(ScratchesVisible(visible));
    }
    cx.global::<ScratchesVisible>().0
}

fn toggle_scratches(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    // Hiding a section that isn't on screen would look like nothing happened.
    let visible = !(scratches_visible(cx) && project_panel_open(workspace, cx));
    cx.set_global(ScratchesVisible(visible));
    let kvp = KeyValueStore::global(cx);
    let value = if visible { "1" } else { "0" };
    db::write_and_log(cx, move || async move {
        kvp.write_kvp(VISIBLE_KEY.into(), value.into()).await
    });
    if visible {
        workspace.focus_panel::<ProjectPanel>(window, cx);
    }
}

fn project_panel_open(workspace: &Workspace, cx: &App) -> bool {
    workspace.all_docks().into_iter().any(|dock| {
        dock.read(cx)
            .visible_panel()
            .is_some_and(|panel| panel.persistent_name() == ProjectPanel::persistent_name())
    })
}

const BUTTON_NAME: &str = "Scratches";

/// The Scratches button: one in the panel strip and one in the status bar, of
/// which the setting `status_bar.panel_strip` shows one.
struct ScratchesButton {
    workspace: WeakEntity<Workspace>,
    in_strip: bool,
    _observe: [gpui::Subscription; 2],
}

impl ScratchesButton {
    fn new(workspace: WeakEntity<Workspace>, in_strip: bool, cx: &mut Context<Self>) -> Self {
        Self {
            workspace,
            in_strip,
            _observe: [
                cx.observe_global::<ScratchesVisible>(|_, cx| cx.notify()),
                cx.observe_global::<SettingsStore>(|_, cx| cx.notify()),
            ],
        }
    }
}

impl Render for ScratchesButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.in_strip != strip_enabled(cx) || strip_button_hidden(BUTTON_NAME, cx) {
            return gpui::Empty.into_any_element();
        }
        let is_shown = scratches_visible(cx)
            && self
                .workspace
                .upgrade()
                .is_some_and(|workspace| project_panel_open(workspace.read(cx), cx));
        let button = IconButton::new("scratches-toggle", IconName::Notepad)
            .icon_size(IconSize::Small)
            .toggle_state(is_shown)
            .tab_index(0isize)
            .aria_label("Scratches")
            .tooltip(|_, cx| Tooltip::for_action("Scratches", &ToggleFocus, cx))
            .on_click(|_, window, cx| {
                window.dispatch_action(Box::new(ToggleFocus), cx);
            });
        if self.in_strip {
            strip_button_look(BUTTON_NAME, button, is_shown, cx)
        } else {
            button.into_any_element()
        }
    }
}

impl StatusItemView for ScratchesButton {
    fn set_active_pane_item(
        &mut self,
        _: Option<&dyn ItemHandle>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn hide_setting(&self, _: &App) -> Option<HideStatusItem> {
        Some(show_strip_button(BUTTON_NAME, false))
    }
}

/// How a scratch in `language` is named, `(stem, extension)`: `scratch.php`
/// for PHP, the file name itself for languages matched by name.
pub(crate) fn scratch_file_for(
    registry: &Arc<LanguageRegistry>,
    language: &str,
) -> (String, String) {
    if language == "Plain Text" {
        return ("scratch".into(), "txt".into());
    }
    let suffixes: Vec<String> = registry
        .available_language_for_name(language)
        .map(|language| {
            language
                .matcher()
                .path_suffixes
                .iter()
                .map(|suffix| suffix.to_string())
                .collect()
        })
        .unwrap_or_default();
    file_for_suffixes(&suffixes)
}

fn file_for_suffixes(suffixes: &[String]) -> (String, String) {
    let scratch = |extension: &str| ("scratch".to_string(), extension.to_string());
    if let Some(extension) = suffixes.iter().find(|suffix| is_plain_extension(suffix)) {
        return scratch(extension);
    }
    if let Some(extension) = suffixes
        .iter()
        .filter_map(|suffix| suffix.strip_prefix('.'))
        .find(|suffix| is_plain_extension(suffix))
    {
        return scratch(extension);
    }
    if let Some(name) = suffixes
        .iter()
        .find(|suffix| !suffix.is_empty() && !suffix.contains(['/', '*', '.']))
    {
        return (name.clone(), String::new());
    }
    scratch("txt")
}

/// The language whose files look like `name` (for "(current)" in Change Language).
pub(crate) fn language_for_file(registry: &Arc<LanguageRegistry>, name: &str) -> Option<String> {
    let extension = extension_of(name);
    registry.language_names().into_iter().find_map(|language| {
        let available = registry.available_language_for_name(language.as_ref())?;
        available
            .matcher()
            .path_suffixes
            .iter()
            .any(|suffix| {
                (!extension.is_empty() && suffix.trim_start_matches('.') == extension)
                    || suffix.as_ref() == name
            })
            .then(|| language.to_string())
    })
}

/// A suffix usable as `scratch.<suffix>` ("php", "c++"), not a file name
/// ("TAG_EDITMSG", ".env").
fn is_plain_extension(suffix: &str) -> bool {
    !suffix.is_empty()
        && suffix
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '-' | '_'))
}

/// The text selected in the active editor (if any) and that editor's language.
fn selection_and_language(
    workspace: &Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> (Option<String>, Option<String>) {
    let Some(editor) = workspace.active_item_as::<Editor>(cx) else {
        return (None, None);
    };
    let text = editor.update(cx, |editor, cx| {
        editor.query_suggestion(Some(SeedQuerySetting::Selection), window, cx)
    });
    let language = editor
        .read(cx)
        .buffer()
        .read(cx)
        .as_singleton()
        .and_then(|buffer| buffer.read(cx).language().map(|language| language.name()))
        .map(|name| name.to_string());
    ((!text.is_empty()).then_some(text), language)
}

/// File › New › Scratch File: choose a language (recently used ones first),
/// then create and open `scratch.<ext>` (with the editor's selection, if any).
pub(crate) fn new_scratch_file(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let (selection, language) = selection_and_language(workspace, window, cx);
    if let Some(recent) = load_recent(cx) {
        pick_scratch_language(workspace, recent, selection, language, window, cx);
        return;
    }
    // The first time, the history comes from the scratches that exist.
    let registry = workspace.project().read(cx).languages().clone();
    let fs = workspace.project().read(cx).fs().clone();
    cx.spawn_in(window, async move |workspace, cx| {
        let scratches: Vec<PathBuf> = all_scratches(fs.as_ref())
            .await
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        let recent = recent_from_scratches(&registry, &scratches);
        workspace.update_in(cx, |workspace, window, cx| {
            pick_scratch_language(workspace, recent, selection, language, window, cx);
        })
    })
    .detach_and_log_err(cx);
}

fn pick_scratch_language(
    workspace: &mut Workspace,
    recent: Vec<String>,
    selection: Option<String>,
    language: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let registry = workspace.project().read(cx).languages().clone();
    let fs = workspace.project().read(cx).fs().clone();
    let handle = cx.entity().downgrade();
    // Selected text goes into the scratch, so its language is the likely one.
    let preselect = language.filter(|_| selection.is_some());
    workspace.toggle_modal(window, cx, move |window, cx| {
        NewScratchPicker::new(
            &registry.clone(),
            recent,
            preselect,
            move |name, window, cx| {
                let (stem, extension) = scratch_file_for(&registry, &name);
                let content = first_content(&extension, selection.unwrap_or_default());
                create_scratch(
                    handle,
                    fs,
                    NewName::Scratch { stem, extension },
                    content,
                    window,
                    cx,
                );
            },
            window,
            cx,
        )
    });
}

/// PHP needs its opening tag, as PhpStorm writes it. Selected text that is a
/// template or has the tag stays as it is.
fn first_content(extension: &str, selection: String) -> String {
    let start = selection.trim_start();
    if extension != "php" || start.starts_with('<') || selection.contains("<?") {
        selection
    } else {
        format!("<?php\n{selection}")
    }
}

/// File › New › Scratch Buffer: a plain-text `bufferN.txt`.
fn new_scratch_buffer(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let fs = workspace.project().read(cx).fs().clone();
    create_scratch(
        cx.entity().downgrade(),
        fs,
        NewName::Buffer,
        String::new(),
        window,
        cx,
    );
}

pub(crate) enum NewName {
    /// `<stem>.<extension>`, numbered when taken.
    Scratch { stem: String, extension: String },
    /// The next `bufferN.txt`, reused after five.
    Buffer,
}

/// Creates the scratch (or reuses a buffer) in the scratches folder and opens it.
pub(crate) fn create_scratch(
    workspace: WeakEntity<Workspace>,
    fs: Arc<dyn Fs>,
    name: NewName,
    content: String,
    window: &mut Window,
    cx: &mut App,
) {
    window
        .spawn(cx, async move |cx| {
            let dir = scratches_dir();
            let is_new = matches!(name, NewName::Scratch { .. });
            let result = async {
                fs.create_dir(&dir).await?;
                let existing = list_dir(fs.as_ref(), &dir).await;
                let path = match name {
                    NewName::Scratch { stem, extension } => {
                        let names: HashSet<String> =
                            existing.into_iter().map(|(name, _, _)| name).collect();
                        let path = dir.join(free_name(&stem, &extension, &names));
                        fs.write(&path, content.as_bytes()).await?;
                        path
                    }
                    NewName::Buffer => {
                        let files: Vec<(String, SystemTime)> = existing
                            .into_iter()
                            .filter(|(_, is_dir, _)| !is_dir)
                            .map(|(name, _, modified)| (name, modified))
                            .collect();
                        let path = dir.join(next_buffer_name(&files));
                        if !fs.is_file(&path).await {
                            fs.write(&path, b"").await?;
                        }
                        path
                    }
                };
                anyhow::Ok(path)
            }
            .await;
            match result {
                Ok(path) => {
                    let item = open_scratch(&workspace, path, true, cx).await;
                    if is_new && let Some(editor) = item.and_then(|item| item.downcast::<Editor>())
                    {
                        editor
                            .update_in(cx, |editor, window, cx| {
                                editor.move_to_end(&MoveToEnd, window, cx)
                            })
                            .ok();
                    }
                }
                Err(error) => report(
                    &workspace,
                    format!("Couldn't create the scratch: {error}"),
                    cx,
                ),
            }
        })
        .detach();
}

/// Opens `path` (a scratch) in the workspace without adding it to the project.
pub(crate) async fn open_scratch(
    workspace: &WeakEntity<Workspace>,
    path: PathBuf,
    focus: bool,
    cx: &mut AsyncWindowContext,
) -> Option<Box<dyn ItemHandle>> {
    let open = workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_abs_path(
            path,
            OpenOptions {
                visible: Some(OpenVisible::None),
                focus: Some(focus),
                ..Default::default()
            },
            window,
            cx,
        )
    });
    match open.ok()?.await {
        Ok(item) => Some(item),
        Err(error) => {
            report(workspace, format!("Couldn't open the scratch: {error}"), cx);
            None
        }
    }
}

/// Names, kinds and modification times of the entries in `dir`.
pub(crate) async fn list_dir(fs: &dyn Fs, dir: &Path) -> Vec<(String, bool, SystemTime)> {
    let mut entries = Vec::new();
    let Ok(mut paths) = fs.read_dir(dir).await else {
        return entries;
    };
    while let Some(path) = paths.next().await {
        let Ok(path) = path else { continue };
        let Some(name) = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            continue;
        };
        if name == ".DS_Store" {
            continue;
        }
        if let Ok(Some(metadata)) = fs.metadata(&path).await {
            entries.push((name, metadata.is_dir, metadata.mtime.timestamp_for_user()));
        }
    }
    entries
}

/// Every scratch file (in sub-folders too), most recently changed first.
async fn all_scratches(fs: &dyn Fs) -> Vec<(PathBuf, SystemTime)> {
    let mut files = Vec::new();
    let mut dirs = vec![scratches_dir()];
    while let Some(dir) = dirs.pop() {
        for (name, is_dir, modified) in list_dir(fs, &dir).await {
            if is_dir {
                dirs.push(dir.join(name));
            } else {
                files.push((dir.join(name), modified));
            }
        }
    }
    files.sort_by_key(|file| std::cmp::Reverse(file.1));
    files
}

/// Show Scratch Files: every scratch, most recently changed first.
fn show_scratch_files(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let fs = workspace.project().read(cx).fs().clone();
    let handle = cx.entity().downgrade();
    cx.spawn_in(window, async move |_, cx| {
        let files = all_scratches(fs.as_ref()).await;
        handle
            .update_in(cx, |workspace, window, cx| {
                if files.is_empty() {
                    notify(
                        workspace,
                        "No scratch files yet. Create one with New Scratch File.",
                        cx,
                    );
                    return;
                }
                let root = scratches_dir();
                let entries = files
                    .iter()
                    .map(|(path, _)| {
                        let name = path
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let folder = path
                            .parent()
                            .and_then(|parent| parent.strip_prefix(&root).ok())
                            .map(|folder| folder.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        PickerEntry {
                            icon: FileIcons::get_icon(path, cx),
                            label: name.into(),
                            detail: folder.into(),
                        }
                    })
                    .collect();
                let workspace_handle = cx.entity().downgrade();
                workspace.toggle_modal(window, cx, move |window, cx| {
                    ListPicker::new(
                        "Scratch files…",
                        entries,
                        0,
                        move |index, window, cx| {
                            let Some((path, _)) = files.get(index).cloned() else {
                                return;
                            };
                            window
                                .spawn(cx, async move |cx| {
                                    open_scratch(&workspace_handle, path, true, cx).await;
                                })
                                .detach();
                        },
                        window,
                        cx,
                    )
                });
            })
            .ok();
    })
    .detach();
}

/// The active editor's file, when it is a scratch.
fn active_scratch(workspace: &Workspace, cx: &App) -> Option<PathBuf> {
    let project_path = workspace.active_item(cx)?.project_path(cx)?;
    let path = workspace
        .project()
        .read(cx)
        .absolute_path(&project_path, cx)?;
    path.starts_with(scratches_dir()).then_some(path)
}

/// Runs a scratch in a terminal (`php`, `node`, `python3`… by extension),
/// saving it first.
pub(crate) fn run_scratch(
    workspace: &mut Workspace,
    path: PathBuf,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let extension = extension_of(&name).to_string();
    let php = run_bar::chosen_php(&path, cx)
        .unwrap_or_else(|| php_settings::config_for_project(workspace.project(), cx).php());
    let Some((program, mut args)) = run_command(&extension, &php) else {
        notify(
            workspace,
            format!("VEGA doesn't know how to run .{extension} scratches."),
            cx,
        );
        return;
    };
    args.push(path.to_string_lossy().into_owned());
    let cwd = workspace
        .project()
        .read(cx)
        .visible_worktrees(cx)
        .next()
        .map(|worktree| worktree.read(cx).abs_path().to_path_buf())
        .unwrap_or_else(scratches_dir);
    let label = format!("Run {name}");
    let spawn = task::SpawnInTerminal {
        id: task::TaskId(format!("vega-scratch-run-{}", path.display())),
        full_label: label.clone(),
        label,
        command_label: format!("{program} {}", args.join(" ")),
        command: Some(program),
        args,
        cwd: Some(cwd),
        use_new_terminal: false,
        allow_concurrent_runs: false,
        show_command: true,
        reveal: task::RevealStrategy::Always,
        ..Default::default()
    };
    let save = save_if_dirty(workspace.project(), &path, cx);
    cx.spawn_in(window, async move |workspace, cx| {
        save.await?;
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.spawn_in_terminal(spawn, window, cx).detach();
        })
    })
    .detach_and_log_err(cx);
}

/// Saves the open buffer of `path`, if it has unsaved changes.
pub(crate) fn save_if_dirty(
    project: &gpui::Entity<Project>,
    path: &Path,
    cx: &mut App,
) -> Task<anyhow::Result<()>> {
    let buffer = {
        let project = project.read(cx);
        project.find_worktree(path, cx).and_then(|(worktree, rel)| {
            project.get_open_buffer(
                &ProjectPath {
                    worktree_id: worktree.read(cx).id(),
                    path: rel,
                },
                cx,
            )
        })
    };
    match buffer {
        Some(buffer) if buffer.read(cx).is_dirty() => {
            let save = project.update(cx, |project, cx| project.save_buffer(buffer, cx));
            cx.background_spawn(async move { save.await.context("couldn't save the scratch") })
        }
        _ => Task::ready(Ok(())),
    }
}

struct ScratchesToast;

pub(crate) fn notify(
    workspace: &mut Workspace,
    message: impl Into<String>,
    cx: &mut Context<Workspace>,
) {
    workspace.show_toast(
        Toast::new(NotificationId::unique::<ScratchesToast>(), message.into()).autohide(),
        cx,
    );
}

pub(crate) fn report(
    workspace: &WeakEntity<Workspace>,
    message: String,
    cx: &mut AsyncWindowContext,
) {
    workspace
        .update(cx, |workspace, cx| {
            workspace.show_toast(
                Toast::new(NotificationId::unique::<ScratchesToast>(), message),
                cx,
            )
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_extensions_name_scratches() {
        assert!(is_plain_extension("php"));
        assert!(is_plain_extension("c++"));
        assert!(is_plain_extension("mp4"));
        assert!(!is_plain_extension(".env"));
        assert!(!is_plain_extension("TAG_EDITMSG"));
        assert!(!is_plain_extension("Dockerfile"));
        assert!(!is_plain_extension(""));
    }

    #[test]
    fn php_scratches_start_with_the_tag() {
        let content = |extension, selection: &str| first_content(extension, selection.into());
        assert_eq!(content("php", ""), "<?php\n");
        assert_eq!(content("php", "echo 1;"), "<?php\necho 1;");
        assert_eq!(content("php", "<?php echo 1;"), "<?php echo 1;");
        assert_eq!(content("php", "<b>a</b>"), "<b>a</b>");
        assert_eq!(content("js", ""), "");
    }

    #[test]
    fn scratches_are_named_after_the_language_suffixes() {
        let file = |suffixes: &[&str]| {
            file_for_suffixes(&suffixes.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(file(&["php", "phtml"]), ("scratch".into(), "php".into()));
        assert_eq!(file(&[".env", "env.*"]), ("scratch".into(), "env".into()));
        assert_eq!(
            file(&["TAG_EDITMSG", "COMMIT_EDITMSG"]),
            ("TAG_EDITMSG".into(), String::new())
        );
        assert_eq!(file(&[]), ("scratch".into(), "txt".into()));
    }
}
