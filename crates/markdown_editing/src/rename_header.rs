//! Renaming a header together with the links to it, in its own file and in
//! the other Markdown files of the project.

use std::ops::Range;

use anyhow::{Context as _, ensure};
use collections::HashMap;
use gpui::{App, AppContext as _, AsyncApp, Entity, Task};
use language::{Anchor, Buffer, ToOffset, Transaction};
use project::{
    Project, ProjectPath, ProjectTransaction,
    search::{SearchQuery, SearchResult},
};
use util::paths::PathMatcher;

use crate::{
    folding::is_toc_marker,
    inspections::{Outline, is_markdown_path, outline},
    link_targets::{decode, linked_path},
    structure_edits::headings,
};

pub(crate) type Edit = (Range<usize>, String);

/// The title at `offset`: what is written after the `#`s.
fn title_at(text: &str, offset: usize) -> Option<Range<usize>> {
    outline(text)
        .headings
        .into_iter()
        .map(|heading| heading.title)
        .find(|title| title.start <= offset && offset <= title.end)
        .filter(|title| !text[title.clone()].contains('\n'))
}

/// How the file's anchors change when `title` becomes `new_title`. That can
/// be more than one: headers with the same title are numbered.
fn anchor_changes(text: &str, title: Range<usize>, new_title: &str) -> HashMap<String, String> {
    let mut new_text = text.to_string();
    new_text.replace_range(title, new_title);
    let (old, new) = (outline(text), outline(&new_text));
    let rendered = |outline: &Outline| -> Vec<String> {
        outline
            .headings
            .iter()
            .map(|heading| heading.anchor.clone())
            .collect()
    };
    let as_written = |text: &str| -> Vec<String> {
        headings(text)
            .into_iter()
            .map(|heading| heading.anchor)
            .collect()
    };
    let mut changes = HashMap::default();
    for (before, after) in [
        (rendered(&old), rendered(&new)),
        (as_written(text), as_written(&new_text)),
    ] {
        if before.len() == after.len() {
            for (before, after) in before.into_iter().zip(after) {
                changes.entry(before).or_insert(after);
            }
        }
    }
    changes.retain(|before, after| {
        before != after && !after.is_empty() && !old.fixed_anchors.contains(before)
    });
    changes
}

/// The edits that make a file's links follow `changes`. `is_target` tells
/// whether the part of a link before `#` names the file with the header.
fn link_edits(
    text: &str,
    changes: &HashMap<String, String>,
    is_target: impl Fn(&str) -> bool,
) -> Vec<Edit> {
    outline(text)
        .links
        .into_iter()
        .filter_map(|link| {
            let (path, anchor) = link.address.split_once('#')?;
            let new_anchor = changes.get(&decode(anchor).to_lowercase())?;
            if !is_target(path) {
                return None;
            }
            let hash = text[link.range.clone()].find('#')?;
            Some((
                link.range.start + hash + 1..link.range.end,
                new_anchor.clone(),
            ))
        })
        .collect()
}

/// The entries of a generated table of contents repeat the title.
fn contents_edits(text: &str, anchor_edits: &[Edit], title: &str, new_title: &str) -> Vec<Edit> {
    let written = format!("[{title}](#");
    anchor_edits
        .iter()
        .filter(|(range, _)| {
            let before = &text[..range.start];
            before.ends_with(&written)
                && before.lines().filter(|line| is_toc_marker(line)).count() % 2 == 1
        })
        .map(|(range, _)| {
            let start = range.start - written.len() + 1;
            (start..start + title.len(), new_title.to_string())
        })
        .collect()
}

/// The edits in the header's own file.
fn own_edits(
    text: &str,
    title: Range<usize>,
    new_title: &str,
    changes: &HashMap<String, String>,
    is_target: impl Fn(&str) -> bool,
) -> Vec<Edit> {
    let mut edits = link_edits(text, changes, is_target);
    // The new title is taken as typed, with any link in it.
    edits.retain(|(range, _)| range.end <= title.start || range.start >= title.end);
    edits.extend(contents_edits(
        text,
        &edits,
        &text[title.clone()],
        new_title,
    ));
    edits.push((title, new_title.to_string()));
    edits.sort_by_key(|(range, _)| range.start);
    edits
}

/// Whether `path`, written in `buffer`, names the file at `target`.
fn names(buffer: &Entity<Buffer>, path: &str, target: &ProjectPath, cx: &App) -> bool {
    let path = path.split_once('?').map_or(path, |(path, _)| path);
    [path.to_string(), format!("{path}.md")]
        .iter()
        .any(|path| linked_path(buffer, path, cx).as_ref() == Some(target))
}

pub(crate) fn apply<S: ToOffset>(
    buffer: &Entity<Buffer>,
    edits: Vec<(Range<S>, String)>,
    cx: &mut AsyncApp,
) -> Option<Transaction> {
    buffer.update(cx, |buffer, cx| {
        buffer.finalize_last_transaction();
        buffer.start_transaction();
        buffer.edit(edits, None, cx);
        buffer.end_transaction(cx)?;
        buffer.finalize_last_transaction().cloned()
    })
}

/// The Markdown files that mention one of the anchors, open or not.
async fn files_mentioning(
    project: &Entity<Project>,
    changes: &HashMap<String, String>,
    cx: &mut AsyncApp,
) -> anyhow::Result<Vec<Entity<Buffer>>> {
    // Anchors have only letters, digits, `-` and `_`: nothing to escape.
    let anchors: Vec<String> = changes
        .keys()
        .flat_map(|anchor| [anchor.clone(), urlencoding::encode(anchor).into_owned()])
        .collect();
    let results = project.update(cx, |project, cx| {
        let query = SearchQuery::regex(
            format!("#({})", anchors.join("|")),
            false,
            false,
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
                anyhow::bail!("Too many links to this header, nothing was renamed")
            }
            SearchResult::WaitingForScan | SearchResult::Searching => {}
        }
    }
    Ok(buffers)
}

/// The title under the cursor, when it is in a header.
pub(crate) fn title_range(buffer: &Buffer, position: Anchor) -> Option<Range<Anchor>> {
    let title = title_at(&buffer.text(), position.to_offset(buffer))?;
    Some(buffer.anchor_before(title.start)..buffer.anchor_after(title.end))
}

/// `None` when `position` isn't in a header.
pub(crate) fn rename(
    project: &Entity<Project>,
    buffer: &Entity<Buffer>,
    position: Anchor,
    new_title: String,
    cx: &mut App,
) -> Option<Task<anyhow::Result<ProjectTransaction>>> {
    let snapshot = buffer.read(cx).snapshot();
    let text = snapshot.text();
    let title = title_at(&text, position.to_offset(&snapshot))?;
    let new_title = new_title.trim().to_string();
    let target = project::File::from_dyn(buffer.read(cx).file()).map(|file| ProjectPath {
        worktree_id: file.worktree_id(cx),
        path: file.path.clone(),
    });
    let (project, buffer) = (project.clone(), buffer.clone());
    Some(cx.spawn(async move |cx| {
        let (text, title, new_title, changes) = cx
            .background_spawn(async move {
                let changes = anchor_changes(&text, title.clone(), &new_title);
                (text, title, new_title, changes)
            })
            .await;
        let others = if target.is_some() && !changes.is_empty() {
            files_mentioning(&project, &changes, cx).await?
        } else {
            Vec::new()
        };
        ensure!(
            buffer.read_with(cx, |buffer, _| buffer.version() == *snapshot.version()),
            "The file changed while its header was being renamed"
        );

        let mut transaction = ProjectTransaction::default();
        let edits = cx.update(|cx| {
            own_edits(&text, title, &new_title, &changes, |path| {
                path.is_empty()
                    || target
                        .as_ref()
                        .is_some_and(|target| names(&buffer, path, target, cx))
            })
        });
        let own = apply(&buffer, edits, cx).context("the title is the same")?;
        transaction.0.insert(buffer.clone(), own);
        let Some(target) = target else {
            return Ok(transaction);
        };
        for other in others {
            if other == buffer {
                continue;
            }
            let edits = cx.update(|cx| {
                let is_markdown = other
                    .read(cx)
                    .file()
                    .is_some_and(|file| is_markdown_path(file.path().as_unix_str()));
                if !is_markdown {
                    return Vec::new();
                }
                link_edits(&other.read(cx).text(), &changes, |path| {
                    !path.is_empty() && names(&other, path, &target, cx)
                })
            });
            if !edits.is_empty()
                && let Some(edited) = apply(&other, edits, cx)
            {
                transaction.0.insert(other, edited);
            }
        }
        Ok(transaction)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use serde_json::json;
    use util::path;

    fn renamed(text: &str, title: &str, new_title: &str) -> String {
        let offset = text.find(title).unwrap();
        let title = title_at(text, offset).unwrap();
        let changes = anchor_changes(text, title.clone(), new_title);
        let mut result = text.to_string();
        for (range, new) in own_edits(text, title, new_title, &changes, str::is_empty)
            .into_iter()
            .rev()
        {
            result.replace_range(range, &new);
        }
        result
    }

    #[test]
    fn finds_the_title() {
        let title =
            |text: &str, offset| title_at(text, offset).map(|range| text[range].to_string());
        assert_eq!(title("## Set `up` ##\n", 5).as_deref(), Some("Set `up`"));
        assert_eq!(title("Under\n===\n", 0).as_deref(), Some("Under"));
        assert_eq!(title("# T {#own}\n", 2).as_deref(), Some("T"));
        assert_eq!(title("text\n", 1), None);
        assert_eq!(title("```\n# no\n```\n", 7), None);
    }

    #[test]
    fn links_follow_the_title() {
        assert_eq!(
            renamed(
                "# Old name\n\n[a](#old-name) [b](#other) `#old-name`\n\n[r]: #Old-Name\n",
                "Old",
                "New, one"
            ),
            "# New, one\n\n[a](#new-one) [b](#other) `#old-name`\n\n[r]: #new-one\n"
        );
    }

    #[test]
    fn repeated_titles_are_renumbered() {
        assert_eq!(
            renamed("# A\n\n# A\n\n[1](#a) [2](#a-1)\n", "A", "B"),
            "# B\n\n# A\n\n[1](#b) [2](#a)\n"
        );
    }

    #[test]
    fn contents_follow_and_own_anchors_stay() {
        assert_eq!(
            renamed(
                "<!-- TOC -->\n* [Up](#up)\n<!-- TOC -->\n\n## Up\n\n[Up](#up)\n",
                "Up\n\n[",
                "Down"
            ),
            "<!-- TOC -->\n* [Down](#down)\n<!-- TOC -->\n\n## Down\n\n[Up](#down)\n"
        );
        assert_eq!(
            renamed("# Up {#up}\n\n[a](#up)\n", "Up", "Down"),
            "# Down {#up}\n\n[a](#up)\n"
        );
    }

    #[gpui::test]
    async fn renames_across_files(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let store = settings::SettingsStore::test(cx);
            cx.set_global(store);
        });
        let fs = fs::FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/project"),
            json!({
                "readme.md": "[a](docs/guide.md#set-up) [b](docs/guide#Set-Up) [c](#set-up) [d](docs/other.md#set-up)",
                "note.txt": "[a](docs/guide.md#set-up)",
                "docs": {
                    "guide.md": "# Guide\n\n## Set up\n\n[own](guide.md#set-up)\n",
                    "other.md": "# Set up\n\n[a](./guide.md#set-up)\n"
                }
            }),
        )
        .await;
        let project = Project::test(fs, [path!("/project").as_ref()], cx).await;
        let guide = project
            .update(cx, |project, cx| {
                project.open_local_buffer(path!("/project/docs/guide.md"), cx)
            })
            .await
            .unwrap();
        let position = guide.read_with(cx, |buffer, _| {
            let position = buffer.anchor_before(buffer.text().find("Set up").unwrap());
            assert!(title_range(buffer, position).is_some());
            position
        });
        let transaction = cx
            .update(|cx| rename(&project, &guide, position, "ইনস্টল করা".into(), cx))
            .unwrap()
            .await
            .unwrap();
        let anchor = crate::structure_edits::heading_anchor("ইনস্টল করা");
        let mut texts: Vec<String> = transaction
            .0
            .keys()
            .map(|buffer| buffer.read_with(cx, |buffer, _| buffer.text()))
            .collect();
        texts.sort();
        assert_eq!(
            texts,
            [
                format!("# Guide\n\n## ইনস্টল করা\n\n[own](guide.md#{anchor})\n"),
                format!("# Set up\n\n[a](./guide.md#{anchor})\n"),
                format!(
                    "[a](docs/guide.md#{anchor}) [b](docs/guide#{anchor}) [c](#set-up) [d](docs/other.md#set-up)"
                ),
            ]
        );
    }
}
