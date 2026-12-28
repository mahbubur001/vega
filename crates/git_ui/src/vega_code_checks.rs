//! VEGA: PhpStorm's "Reformat code", "Analyze code" and "Run Configuration"
//! before a commit. The first two are settings of the git panel; the command
//! belongs to the repository, in its own Git configuration.

use std::path::Path;
use std::rc::Rc;

use anyhow::Result;
use collections::HashSet;
use gpui::{App, AsyncWindowContext, Entity, PromptLevel, Task};
use project::Project;
use project::lsp_store::{FormatTrigger, LspFormatTarget};
use settings::Settings as _;
use util::ResultExt as _;
use util::command::new_command;

use crate::git_panel_settings::GitPanelSettings;
use crate::vega_commit_check::{CommitCheckRequest, register_commit_check};
use crate::vega_commit_warnings::{committed_files, confirm, list};
use crate::vega_git_commands as git;

/// Commits touching more files than this aren't reformatted or analyzed.
const MAX_FILES: usize = 100;
/// The end of a failed command's output that is shown.
const SHOWN_OUTPUT_LINES: usize = 12;

pub(crate) fn init(cx: &mut App) {
    register_commit_check(
        Rc::new(|request: &CommitCheckRequest, window, cx| {
            let settings = GitPanelSettings::get_global(cx);
            let reformat = settings.reformat_before_commit;
            let analyze = settings.analyze_before_commit;
            let directory = request.work_directory.clone();
            let project = request.project.clone();
            let staged_only = request.staged_only;
            if !project.read(cx).is_local() || !directory.is_dir() {
                return Task::ready(true);
            }
            window.spawn(cx, async move |cx| {
                let command = git::before_commit_command(&directory).await;
                let files = if reformat || analyze {
                    committed_files(&directory, staged_only).await
                } else {
                    Vec::new()
                };
                if reformat
                    && files.len() <= MAX_FILES
                    && let Err(error) =
                        reformat_files(&project, &directory, &files, staged_only, cx).await
                    && !confirm("Couldn't reformat the code", &format!("{error:#}"), cx).await
                {
                    return false;
                }
                if let Some(command) = command
                    && let Err(output) = run_command(&directory, &command).await
                    && !confirm(&format!("“{command}” failed"), &output, cx).await
                {
                    return false;
                }
                if analyze && files.len() <= MAX_FILES {
                    return no_errors(&project, &directory, &files, cx).await;
                }
                true
            })
        }),
        cx,
    );
}

/// Reformats the files as "Format Buffer" does, and stages the result. Left
/// alone are files with unsaved edits, and files of which only a part is
/// staged: formatting would add the rest to the commit.
async fn reformat_files(
    project: &Entity<Project>,
    directory: &Path,
    files: &[String],
    staged_only: bool,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let partly_staged = if staged_only {
        git::unstaged_files(directory).await?
    } else {
        Vec::new()
    };
    let mut buffers = Vec::new();
    let mut language_servers = Vec::new();
    for file in files.iter().filter(|file| !partly_staged.contains(file)) {
        let path = directory.join(file);
        let Some(path) = project.read_with(cx, |project, cx| project.find_project_path(&path, cx))
        else {
            continue;
        };
        let open = project.update(cx, |project, cx| project.open_buffer(path, cx));
        // Images and other files that aren't text.
        let Ok(buffer) = open.await else {
            continue;
        };
        if buffer.read_with(cx, |buffer, _| buffer.is_dirty()) {
            continue;
        }
        language_servers.push(project.update(cx, |project, cx| {
            project.register_buffer_with_language_servers(&buffer, cx)
        }));
        buffers.push((file.clone(), buffer));
    }
    if buffers.is_empty() {
        return Ok(());
    }
    let to_format: HashSet<_> = buffers.iter().map(|(_, buffer)| buffer.clone()).collect();
    project
        .update(cx, |project, cx| {
            project.format(
                to_format,
                LspFormatTarget::Buffers,
                true,
                FormatTrigger::Manual,
                cx,
            )
        })
        .await?;
    let mut changed = Vec::new();
    for (file, buffer) in buffers {
        if buffer.read_with(cx, |buffer, _| buffer.is_dirty()) {
            project
                .update(cx, |project, cx| project.save_buffer(buffer, cx))
                .await?;
            changed.push(file);
        }
    }
    if staged_only && !changed.is_empty() {
        let args: Vec<&str> = ["--literal-pathspecs", "add", "--"]
            .into_iter()
            .chain(changed.iter().map(String::as_str))
            .collect();
        git::run(directory, &args).await?;
    }
    Ok(())
}

/// Runs the user's command in the repository; the error is the end of what it
/// printed.
async fn run_command(directory: &Path, command: &str) -> Result<(), String> {
    let mut process = if cfg!(windows) {
        let mut process = new_command("cmd");
        process.args(["/C", command]);
        process
    } else {
        let mut process = new_command("sh");
        process.args(["-c", command]);
        process
    };
    let output = process
        .current_dir(directory)
        .output()
        .await
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    let lines: Vec<&str> = text.trim().lines().collect();
    let shown = lines
        .get(lines.len().saturating_sub(SHOWN_OUTPUT_LINES)..)
        .unwrap_or_default()
        .join("\n");
    Err(if shown.is_empty() {
        output.status.to_string()
    } else {
        shown
    })
}

/// Asks when the language servers know errors in the files.
async fn no_errors(
    project: &Entity<Project>,
    directory: &Path,
    files: &[String],
    cx: &mut AsyncWindowContext,
) -> bool {
    let with_errors: Vec<(String, usize)> = project.read_with(cx, |project, cx| {
        files
            .iter()
            .filter_map(|file| {
                let path = project.find_project_path(directory.join(file), cx)?;
                let errors = project.diagnostic_summary_for_path(&path, cx).error_count;
                (errors > 0).then(|| (file.clone(), errors))
            })
            .collect()
    });
    if with_errors.is_empty() {
        return true;
    }
    let total: usize = with_errors.iter().map(|(_, errors)| errors).sum();
    let message = if total == 1 {
        "1 error in the files to commit".to_string()
    } else {
        format!("{total} errors in the files to commit")
    };
    let lines: Vec<String> = with_errors
        .iter()
        .map(|(file, errors)| format!("{file} ({errors})"))
        .collect();
    let answer = cx.update(|window, cx| {
        window.prompt(
            PromptLevel::Warning,
            &message,
            Some(&list(&lines)),
            &["Commit Anyway", "Review", "Cancel"],
            cx,
        )
    });
    let Ok(answer) = answer else {
        return false;
    };
    match answer.await {
        Ok(0) => true,
        Ok(1) => {
            cx.update(|window, cx| {
                if let Some(action) = cx.build_action("diagnostics::Deploy", None).log_err() {
                    window.dispatch_action(action, cx);
                }
            })
            .ok();
            false
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[gpui::test]
    async fn a_failed_command_shows_the_end_of_its_output(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(run_command(folder.path(), "true").await, Ok(()));
        let output = run_command(folder.path(), "seq 1 20; echo oops >&2; exit 3")
            .await
            .unwrap_err();
        assert!(
            output.starts_with("10\n") && output.ends_with("20\noops"),
            "{output}"
        );
        assert!(
            run_command(folder.path(), "exit 3")
                .await
                .unwrap_err()
                .contains('3')
        );
    }
}
