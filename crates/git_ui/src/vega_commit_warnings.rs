//! VEGA: PhpStorm's warnings before a commit: Windows line endings, large
//! files, and committing in detached HEAD or during a rebase.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{App, AsyncWindowContext, PromptLevel, Task};
use settings::Settings as _;
use util::command::new_command;

use crate::git_panel_settings::GitPanelSettings;
use crate::vega_commit_check::{CommitCheckRequest, register_commit_check};

/// PhpStorm's default limit.
const LARGE_FILE_BYTES: u64 = 50 * 1024 * 1024;
/// Commits touching more files than this aren't checked file by file.
const MAX_FILES: usize = 300;
const LISTED_FILES: usize = 5;

pub(crate) fn init(cx: &mut App) {
    register_commit_check(
        Rc::new(|request: &CommitCheckRequest, window, cx| {
            let settings = GitPanelSettings::get_global(cx);
            let (detached, line_endings, large_files) = (
                settings.warn_detached_head,
                settings.warn_crlf,
                settings.warn_large_files,
            );
            let directory = request.work_directory.clone();
            let staged_only = request.staged_only;
            if !request.project.read(cx).is_local() || !directory.is_dir() {
                return Task::ready(true);
            }
            window.spawn(cx, async move |cx| {
                if detached
                    && let Some((message, detail)) = detached_warning(&directory).await
                    && !confirm(message, detail, cx).await
                {
                    return false;
                }
                if !line_endings && !large_files {
                    return true;
                }
                let files = committed_files(&directory, staged_only).await;
                if files.is_empty() || files.len() > MAX_FILES {
                    return true;
                }
                if large_files {
                    let large = large_files_in(&directory, &files).await;
                    if !large.is_empty()
                        && !confirm(
                            "Commit large files?",
                            &format!(
                                "{}\n\nThey stay in the repository's history, and some hosts refuse them. Git LFS is made for such files.",
                                list(&large)
                            ),
                            cx,
                        )
                        .await
                    {
                        return false;
                    }
                }
                if line_endings {
                    let crlf = new_crlf_files(&directory, &files, staged_only).await;
                    if !crlf.is_empty()
                        && !confirm(
                            "Commit Windows line endings (CRLF)?",
                            &format!(
                                "{}\n\nOn other systems these files can show up as changed on every line.",
                                list(&crlf)
                            ),
                            cx,
                        )
                        .await
                    {
                        return false;
                    }
                }
                true
            })
        }),
        cx,
    );
}

pub(crate) async fn confirm(message: &str, detail: &str, cx: &mut AsyncWindowContext) -> bool {
    let answer = cx.update(|window, cx| {
        window.prompt(
            PromptLevel::Warning,
            message,
            Some(detail),
            &["Commit Anyway", "Cancel"],
            cx,
        )
    });
    match answer {
        Ok(answer) => answer.await == Ok(0),
        Err(_) => false,
    }
}

pub(crate) fn list(files: &[String]) -> String {
    let mut lines: Vec<String> = files.iter().take(LISTED_FILES).cloned().collect();
    if files.len() > LISTED_FILES {
        lines.push(format!("…and {} more", files.len() - LISTED_FILES));
    }
    lines.join("\n")
}

/// The command's output, or `None` when it fails.
async fn git(directory: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = new_command("git")
        .current_dir(directory)
        .args(args)
        .output()
        .await
        .ok()?;
    output.status.success().then_some(output.stdout)
}

async fn detached_warning(directory: &Path) -> Option<(&'static str, &'static str)> {
    for state in ["rebase-merge", "rebase-apply"] {
        if let Some(path) = git(directory, &["rev-parse", "--git-path", state]).await
            && directory
                .join(String::from_utf8_lossy(&path).trim())
                .is_dir()
        {
            return Some((
                "Commit during a rebase?",
                "A rebase is in progress. A commit made now can get lost; usually you continue the rebase instead.",
            ));
        }
    }
    // Both fail outside a repository; only the first does in detached HEAD.
    if git(directory, &["symbolic-ref", "--quiet", "HEAD"])
        .await
        .is_none()
        && git(directory, &["rev-parse", "--verify", "--quiet", "HEAD"])
            .await
            .is_some()
    {
        return Some((
            "Commit in detached HEAD?",
            "No branch is checked out, so the commit can get lost when you switch to one. Create a branch first to keep it.",
        ));
    }
    None
}

/// The files the commit adds or changes, relative to the repository.
pub(crate) async fn committed_files(directory: &Path, staged_only: bool) -> Vec<String> {
    let source = if staged_only { "--cached" } else { "HEAD" };
    let args = ["diff", "--name-only", "-z", "--diff-filter=d", source];
    git(directory, &args)
        .await
        .map(|output| {
            String::from_utf8_lossy(&output)
                .split('\0')
                .filter(|path| !path.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

async fn large_files_in(directory: &Path, files: &[String]) -> Vec<String> {
    let mut large = Vec::new();
    for file in files {
        let path: PathBuf = directory.join(file);
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_file() || metadata.len() <= LARGE_FILE_BYTES {
            continue;
        }
        let filter = git(directory, &["check-attr", "-z", "filter", "--", file]).await;
        if filter.is_some_and(|output| output.split(|byte| *byte == 0).nth(2) == Some(b"lfs")) {
            continue;
        }
        large.push(format!("{file} ({} MB)", metadata.len() / (1024 * 1024)));
    }
    large
}

/// Files that get CRLF line endings in the repository with this commit. Files
/// that already have them there are left out.
async fn new_crlf_files(directory: &Path, files: &[String], staged_only: bool) -> Vec<String> {
    if let Some(value) = git(directory, &["config", "core.autocrlf"]).await
        && matches!(
            String::from_utf8_lossy(&value).trim(),
            "true" | "input" | "yes" | "on" | "1"
        )
    {
        return Vec::new();
    }
    let mut args = vec!["ls-files", "--eol", "-z", "--"];
    args.extend(files.iter().map(String::as_str));
    // The paths are names, not patterns.
    args.insert(0, "--literal-pathspecs");
    let Some(output) = git(directory, &args).await else {
        return Vec::new();
    };
    let mut crlf = Vec::new();
    for file in parse_eol(&String::from_utf8_lossy(&output), staged_only) {
        let committed = git(directory, &["show", &format!("HEAD:{file}")]).await;
        let already = committed.is_some_and(|text| text.windows(2).any(|pair| pair == b"\r\n"));
        if !already {
            crlf.push(file);
        }
    }
    crlf
}

/// Reads `git ls-files --eol -z`: `i/lf    w/crlf  attr/text=auto \tpath`.
/// The index counts for staged changes, otherwise the file on disk, unless
/// its attributes make Git convert it.
fn parse_eol(output: &str, staged_only: bool) -> Vec<String> {
    output
        .split('\0')
        .filter_map(|entry| {
            let (info, path) = entry.split_once('\t')?;
            let has_crlf = |kind: &str| {
                info.split_whitespace()
                    .filter_map(|part| part.strip_prefix(kind))
                    .any(|ending| ending == "crlf" || ending == "mixed")
            };
            let attributes = info
                .split_once("attr/")
                .map(|(_, attributes)| attributes.trim())
                .unwrap_or_default();
            let converted = !attributes.is_empty() && !attributes.starts_with("-text");
            let flagged = if staged_only {
                has_crlf("i/")
            } else {
                has_crlf("w/") && !converted
            };
            flagged.then(|| path.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn run(directory: &Path, args: &[&str]) {
        let setup = [
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ];
        assert!(
            git(directory, &[&setup, args].concat()).await.is_some(),
            "git {args:?} failed"
        );
    }

    #[gpui::test]
    async fn finds_what_to_warn_about(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().unwrap();
        let directory = folder.path();
        run(directory, &["init", "--quiet"]).await;
        run(directory, &["config", "core.autocrlf", "false"]).await;
        std::fs::write(directory.join("old.txt"), "a\r\n").unwrap();
        std::fs::write(directory.join("unix [1].txt"), "a\n").unwrap();
        run(directory, &["add", "."]).await;
        run(directory, &["commit", "--quiet", "-m", "one"]).await;
        assert_eq!(detached_warning(directory).await, None);

        std::fs::write(directory.join("old.txt"), "a\r\nb\r\n").unwrap();
        std::fs::write(directory.join("unix [1].txt"), "a\r\nb\r\n").unwrap();
        for staged_only in [false, true] {
            let files = committed_files(directory, staged_only).await;
            assert_eq!(files, ["old.txt", "unix [1].txt"]);
            assert_eq!(
                new_crlf_files(directory, &files, staged_only).await,
                ["unix [1].txt"]
            );
            run(directory, &["add", "."]).await;
        }
        run(directory, &["config", "core.autocrlf", "input"]).await;
        let files = committed_files(directory, true).await;
        assert!(new_crlf_files(directory, &files, true).await.is_empty());

        let large = std::fs::File::create(directory.join("big.bin")).unwrap();
        large.set_len(LARGE_FILE_BYTES + 1).unwrap();
        let files = ["big.bin".to_string(), "old.txt".to_string()];
        assert_eq!(large_files_in(directory, &files).await, ["big.bin (50 MB)"]);
        std::fs::write(directory.join(".gitattributes"), "*.bin filter=lfs\n").unwrap();
        assert!(large_files_in(directory, &files).await.is_empty());

        run(directory, &["checkout", "--quiet", "--detach"]).await;
        let (message, _) = detached_warning(directory).await.unwrap();
        assert_eq!(message, "Commit in detached HEAD?");
        std::fs::create_dir(directory.join(".git/rebase-merge")).unwrap();
        let (message, _) = detached_warning(directory).await.unwrap();
        assert_eq!(message, "Commit during a rebase?");
    }

    #[test]
    fn attributes_that_convert_line_endings_need_no_warning() {
        let output = "i/lf    w/crlf  attr/                 \ta.txt\0i/lf    w/crlf  attr/text=auto        \tb.txt\0i/crlf  w/crlf  attr/-text            \tc.txt\0";
        assert_eq!(parse_eol(output, false), ["a.txt", "c.txt"]);
        assert_eq!(parse_eol(output, true), ["c.txt"]);
    }
}
