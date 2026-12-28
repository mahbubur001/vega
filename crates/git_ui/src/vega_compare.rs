//! VEGA: Compare with Current (the branch popup's PhpStorm-style action). A
//! read-only tab with every file that differs between two revisions, and how
//! many commits each side has that the other doesn't.
//!
//! [`crate::branch_diff::BranchDiff`] can't do this: it shows what the current
//! branch changed since the merge base, which is nothing when the other branch
//! is simply ahead. Reads the repository with the `git` command, so it is for
//! local projects.

use std::any::{Any, TypeId};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context as _, Result, ensure};
use collections::HashMap;
use editor::{
    Addon, Editor, EditorEvent, EditorSettings, HiddenDiffHunkRenderer, MultiBuffer,
    SplittableEditor, multibuffer_context_lines,
};
use futures::{StreamExt as _, TryStreamExt as _, stream};
use git::repository::RepoPath;
use git::status::{FileStatus, StatusCode, TrackedStatus};
use gpui::{
    App, AppContext as _, AsyncWindowContext, Context, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, IntoElement, Render, SharedString, Task, WeakEntity, Window,
};
use language::{BufferId, Capability, OffsetRangeExt as _};
use multi_buffer::PathKey;
use project::{Project, ProjectPath, git_store::Repository};
use settings::{DiffViewStyle, Settings as _};
use ui::prelude::*;
use util::{ResultExt as _, command::new_command, rel_path::RelPath};
use workspace::{
    Item, ItemHandle as _, ItemNavHistory, Workspace, item::ItemEvent,
    searchable::SearchableItemHandle,
};

use crate::commit_view::{GitBlob, build_buffer, build_buffer_diff, worktree_id_for_repo_path};

/// More differing files than this aren't loaded; the header says how many.
const MAX_FILES: usize = 300;
/// Larger files are listed without their text.
const MAX_FILE_BYTES: usize = 1024 * 1024;
/// How many `git cat-file` processes run at once.
const PARALLEL_READS: usize = 8;

/// One side of a comparison.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side {
    /// What git resolves, e.g. `refs/heads/dev` (a full ref, so that a tag of
    /// the same name isn't picked instead).
    pub revision: String,
    /// What the tab shows, e.g. `dev`.
    pub label: SharedString,
}

impl Side {
    /// The files on disk; only for the new side.
    pub fn working_tree() -> Self {
        Self {
            revision: String::new(),
            label: "Working Tree".into(),
        }
    }

    fn is_working_tree(&self) -> bool {
        self.revision.is_empty()
    }
}

#[derive(Debug)]
struct Comparison {
    old_only_commits: usize,
    new_only_commits: usize,
    files: Vec<ComparedFile>,
    total_files: usize,
}

#[derive(Debug, PartialEq, Eq)]
struct ComparedFile {
    path: RepoPath,
    status: StatusCode,
    old: Content,
    new: Content,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Content {
    Missing,
    Text(String),
    /// Why the text isn't shown.
    NotShown(&'static str),
}

impl Content {
    fn from_bytes(bytes: Vec<u8>) -> Self {
        if bytes.len() > MAX_FILE_BYTES {
            return Content::NotShown("(large file not shown)");
        }
        if bytes.contains(&0) {
            return Content::NotShown("(binary file not shown)");
        }
        match String::from_utf8(bytes) {
            Ok(text) => Content::Text(text),
            Err(_) => Content::NotShown("(binary file not shown)"),
        }
    }
}

/// A line of `git diff --raw`; the ids are `None` where the file is missing.
#[derive(Debug, PartialEq, Eq)]
struct RawChange {
    path: String,
    status: StatusCode,
    old: Option<RawObject>,
    new: Option<RawObject>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RawObject {
    id: String,
    is_submodule: bool,
}

/// Parses `git diff --raw --no-abbrev --no-renames -z`.
fn parse_raw_diff(output: &str) -> Result<Vec<RawChange>> {
    let mut parts = output.split('\0');
    let mut changes = Vec::new();
    while let Some(metadata) = parts.next().filter(|part| !part.is_empty()) {
        let path = parts.next().context("git diff: missing path")?;
        let fields: Vec<&str> = metadata.trim_start_matches(':').split(' ').collect();
        let [old_mode, new_mode, old_id, new_id, status] = fields[..] else {
            anyhow::bail!("git diff: unexpected line {metadata:?}");
        };
        let object = |mode: &str, id: &str| {
            (!id.bytes().all(|byte| byte == b'0')).then(|| RawObject {
                id: id.to_string(),
                is_submodule: mode == "160000",
            })
        };
        changes.push(RawChange {
            path: path.to_string(),
            status: match status {
                "A" => StatusCode::Added,
                "D" => StatusCode::Deleted,
                "T" => StatusCode::TypeChanged,
                _ => StatusCode::Modified,
            },
            old: object(old_mode, old_id),
            new: object(new_mode, new_id),
        });
    }
    Ok(changes)
}

/// Parses `git rev-list --left-right --count a...b` ("3\t5").
fn parse_counts(output: &str) -> Option<(usize, usize)> {
    let (left, right) = output.trim().split_once('\t')?;
    Some((left.parse().ok()?, right.parse().ok()?))
}

async fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = new_command("git")
        .arg("--no-optional-locks")
        .args(args)
        .current_dir(dir)
        .output()
        .await
        .context("couldn't run git")?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args.first().unwrap_or(&""),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

async fn read_object(dir: &Path, object: Option<RawObject>) -> Result<Content> {
    match object {
        None => Ok(Content::Missing),
        Some(object) if object.is_submodule => {
            Ok(Content::Text(format!("Subproject commit {}\n", object.id)))
        }
        Some(object) => Ok(Content::from_bytes(
            git(dir, &["cat-file", "blob", &object.id]).await?,
        )),
    }
}

/// A file as it is on disk. For a link that is where it points, as in Git.
fn read_from_disk(dir: &Path, path: &str) -> Result<Content> {
    let path = dir.join(path);
    let metadata = std::fs::symlink_metadata(&path)?;
    if metadata.is_dir() {
        return Ok(Content::NotShown("(submodule not shown)"));
    }
    if metadata.is_symlink() {
        let target = std::fs::read_link(&path)?;
        return Ok(Content::Text(target.to_string_lossy().into_owned()));
    }
    if metadata.len() > MAX_FILE_BYTES as u64 {
        return Ok(Content::NotShown("(large file not shown)"));
    }
    Ok(Content::from_bytes(std::fs::read(&path)?))
}

async fn load(dir: &Path, old: &Side, new: &Side) -> Result<Comparison> {
    let on_disk = new.is_working_tree();
    let new_commit = if on_disk { "HEAD" } else { &new.revision };
    let range = format!("{}...{new_commit}", old.revision);
    let mut raw_args = vec![
        "diff",
        "--raw",
        "--no-abbrev",
        "--no-renames",
        "-z",
        &old.revision,
    ];
    if !on_disk {
        raw_args.push(&new.revision);
    }
    raw_args.push("--");
    let count_args = ["rev-list", "--left-right", "--count", &range, "--"];
    let (raw, counts) = futures::try_join!(git(dir, &raw_args), git(dir, &count_args))?;
    let (old_only_commits, new_only_commits) =
        parse_counts(&String::from_utf8_lossy(&counts)).context("git rev-list: no counts")?;

    let changes = parse_raw_diff(&String::from_utf8_lossy(&raw))?;
    let total_files = changes.len();
    let files = stream::iter(changes.into_iter().take(MAX_FILES))
        .map(|change| async move {
            // Git gives no id for a file that is only on disk.
            let is_on_disk =
                on_disk && change.new.is_none() && change.status != StatusCode::Deleted;
            let new = async {
                if is_on_disk {
                    read_from_disk(dir, &change.path)
                } else {
                    read_object(dir, change.new).await
                }
            };
            let (old, new) = futures::try_join!(read_object(dir, change.old), new)?;
            anyhow::Ok(ComparedFile {
                path: RepoPath::from_rel_path(RelPath::from_unix_str(&change.path)?),
                status: change.status,
                old,
                new,
            })
        })
        .buffered(PARALLEL_READS)
        .try_collect()
        .await?;
    Ok(Comparison {
        old_only_commits,
        new_only_commits,
        files,
        total_files,
    })
}

struct CompareAddon {
    file_statuses: HashMap<BufferId, FileStatus>,
}

impl Addon for CompareAddon {
    fn to_any(&self) -> &dyn Any {
        self
    }

    fn override_status_for_buffer_id(&self, buffer_id: BufferId, _: &App) -> Option<FileStatus> {
        self.file_statuses.get(&buffer_id).copied()
    }
}

pub struct CompareView {
    old: Side,
    new: Side,
    repository_id: EntityId,
    old_only_commits: usize,
    new_only_commits: usize,
    shown_files: usize,
    total_files: usize,
    editor: Entity<SplittableEditor>,
    _load_files: Task<()>,
}

/// Opens a tab with what changes when going from `old` to `new`. An open tab
/// with the same comparison is replaced, so it is never out of date.
pub fn open(
    old: Side,
    new: Side,
    repository: Entity<Repository>,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> Task<Result<()>> {
    let dir = repository.read(cx).work_directory_abs_path.clone();
    window.spawn(cx, async move |cx| {
        let comparison = {
            let (old, new) = (old.clone(), new.clone());
            cx.background_spawn(async move { load(&dir, &old, &new).await })
                .await?
        };
        workspace.update_in(cx, |workspace, window, cx| {
            let project = workspace.project().clone();
            let workspace_handle = cx.entity();
            let view = cx.new(|cx| {
                CompareView::new(
                    old,
                    new,
                    comparison,
                    repository,
                    project,
                    workspace_handle,
                    window,
                    cx,
                )
            });
            workspace.active_pane().clone().update(cx, |pane, cx| {
                let existing = pane
                    .items()
                    .enumerate()
                    .filter_map(|(ix, item)| Some((ix, item.downcast::<CompareView>()?)))
                    .find(|(_, item)| item.read(cx).is_same_comparison(view.read(cx)));
                let ix = existing.map(|(ix, item)| {
                    pane.remove_item(item.item_id(), false, false, window, cx);
                    ix
                });
                pane.add_item(Box::new(view), true, true, ix, window, cx);
            });
        })
    })
}

impl CompareView {
    #[allow(clippy::too_many_arguments)]
    fn new(
        old: Side,
        new: Side,
        comparison: Comparison,
        repository: Entity<Repository>,
        project: Entity<Project>,
        workspace: Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let multibuffer = cx.new(|cx| {
            let mut multibuffer = MultiBuffer::new(Capability::ReadOnly);
            multibuffer.set_all_diff_hunks_expanded(cx);
            multibuffer
        });
        let editor = cx.new(|cx| {
            let editor = SplittableEditor::new(
                EditorSettings::get_global(cx).diff_view_style,
                multibuffer,
                project.clone(),
                workspace,
                window,
                cx,
            );
            editor.set_diff_hunk_renderer(Some(Arc::new(HiddenDiffHunkRenderer)), cx);
            editor.rhs_editor().update(cx, |editor, cx| {
                editor.set_show_bookmarks(false, cx);
                editor.set_show_breakpoints(false, cx);
            });
            editor
        });

        let shown_files = comparison.files.len();
        let repository_id = repository.entity_id();
        let files = comparison.files;
        let _load_files = cx.spawn_in(window, async move |this, cx| {
            let mut file_statuses = HashMap::default();
            for file in files {
                let status = FileStatus::Tracked(TrackedStatus {
                    index_status: file.status,
                    worktree_status: StatusCode::Unmodified,
                });
                let added = Self::add_file(&this, file, &repository, &project, cx).await;
                if let Some(buffer_id) = added.log_err() {
                    file_statuses.insert(buffer_id, status);
                }
            }
            this.update(cx, |this, cx| {
                this.editor.update(cx, |editor, cx| {
                    editor.rhs_editor().update(cx, |editor, cx| {
                        editor.register_addon(CompareAddon { file_statuses });
                        cx.notify();
                    })
                })
            })
            .ok();
        });

        Self {
            old,
            new,
            repository_id,
            old_only_commits: comparison.old_only_commits,
            new_only_commits: comparison.new_only_commits,
            shown_files,
            total_files: comparison.total_files,
            editor,
            _load_files,
        }
    }

    async fn add_file(
        this: &WeakEntity<Self>,
        file: ComparedFile,
        repository: &Entity<Repository>,
        project: &Entity<Project>,
        cx: &mut AsyncWindowContext,
    ) -> Result<BufferId> {
        let (worktree_id, languages) = cx.update(|_, cx| {
            let project = project.read(cx);
            (
                worktree_id_for_repo_path(repository.read(cx), project, &file.path, cx),
                project.languages().clone(),
            )
        })?;
        let not_shown = match (&file.old, &file.new) {
            (Content::NotShown(why), _) | (_, Content::NotShown(why)) => Some(*why),
            _ => None,
        };
        let is_deleted = file.new == Content::Missing;
        let text = |content| match content {
            Content::Text(text) => Some(text),
            Content::Missing | Content::NotShown(_) => None,
        };
        let (old_text, new_text) = match not_shown {
            // The same text on both sides: a header and a note, no change.
            Some(why) => (Some(why.to_string()), why.to_string()),
            None => (text(file.old), text(file.new).unwrap_or_default()),
        };
        let blob = Arc::new(GitBlob {
            display_name: file
                .path
                .file_name()
                .map(|name| name.to_string())
                .unwrap_or_default(),
            path: file.path,
            worktree_id: worktree_id.context("project has no worktrees")?,
            is_deleted,
            is_binary: not_shown.is_some(),
        }) as Arc<dyn language::File>;

        let buffer = build_buffer(new_text, blob, &languages, cx).await?;
        let diff = build_buffer_diff(old_text, &buffer, &languages, cx).await?;
        this.update_in(cx, |this, window, cx| {
            let snapshot = buffer.read(cx).snapshot();
            let path = snapshot
                .file()
                .map(|file| PathKey::with_sort_prefix(1, file.path().clone()))
                .context("compared buffer has no file")?;
            let mut ranges: Vec<_> = diff
                .read(cx)
                .snapshot(cx)
                .hunks(&snapshot)
                .map(|hunk| hunk.buffer_range.to_point(&snapshot))
                .collect();
            if ranges.is_empty() {
                ranges.push(language::Point::zero()..snapshot.max_point());
            }
            this.editor.update(cx, |editor, cx| {
                editor.update_excerpts_for_path(
                    path,
                    buffer.clone(),
                    ranges,
                    multibuffer_context_lines(cx),
                    diff,
                    cx,
                );
                if editor.diff_view_style() == DiffViewStyle::Split && !editor.is_split() {
                    editor.split(window, cx);
                }
            });
            Ok(snapshot.remote_id())
        })?
    }

    fn is_same_comparison(&self, other: &Self) -> bool {
        self.old.label == other.old.label
            && self.new.revision == other.new.revision
            && self.repository_id == other.repository_id
    }

    fn title(&self) -> SharedString {
        format!("{} → {}", self.old.label, self.new.label).into()
    }

    /// "12 files · 3 commits only in dev · 1 commit only in main".
    fn summary(&self) -> String {
        let files = if self.shown_files < self.total_files {
            format!("first {} of {} files", self.shown_files, self.total_files)
        } else {
            plural(self.total_files, "file")
        };
        if self.new.is_working_tree() {
            return files;
        }
        format!(
            "{files} · {} only in {} · {} only in {}",
            plural(self.new_only_commits, "commit"),
            self.new.label,
            plural(self.old_only_commits, "commit"),
            self.old.label,
        )
    }
}

fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

impl EventEmitter<EditorEvent> for CompareView {}

impl Focusable for CompareView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Item for CompareView {
    type Event = EditorEvent;

    fn tab_icon(&self, _: &Window, _: &App) -> Option<Icon> {
        Some(Icon::new(IconName::Diff).color(Color::Muted))
    }

    fn tab_content_text(&self, _: usize, _: &App) -> SharedString {
        self.title()
    }

    fn tab_tooltip_text(&self, _: &App) -> Option<SharedString> {
        Some(self.summary().into())
    }

    fn to_item_events(event: &EditorEvent, f: &mut dyn FnMut(ItemEvent)) {
        Editor::to_item_events(event, f)
    }

    fn deactivated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.deactivated(window, cx));
    }

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        cx: &'a App,
    ) -> Option<gpui::AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else {
            self.editor.act_as_type(type_id, cx)
        }
    }

    fn as_searchable(&self, _: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(self.editor.clone()))
    }

    fn active_project_path(&self, cx: &App) -> Option<ProjectPath> {
        self.editor.read(cx).active_project_path(cx)
    }

    fn set_nav_history(
        &mut self,
        nav_history: ItemNavHistory,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |editor, cx| {
            editor.rhs_editor().update(cx, |editor, _| {
                editor.set_nav_history(Some(nav_history));
            });
        });
    }

    fn navigate(
        &mut self,
        data: Arc<dyn Any + Send>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.editor
            .update(cx, |editor, cx| editor.navigate(data, window, cx))
    }

    fn added_to_workspace(
        &mut self,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |editor, cx| {
            editor.added_to_workspace(workspace, window, cx)
        });
    }
}

impl Render for CompareView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.total_files == 0 {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(Label::new("The files are the same").color(Color::Muted))
                .into_any_element()
        } else {
            self.editor.clone().into_any_element()
        };
        v_flex()
            .size_full()
            .bg(cx.theme().colors().editor_background)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .px_3()
                    .py_1()
                    .gap_2()
                    .border_b_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(Label::new(self.title()).truncate())
                    .child(
                        Label::new(self.summary())
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate(),
                    ),
            )
            .child(div().flex_1().min_h_0().w_full().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::disallowed_methods)]
    fn run_git(dir: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    fn side(name: &str) -> Side {
        Side {
            revision: format!("refs/heads/{name}"),
            label: name.to_string().into(),
        }
    }

    fn text(text: &str) -> Content {
        Content::Text(text.to_string())
    }

    /// `main` with one commit that `feature` doesn't have, and two the other
    /// way round.
    fn diverged_repository() -> tempfile::TempDir {
        let temp = tempfile::tempdir().expect("temp dir");
        let dir = temp.path();
        let write = |name: &str, content: &[u8]| {
            std::fs::write(dir.join(name), content).expect("write file")
        };
        run_git(dir, &["init", "-q", "-b", "main"]);
        write("shared.txt", b"one\n");
        write("gone.txt", b"bye\n");
        write("same.txt", b"same\n");
        run_git(dir, &["add", "."]);
        run_git(dir, &["commit", "-qm", "base"]);
        run_git(dir, &["checkout", "-qb", "feature"]);
        write("shared.txt", b"two\n");
        run_git(dir, &["commit", "-qam", "change"]);
        std::fs::remove_file(dir.join("gone.txt")).expect("remove file");
        write("ünew file.txt", b"new\n");
        write("image.bin", b"\0\x01");
        run_git(dir, &["add", "-A"]);
        run_git(dir, &["commit", "-qm", "add and delete"]);
        run_git(dir, &["checkout", "-q", "main"]);
        write("main-only.txt", b"main\n");
        run_git(dir, &["add", "."]);
        run_git(dir, &["commit", "-qm", "main moves on"]);
        // A tag named like the branch must not be compared instead.
        run_git(dir, &["tag", "feature", "main"]);
        temp
    }

    #[test]
    fn loads_every_difference_between_two_branches() {
        let temp = diverged_repository();
        let comparison =
            futures::executor::block_on(load(temp.path(), &side("main"), &side("feature")))
                .expect("comparison loads");
        assert_eq!(
            (comparison.old_only_commits, comparison.new_only_commits),
            (1, 2)
        );
        let mut files: Vec<_> = comparison
            .files
            .iter()
            .map(|file| {
                (
                    file.path.as_unix_str().to_string(),
                    file.status,
                    file.old.clone(),
                    file.new.clone(),
                )
            })
            .collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            files,
            vec![
                (
                    "gone.txt".to_string(),
                    StatusCode::Deleted,
                    text("bye\n"),
                    Content::Missing
                ),
                (
                    "image.bin".to_string(),
                    StatusCode::Added,
                    Content::Missing,
                    Content::NotShown("(binary file not shown)")
                ),
                (
                    "main-only.txt".to_string(),
                    StatusCode::Deleted,
                    text("main\n"),
                    Content::Missing
                ),
                (
                    "shared.txt".to_string(),
                    StatusCode::Modified,
                    text("one\n"),
                    text("two\n")
                ),
                (
                    "ünew file.txt".to_string(),
                    StatusCode::Added,
                    Content::Missing,
                    text("new\n")
                ),
            ]
        );
    }

    #[test]
    fn compares_with_the_files_on_disk() {
        let dir = diverged_repository();
        let dir = dir.path();
        std::fs::write(dir.join("on-disk.txt"), "staged\n").expect("writes");
        run_git(dir, &["add", "on-disk.txt"]);
        std::fs::write(dir.join("on-disk.txt"), "disk\n").expect("writes");
        let comparison =
            futures::executor::block_on(load(dir, &side("main"), &Side::working_tree()))
                .expect("compares");
        let file = comparison
            .files
            .iter()
            .find(|file| file.path.as_unix_str() == "on-disk.txt")
            .expect("lists the file");
        assert_eq!(file.old, Content::Missing);
        assert_eq!(file.new, text("disk\n"));
    }

    #[test]
    fn a_missing_branch_is_an_error() {
        let temp = diverged_repository();
        let error = futures::executor::block_on(load(temp.path(), &side("main"), &side("nope")))
            .expect_err("no such branch");
        assert!(format!("{error:#}").contains("nope"), "{error:#}");
    }

    #[test]
    fn reads_submodules_and_rejects_garbage() {
        let zero = "0".repeat(40);
        let id = "a".repeat(40);
        let changes = parse_raw_diff(&format!(":000000 160000 {zero} {id} A\0lib\0"))
            .expect("valid raw diff");
        assert_eq!(
            changes,
            vec![RawChange {
                path: "lib".into(),
                status: StatusCode::Added,
                old: None,
                new: Some(RawObject {
                    id,
                    is_submodule: true
                }),
            }]
        );
        assert_eq!(parse_raw_diff("").expect("empty diff"), vec![]);
        assert!(parse_raw_diff(":oops\0path\0").is_err());
        assert_eq!(parse_counts("3\t5\n"), Some((3, 5)));
    }

    #[gpui::test]
    async fn opens_a_tab_in_both_diff_layouts(cx: &mut gpui::TestAppContext) {
        use gpui::UpdateGlobal as _;
        use util::path;

        cx.update(|cx| {
            let store = settings::SettingsStore::test(cx);
            cx.set_global(store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
        });
        let fs = project::FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/project"),
            serde_json::json!({ ".git": {}, "a.txt": "a\n" }),
        )
        .await;
        let project = Project::test(fs, [Path::new(path!("/project"))], cx).await;
        cx.run_until_parked();
        let repository = project.read_with(cx, |project, cx| {
            project.active_repository(cx).expect("has a repository")
        });
        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace = multi_workspace.read_with(&*cx, |multi, _| multi.workspace().clone());

        for style in [DiffViewStyle::Unified, DiffViewStyle::Split] {
            cx.update(|_, cx| {
                settings::SettingsStore::update_global(cx, |store, cx| {
                    store.update_user_settings(cx, |settings| {
                        settings.editor.diff_view_style = Some(style);
                    });
                });
            });
            let file = |path: &str, status, old, new| ComparedFile {
                path: RepoPath::new(path).expect("valid path"),
                status,
                old,
                new,
            };
            let comparison = Comparison {
                old_only_commits: 1,
                new_only_commits: 2,
                total_files: 4,
                files: vec![
                    file("a.txt", StatusCode::Modified, text("a\n"), text("b\n")),
                    file(
                        "gone.txt",
                        StatusCode::Deleted,
                        text("x\n"),
                        Content::Missing,
                    ),
                    file("new.txt", StatusCode::Added, Content::Missing, text("y\n")),
                    file(
                        "image.bin",
                        StatusCode::Added,
                        Content::Missing,
                        Content::NotShown("(binary file not shown)"),
                    ),
                ],
            };
            let view = workspace.update_in(cx, |workspace, window, cx| {
                let workspace_handle = cx.entity();
                let view = cx.new(|cx| {
                    CompareView::new(
                        side("main"),
                        side("feature"),
                        comparison,
                        repository.clone(),
                        project.clone(),
                        workspace_handle,
                        window,
                        cx,
                    )
                });
                workspace.add_item_to_active_pane(Box::new(view.clone()), None, true, window, cx);
                view
            });
            cx.run_until_parked();

            view.read_with(cx, |view, cx| {
                assert_eq!(view.title(), "main → feature");
                assert_eq!(
                    view.summary(),
                    "4 files · 2 commits only in feature · 1 commit only in main"
                );
                let editor = view.editor.read(cx);
                assert_eq!(editor.is_split(), style == DiffViewStyle::Split);
                let rhs = editor.rhs_editor().read(cx);
                let shown = rhs.buffer().read(cx).snapshot(cx).text();
                for expected in ["b", "y", "(binary file not shown)"] {
                    assert!(shown.contains(expected), "{expected:?} not in {shown:?}");
                }
                let addon = rhs.addon::<CompareAddon>().expect("has file statuses");
                assert_eq!(addon.file_statuses.len(), 4);
            });
        }
    }
}
