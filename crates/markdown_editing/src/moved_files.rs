//! Keeps Markdown links working when a file or folder of the project is
//! renamed or moved: the links to it, and the relative links inside it.

use std::{path::Path, sync::Arc};

use collections::HashSet;
use editor::Editor;
use gpui::{App, AppContext as _, AsyncApp, Entity};
use language::Buffer;
use project::{
    Project, ProjectPath, ProjectTransaction, WorktreeId,
    search::{SearchQuery, SearchResult},
};
use settings::Settings as _;
use util::{paths::PathMatcher, rel_path::RelPath};
use workspace::{Workspace, notifications::NotifyTaskExt as _};

use crate::{
    MarkdownEditingSettings,
    inspections::{is_local, is_markdown_path, outline},
    link_targets::{decode, encode, resolve},
    rename_header::{Edit, apply},
};

pub(crate) fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        let Some(window) = window else {
            return;
        };
        let project = workspace.project().clone();
        cx.subscribe_in(&project, window, |_, project, event, window, cx| {
            let project::Event::EntryRenamed {
                new_project_path,
                old_abs_path,
                ..
            } = event
            else {
                return;
            };
            if !MarkdownEditingSettings::get_global(cx).update_links {
                return;
            }
            let Some(moved) = Move::new(project, old_abs_path, new_project_path, cx) else {
                return;
            };
            let project = project.clone();
            let title = format!("Update links: {} → {}", moved.old, moved.new);
            let workspace = cx.weak_entity();
            cx.spawn_in(window, {
                let workspace = workspace.clone();
                async move |_, cx| {
                    let transaction = update_links(&project, &moved, cx).await?;
                    if transaction.0.is_empty() {
                        return Ok(());
                    }
                    // Only used to tell whether the edits are already in view.
                    let editor = workspace.update_in(cx, |workspace, window, cx| {
                        workspace
                            .active_item_as::<Editor>(cx)
                            .unwrap_or_else(|| cx.new(|cx| Editor::single_line(window, cx)))
                    })?;
                    Editor::open_project_transaction(
                        &editor.downgrade(),
                        workspace,
                        transaction,
                        title,
                        cx,
                    )
                    .await
                }
            })
            .detach_and_notify_err(workspace, window, cx);
        })
        .detach();
    })
    .detach();
}

/// A file or folder that went from `old` to `new`, both from the root of
/// the project folder.
struct Move {
    worktree_id: WorktreeId,
    old: String,
    new: String,
}

impl Move {
    /// `None` for a move between project folders, which links can't span,
    /// and for the project folder itself, which they don't mention.
    fn new(
        project: &Entity<Project>,
        old_abs_path: &Path,
        new_path: &ProjectPath,
        cx: &App,
    ) -> Option<Self> {
        let old_path = project
            .read(cx)
            .project_path_for_absolute_path(old_abs_path, cx)?;
        (old_path.worktree_id == new_path.worktree_id
            && !old_path.path.is_empty()
            && old_path.path != new_path.path)
            .then(|| Self {
                worktree_id: new_path.worktree_id,
                old: old_path.path.as_unix_str().to_string(),
                new: new_path.path.as_unix_str().to_string(),
            })
    }

    /// Where the file that was at `path` is now, if it moved.
    fn after(&self, path: &str) -> Option<String> {
        replace_start(path, &self.old, &self.new)
    }

    /// Where the file that is at `path` was before, if it moved.
    fn before(&self, path: &str) -> Option<String> {
        replace_start(path, &self.new, &self.old)
    }
}

fn replace_start(path: &str, from: &str, to: &str) -> Option<String> {
    let rest = path.strip_prefix(from)?;
    (rest.is_empty() || rest.starts_with('/')).then(|| format!("{to}{rest}"))
}

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(directory, _)| directory)
}

/// How `directory` refers to `path`, both from the project folder's root.
pub(crate) fn relative(directory: &str, path: &str) -> String {
    let from: Vec<&str> = directory
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let to: Vec<&str> = path.split('/').collect();
    let shared = from
        .iter()
        .zip(&to[..to.len() - 1])
        .take_while(|(from, to)| from == to)
        .count();
    let mut parts = vec![".."; from.len() - shared];
    parts.extend(&to[shared..]);
    parts.join("/")
}

struct LinkEdit {
    edit: Edit,
    /// What the link points to now. When there is nothing, it was broken
    /// before the move, or a language server has already updated it.
    target: String,
}

/// The edits for the file that is now at `path`.
fn link_edits(text: &str, path: &str, moved: &Move) -> Vec<LinkEdit> {
    let old_path = moved.before(path);
    let old_directory = directory(old_path.as_deref().unwrap_or(path));
    let mut edits = Vec::new();
    for link in outline(text).links {
        let address = link
            .address
            .split(['#', '?'])
            .next()
            .unwrap_or_default()
            .to_string();
        if address.is_empty() || !is_local(&link.address) {
            continue;
        }
        let address = decode(&address);
        let Some(old_target) = resolve(old_directory, &address) else {
            continue;
        };
        // `docs/guide` can stand for `docs/guide.md`.
        let (target, without_extension) = if let Some(target) = moved.after(&old_target) {
            (target, false)
        } else if let Some(target) = moved.after(&format!("{old_target}.md")) {
            (target, true)
        } else if old_path.is_some() && !address.starts_with('/') {
            (old_target, false)
        } else {
            continue;
        };
        if target.is_empty() {
            continue;
        }
        let shown = if without_extension {
            target.strip_suffix(".md").unwrap_or(&target)
        } else {
            &target
        };
        let mut new_address = if address.starts_with('/') {
            format!("/{shown}")
        } else {
            relative(directory(path), shown)
        };
        if address.starts_with("./") && !new_address.starts_with("../") {
            new_address.insert_str(0, "./");
        }
        if address.ends_with('/') {
            new_address.push('/');
        }
        if new_address == address {
            continue;
        }
        let mut new_address = encode(&new_address);
        if text[..link.range.start].ends_with('<') {
            new_address = new_address
                .replace("%20", " ")
                .replace("%28", "(")
                .replace("%29", ")");
        }
        let written = &text[link.range.clone()];
        let end = written.find(['#', '?']).unwrap_or(written.len());
        edits.push(LinkEdit {
            edit: (link.range.start..link.range.start + end, new_address),
            target,
        });
    }
    edits
}

/// The Markdown files with a link that mentions the old name.
async fn files_mentioning(
    project: &Entity<Project>,
    old: &str,
    cx: &mut AsyncApp,
) -> anyhow::Result<Vec<Entity<Buffer>>> {
    let name = old.rsplit('/').next().unwrap_or(old);
    let mut spellings = HashSet::default();
    for name in [name, name.strip_suffix(".md").unwrap_or(name)] {
        spellings.insert(regex::escape(name));
        spellings.insert(regex::escape(&encode(name)));
        spellings.insert(regex::escape(&urlencoding::encode(name)));
        // `my_file.md` can be written `my\_file.md`.
        spellings.insert(regex::escape(&name.replace('_', "\\_")));
    }
    let spellings = spellings.into_iter().collect::<Vec<_>>().join("|");
    let results = project.update(cx, |project, cx| {
        let query = SearchQuery::regex(
            format!(r"\](\(|:).*({spellings})"),
            false,
            true,
            false,
            true,
            PathMatcher::new(["**/*.md", "**/*.markdown"], project.path_style(cx))?,
            PathMatcher::default(),
            false,
            None,
        )?;
        anyhow::Ok(project.search(query, cx))
    })?;
    let mut buffers = Vec::new();
    while let Ok(result) = results.rx.recv().await {
        match result {
            SearchResult::Buffer { buffer, .. } => buffers.push(buffer),
            SearchResult::LimitReached => {
                anyhow::bail!("Too many links could point to '{old}', none were updated")
            }
            SearchResult::WaitingForScan | SearchResult::Searching => {}
        }
    }
    Ok(buffers)
}

/// The Markdown files that moved and have links to update.
async fn moved_files(
    project: &Entity<Project>,
    moved: &Move,
    cx: &mut AsyncApp,
) -> anyhow::Result<Vec<Entity<Buffer>>> {
    let Some(worktree) = project.read_with(cx, |project, cx| {
        project.worktree_for_id(moved.worktree_id, cx)
    }) else {
        return Ok(Vec::new());
    };
    let paths: Vec<Arc<RelPath>> = worktree.read_with(cx, |worktree, _| {
        worktree
            .files(false, 0)
            .map(|entry| entry.path.clone())
            .filter(|path| {
                is_markdown_path(path.as_unix_str()) && moved.before(path.as_unix_str()).is_some()
            })
            .collect()
    });
    let mut buffers = Vec::new();
    for path in paths {
        let project_path = ProjectPath {
            worktree_id: moved.worktree_id,
            path: path.clone(),
        };
        let is_open = project.read_with(cx, |project, cx| {
            project.get_open_buffer(&project_path, cx).is_some()
        });
        if !is_open {
            // Files on a remote machine can only be read by opening them.
            let loaded = worktree.update(cx, |worktree, cx| worktree.load_file(&path, cx));
            if let Ok(file) = loaded.await
                && link_edits(&file.text.to_string(), path.as_unix_str(), moved).is_empty()
            {
                continue;
            }
        }
        let opened = project.update(cx, |project, cx| project.open_buffer(project_path, cx));
        buffers.push(opened.await?);
    }
    Ok(buffers)
}

async fn exists(
    project: &Entity<Project>,
    worktree_id: WorktreeId,
    path: &str,
    cx: &mut AsyncApp,
) -> bool {
    let on_disk = project.read_with(cx, |project, cx| {
        let worktree = project.worktree_for_id(worktree_id, cx)?;
        let worktree = worktree.read(cx);
        let path = RelPath::from_unix_str(path).ok()?;
        if worktree.entry_for_path(path).is_some() {
            return None;
        }
        // Ignored folders, and folders that were moved just now, may not be
        // listed.
        Some(project.resolve_abs_path(worktree.absolutize(path).to_str()?, cx))
    });
    match on_disk {
        Some(on_disk) => on_disk.await.is_some(),
        None => true,
    }
}

async fn update_links(
    project: &Entity<Project>,
    moved: &Move,
    cx: &mut AsyncApp,
) -> anyhow::Result<ProjectTransaction> {
    let mut buffers = moved_files(project, moved, cx).await?;
    for buffer in files_mentioning(project, &moved.old, cx).await? {
        if !buffers.contains(&buffer) {
            buffers.push(buffer);
        }
    }
    let mut transaction = ProjectTransaction::default();
    for buffer in buffers {
        let Some((snapshot, path)) = buffer.read_with(cx, |buffer, cx| {
            let file = project::File::from_dyn(buffer.file())?;
            (file.worktree_id(cx) == moved.worktree_id)
                .then(|| (buffer.snapshot(), file.path.as_unix_str().to_string()))
        }) else {
            continue;
        };
        let mut edits = Vec::new();
        for LinkEdit { edit, target } in link_edits(&snapshot.text(), &path, moved) {
            if exists(project, moved.worktree_id, &target, cx).await {
                let (range, text) = edit;
                edits.push((
                    snapshot.anchor_before(range.start)..snapshot.anchor_after(range.end),
                    text,
                ));
            }
        }
        if !edits.is_empty()
            && let Some(edited) = apply(&buffer, edits, cx)
        {
            transaction.0.insert(buffer, edited);
        }
    }
    Ok(transaction)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use serde_json::json;
    use util::{path, rel_path::rel_path};

    fn updated(text: &str, path: &str, old: &str, new: &str) -> String {
        let moved = Move {
            worktree_id: WorktreeId::from_usize(0),
            old: old.into(),
            new: new.into(),
        };
        let mut result = text.to_string();
        for LinkEdit { edit, .. } in link_edits(text, path, &moved).into_iter().rev() {
            result.replace_range(edit.0, &edit.1);
        }
        result
    }

    #[test]
    fn links_to_a_renamed_file() {
        assert_eq!(
            updated(
                "[a](docs/a.md#x) [b](./docs/a.md) [c](/docs/a.md?q#x) [d](docs/a) \
                 [e](docs/ab.md) [f](https://x.y/docs/a.md) `[g](docs/a.md)`\n\n[h]: docs/a.md 't'\n",
                "readme.md",
                "docs/a.md",
                "docs/new (1).md"
            ),
            "[a](docs/new%20%281%29.md#x) [b](./docs/new%20%281%29.md) \
             [c](/docs/new%20%281%29.md?q#x) [d](docs/new%20%281%29) \
             [e](docs/ab.md) [f](https://x.y/docs/a.md) `[g](docs/a.md)`\n\n\
             [h]: docs/new%20%281%29.md 't'\n"
        );
        assert_eq!(
            updated("[a](<my a.md>)", "x.md", "my a.md", "in/my b.md"),
            "[a](<in/my b.md>)"
        );
    }

    #[test]
    fn links_inside_a_moved_file() {
        assert_eq!(
            updated(
                "[a](b.md) [b](../readme.md) [c](a.md#x) [d](#x) [e](/docs/b.md)",
                "guides/en/a.md",
                "docs/a.md",
                "guides/en/a.md"
            ),
            "[a](../../docs/b.md) [b](../../readme.md) [c](a.md#x) [d](#x) [e](/docs/b.md)"
        );
    }

    #[test]
    fn links_around_a_moved_folder() {
        let (old, new) = ("docs", "site/docs");
        assert_eq!(
            updated("[a](docs/a.md) [b](docs/)", "readme.md", old, new),
            "[a](site/docs/a.md) [b](site/docs/)"
        );
        assert_eq!(
            updated("[a](b.md) [b](../readme.md)", "site/docs/a.md", old, new),
            "[a](b.md) [b](../../readme.md)"
        );
    }

    async fn project(cx: &mut TestAppContext) -> Entity<Project> {
        cx.update(|cx| {
            let store = settings::SettingsStore::test(cx);
            cx.set_global(store);
        });
        let fs = fs::FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/project"),
            json!({
                "readme.md": "[a](docs/a.md) [pic](docs/img/p.png) [gone](docs/gone.md)",
                "docs": {
                    "a.md": "[up](../readme.md) [b](b.md) [gone](nope.md)",
                    "b.md": "[a](a.md)",
                    "img": { "p.png": "" }
                }
            }),
        )
        .await;
        Project::test(fs, [path!("/project").as_ref()], cx).await
    }

    /// Renames in the project and returns the text of every file edited. The
    /// edits are unsaved, so they last as long as the returned transaction.
    async fn rename(
        project: &Entity<Project>,
        old: &str,
        new: &str,
        cx: &mut TestAppContext,
    ) -> (ProjectTransaction, Vec<(String, String)>) {
        let (task, worktree_id) = project.update(cx, |project, cx| {
            let worktree = project.worktrees(cx).next().unwrap();
            let worktree_id = worktree.read(cx).id();
            let entry = worktree.read(cx).entry_for_path(rel_path(old)).unwrap().id;
            let new_path = (worktree_id, rel_path(new)).into();
            (project.rename_entry(entry, new_path, cx), worktree_id)
        });
        task.await.unwrap();
        let moved = Move {
            worktree_id,
            old: old.into(),
            new: new.into(),
        };
        let mut async_cx = cx.to_async();
        let transaction = update_links(project, &moved, &mut async_cx).await.unwrap();
        let mut edited: Vec<_> = transaction
            .0
            .keys()
            .map(|buffer| {
                buffer.read_with(cx, |buffer, _| {
                    (
                        buffer.file().unwrap().path().as_unix_str().to_string(),
                        buffer.text(),
                    )
                })
            })
            .collect();
        edited.sort();
        (transaction, edited)
    }

    fn files(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected
            .iter()
            .map(|(path, text)| (path.to_string(), text.to_string()))
            .collect()
    }

    #[gpui::test]
    async fn moves_a_file(cx: &mut TestAppContext) {
        let project = project(cx).await;
        // The file being open must not matter.
        let open = project
            .update(cx, |project, cx| {
                project.open_local_buffer(path!("/project/docs/a.md"), cx)
            })
            .await
            .unwrap();
        let (_unsaved, edited) = rename(&project, "docs/a.md", "start.md", cx).await;
        assert_eq!(
            edited,
            files(&[
                ("docs/b.md", "[a](../start.md)"),
                (
                    "readme.md",
                    "[a](start.md) [pic](docs/img/p.png) [gone](docs/gone.md)"
                ),
                ("start.md", "[up](readme.md) [b](docs/b.md) [gone](nope.md)"),
            ])
        );
        open.read_with(cx, |buffer, _| {
            assert!(buffer.text().starts_with("[up](readme.md)"))
        });
        // Undoing the move brings the links back.
        assert_eq!(
            rename(&project, "start.md", "docs/a.md", cx).await.1,
            files(&[
                ("docs/a.md", "[up](../readme.md) [b](b.md) [gone](nope.md)"),
                ("docs/b.md", "[a](a.md)"),
                (
                    "readme.md",
                    "[a](docs/a.md) [pic](docs/img/p.png) [gone](docs/gone.md)"
                ),
            ])
        );
    }

    #[gpui::test]
    async fn moves_a_folder(cx: &mut TestAppContext) {
        let project = project(cx).await;
        assert_eq!(
            rename(&project, "docs", "site", cx).await.1,
            files(&[(
                "readme.md",
                "[a](site/a.md) [pic](site/img/p.png) [gone](docs/gone.md)"
            )])
        );
    }
}
