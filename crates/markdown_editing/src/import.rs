//! PhpStorm's Import Word Document: Pandoc writes a new Markdown file, with the
//! document's images in a folder next to it.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use gpui::{AppContext as _, Context, PathPromptOptions, Window};
use util::command::new_command;
use workspace::{OpenOptions, Workspace, notifications::NotifyTaskExt as _};

use crate::export::pandoc_output;

/// The first name of `stem`, `stem-2`, … that neither the file nor its folder
/// of images has yet.
fn free_name(folder: &Path, stem: &str) -> Option<String> {
    std::iter::once(stem.to_string())
        .chain((2..1000).map(|number| format!("{stem}-{number}")))
        .find(|name| {
            !folder.join(format!("{name}.md")).exists()
                && !folder.join(images_folder(name)).exists()
        })
}

fn images_folder(name: &str) -> String {
    format!("{}-images", name.replace(char::is_whitespace, "-"))
}

async fn import(document: PathBuf, folder: PathBuf) -> Result<PathBuf> {
    let stem = document
        .file_stem()
        .context("the document has no name")?
        .to_string_lossy()
        .into_owned();
    let name = free_name(&folder, &stem).context("every name for the file is taken")?;
    let target = folder.join(format!("{name}.md"));
    let mut command = new_command("pandoc");
    command
        // The links to the images are written as the folder is given here.
        .current_dir(&folder)
        .args(["--from", "docx", "--to", "gfm", "--wrap", "none"])
        .arg("--extract-media")
        .arg(images_folder(&name))
        .arg("--output")
        .arg(&target)
        .arg(&document);
    pandoc_output(command, "Importing from Word").await?;
    ensure!(target.is_file(), "Pandoc wrote no file");
    Ok(target)
}

pub(crate) fn import_word(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let project = workspace.project().read(cx);
    if !project.is_local() {
        return;
    }
    // Next to the file that is open, else in the project folder.
    let open_file = workspace
        .active_item(cx)
        .and_then(|item| item.project_path(cx))
        .and_then(|path| project.absolute_path(&path, cx))
        .and_then(|path| Some(path.parent()?.to_path_buf()));
    let folder = open_file.or_else(|| {
        let worktree = project.visible_worktrees(cx).next()?;
        let worktree = worktree.read(cx);
        worktree.root_dir().map(|folder| folder.to_path_buf())
    });
    let Some(folder) = folder else {
        return;
    };
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Import".into()),
    });
    let weak_workspace = cx.weak_entity();
    cx.spawn_in(window, async move |workspace, cx| {
        let Some(document) = chosen.await??.and_then(|paths| paths.into_iter().next()) else {
            return Ok(());
        };
        let is_word = document
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("docx"));
        ensure!(is_word, "Only .docx documents can be imported");
        let target = cx.background_spawn(import(document, folder)).await?;
        workspace
            .update_in(cx, |workspace, window, cx| {
                workspace.open_abs_path(target, OpenOptions::default(), window, cx)
            })?
            .await?;
        Ok(())
    })
    .detach_and_notify_err(weak_workspace, window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_takes_a_used_name() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(free_name(folder.path(), "a b").as_deref(), Some("a b"));
        std::fs::write(folder.path().join("a b.md"), "").unwrap();
        std::fs::create_dir(folder.path().join("a-b-2-images")).unwrap();
        assert_eq!(free_name(folder.path(), "a b").as_deref(), Some("a b-3"));
    }

    /// Needs Pandoc: `cargo test -p markdown_editing -- --ignored`.
    #[test]
    #[ignore]
    fn imports_with_pandoc() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source.md");
        let document = folder.path().join("My doc.docx");
        std::fs::write(&source, "# Title\n\nSome **bold** text.\n").unwrap();
        let mut command = new_command("pandoc");
        command.arg(&source).arg("--output").arg(&document);
        futures::executor::block_on(async {
            pandoc_output(command, "Test").await.unwrap();
            let target = import(document, folder.path().to_path_buf()).await.unwrap();
            assert_eq!(target, folder.path().join("My doc.md"));
            assert_eq!(
                std::fs::read_to_string(&target).unwrap().trim(),
                "# Title\n\nSome **bold** text."
            );
        });
    }
}
