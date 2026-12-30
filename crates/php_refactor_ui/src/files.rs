//! Reading all PHP files of a project, and writing the changes back.

use anyhow::{Context as _, Result, bail};
use collections::HashMap;
use fs::Fs;
use futures::{StreamExt as _, stream};
use gpui::{App, AsyncApp, Entity};
use language::Buffer;
use php_refactor::{Plan, SourceFile};
use project::{Project, ProjectPath, WorktreeId};
use std::sync::{Arc, OnceLock};
use util::{ResultExt as _, rel_path::RelPath};

use crate::kinds::ProjectFiles;

const MAX_FILE_LEN: u64 = 4 * 1024 * 1024;

/// The project folder of a file, and its path in there. Not for libraries.
pub fn project_path(
    buffer: &Entity<Buffer>,
    project: &Entity<Project>,
    cx: &App,
) -> Option<(WorktreeId, String)> {
    let file = buffer.read(cx).file()?;
    let id = file.worktree_id(cx);
    let worktree = project.read(cx).worktree_for_id(id, cx)?;
    (worktree.read(cx).is_visible() && !is_library(file.path()))
        .then(|| (id, file.path().as_unix_str().to_string()))
}

fn is_library(path: &RelPath) -> bool {
    path.components()
        .any(|folder| matches!(folder, "vendor" | "node_modules"))
}

/// Every PHP file, as it is in the editor or else on the disk.
pub async fn read_files(
    project: &Entity<Project>,
    worktree_id: WorktreeId,
    cx: &mut AsyncApp,
) -> Result<ProjectFiles> {
    let (fs, mut files, on_disk, composer) = project.read_with(cx, |project, cx| {
        let worktree = project
            .worktree_for_id(worktree_id, cx)
            .context("The project folder was closed")?
            .read(cx);
        let mut open = Vec::new();
        let mut on_disk = Vec::new();
        for entry in worktree.files(false, 0) {
            let is_php = entry.path.extension() == Some("php");
            if !is_php || is_library(&entry.path) || entry.size > MAX_FILE_LEN {
                continue;
            }
            let path = entry.path.as_unix_str().to_string();
            let buffer = project.get_open_buffer(
                &ProjectPath {
                    worktree_id,
                    path: entry.path.clone(),
                },
                cx,
            );
            match buffer {
                Some(buffer) => open.push(SourceFile {
                    path,
                    text: buffer.read(cx).text(),
                }),
                None => on_disk.push((path, worktree.absolutize(&entry.path))),
            }
        }
        let composer = worktree.abs_path().join("composer.json");
        anyhow::Ok((project.fs().clone(), open, on_disk, composer))
    })?;
    let load = |fs: Arc<dyn Fs>, path: String, place: std::path::PathBuf| async move {
        // One that isn't UTF-8 can't be changed here either.
        let mut text = fs.load(&place).await.log_err()?;
        text::LineEnding::normalize(&mut text);
        Some(SourceFile { path, text })
    };
    let mut loading = stream::iter(
        on_disk
            .into_iter()
            .map(|(path, place)| load(fs.clone(), path, place)),
    )
    .buffer_unordered(32);
    while let Some(file) = loading.next().await {
        files.extend(file);
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let composer_json = if fs.is_file(&composer).await {
        fs.load(&composer).await.log_err()
    } else {
        None
    };
    Ok(ProjectFiles {
        files,
        composer_json,
        index: OnceLock::new(),
    })
}

/// Makes the changes and saves the files. Nothing changes when a file isn't
/// as it was when the plan was made.
pub async fn make_changes(
    project: &Entity<Project>,
    worktree_id: WorktreeId,
    before: &ProjectFiles,
    plan: &Plan,
    cx: &mut AsyncApp,
) -> Result<()> {
    let old: HashMap<&str, &str> = before
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.text.as_str()))
        .collect();
    let project_path = |path: &str| {
        anyhow::Ok(ProjectPath {
            worktree_id,
            path: RelPath::from_unix_str(path)?.into(),
        })
    };
    let mut buffers = Vec::new();
    for change in &plan.changes {
        let path = project_path(&change.path)?;
        let buffer = project
            .update(cx, |project, cx| project.open_buffer(path, cx))
            .await?;
        let is_same = buffer.read_with(cx, |buffer, _| {
            old.get(change.path.as_str())
                .is_some_and(|old| buffer.text() == **old)
        });
        if !is_same {
            bail!("{} has changed. Nothing was done: try again", change.path);
        }
        buffers.push(buffer);
    }
    let from_to = match &plan.moved_file {
        Some((from, to)) => {
            let entry = project.read_with(cx, |project, cx| {
                let path = project_path(from).ok()?;
                project.entry_for_path(&path, cx).map(|entry| entry.id)
            });
            Some((
                entry.with_context(|| format!("{from} is gone"))?,
                project_path(to)?,
            ))
        }
        None => None,
    };
    for (buffer, change) in buffers.iter().zip(&plan.changes) {
        buffer.update(cx, |buffer, cx| {
            buffer.finalize_last_transaction();
            buffer.start_transaction();
            buffer.edit(
                change
                    .edits
                    .iter()
                    .map(|edit| (edit.range.clone(), edit.new.clone())),
                None,
                cx,
            );
            buffer.end_transaction(cx);
            buffer.finalize_last_transaction();
        });
    }
    project
        .update(cx, |project, cx| {
            project.save_buffers(buffers.iter().cloned().collect(), cx)
        })
        .await
        .context("Not all files could be saved")?;
    if let Some((entry, path)) = from_to {
        project
            .update(cx, |project, cx| project.rename_entry(entry, path, cx))
            .await
            .context("The code has changed, but the file could not be moved")?;
    }
    if let Some(path) = &plan.deleted_file {
        let path = project_path(path)?;
        project
            .update(cx, |project, cx| project.trash_file(path, cx))
            .context("The file is gone already")?
            .await?;
    }
    Ok(())
}
