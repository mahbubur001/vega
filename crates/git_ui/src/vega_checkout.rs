//! VEGA: checking out a branch, tag or commit, and PhpStorm's Smart Checkout
//! for when local changes are in the way: stash them, check out, put them
//! back.

use std::path::Path;

use anyhow::{Context as _, Result, bail};
use util::command::new_command;

use crate::vega_git_commands::{run, run_text};
use crate::vega_rewrite::ensure_idle;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CheckoutOutcome {
    Done,
    /// Local changes to these files stopped it. Nothing has changed.
    InTheWay(Vec<String>),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SmartCheckoutOutcome {
    Done,
    /// Checked out, but the local changes don't fit in these files. They have
    /// conflict markers now, and the changes are still in the stash.
    Conflicts(Vec<String>),
}

/// Runs `git checkout args…`.
pub(crate) async fn checkout(directory: &Path, args: &[String]) -> Result<CheckoutOutcome> {
    let output = new_command("git")
        // The answer is read below, so it has to be in English.
        .env("LC_ALL", "C")
        .current_dir(directory)
        .arg("checkout")
        .args(args)
        .output()
        .await?;
    if output.status.success() {
        return Ok(CheckoutOutcome::Done);
    }
    let problem = String::from_utf8_lossy(&output.stderr);
    let new_files = blocking_files(&problem, "untracked working tree files would be");
    if !new_files.is_empty() {
        // Stashing doesn't help: they couldn't be put back.
        bail!(
            "New files are in the way; move or delete them first: {}",
            new_files.join(", ")
        );
    }
    let changed = blocking_files(&problem, "Your local changes to the following files");
    if changed.is_empty() {
        bail!("git checkout failed: {}", problem.trim());
    }
    Ok(CheckoutOutcome::InTheWay(changed))
}

/// The files Git lists, indented with a tab, below the line with `heading`.
fn blocking_files(problem: &str, heading: &str) -> Vec<String> {
    problem
        .lines()
        .skip_while(|line| !line.contains(heading))
        .skip(1)
        .map_while(|line| line.strip_prefix('\t'))
        .map(str::to_string)
        .collect()
}

pub(crate) async fn smart_checkout(
    directory: &Path,
    args: &[String],
) -> Result<SmartCheckoutOutcome> {
    // Stashing would end a merge that is going on.
    ensure_idle(directory).await?;
    let before = last_stash(directory).await;
    run(
        directory,
        &["stash", "push", "--quiet", "--message", "Smart Checkout"],
    )
    .await
    .context("Your local changes couldn't be stashed")?;
    // Without changes there is no new stash, and an older one stays where it is.
    let has_stashed = last_stash(directory).await != before;

    let problem = match checkout(directory, args).await {
        Ok(CheckoutOutcome::Done) => None,
        Ok(CheckoutOutcome::InTheWay(files)) => Some(anyhow::anyhow!(
            "Local changes are in the way: {}",
            files.join(", ")
        )),
        Err(error) => Some(error),
    };
    let conflicts = if has_stashed {
        restore(directory).await?
    } else {
        Vec::new()
    };
    if let Some(problem) = problem {
        return Err(problem);
    }
    Ok(if conflicts.is_empty() {
        SmartCheckoutOutcome::Done
    } else {
        SmartCheckoutOutcome::Conflicts(conflicts)
    })
}

/// Puts the last stash back, staged changes staged if possible. Returns the
/// files with conflicts; Git keeps the stash then.
async fn restore(directory: &Path) -> Result<Vec<String>> {
    let mut problem = None;
    for args in [
        &["stash", "pop", "--quiet", "--index"][..],
        &["stash", "pop", "--quiet"],
    ] {
        let Err(error) = run(directory, args).await else {
            return Ok(Vec::new());
        };
        let conflicts: Vec<String> =
            run_text(directory, &["diff", "--name-only", "--diff-filter=U", "-z"])
                .await?
                .split('\0')
                .filter(|path| !path.is_empty())
                .map(str::to_string)
                .collect();
        if !conflicts.is_empty() {
            return Ok(conflicts);
        }
        problem = Some(error);
    }
    match problem {
        Some(error) => Err(error.context(
            "Your local changes couldn't be put back. They are safe in the stash “Smart Checkout”",
        )),
        None => Ok(Vec::new()),
    }
}

async fn last_stash(directory: &Path) -> Option<String> {
    run_text(
        directory,
        &["rev-parse", "--verify", "--quiet", "refs/stash"],
    )
    .await
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vega_git_commands::tests::{commit, read, repository};
    use gpui::TestAppContext;

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    async fn status(directory: &Path) -> String {
        run_text(directory, &["status", "--porcelain"])
            .await
            .unwrap()
    }

    async fn branch(directory: &Path) -> String {
        run_text(directory, &["branch", "--show-current"])
            .await
            .unwrap()
            .trim()
            .to_string()
    }

    const LINES: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";

    /// `fix` changes the first line of `a.txt` and adds `new.txt`.
    async fn two_branches() -> tempfile::TempDir {
        let folder = repository().await;
        let directory = folder.path();
        commit(directory, "a.txt", LINES, "first").await;
        commit(directory, "b.txt", "b\n", "second").await;
        run(directory, &["switch", "--quiet", "-c", "fix"])
            .await
            .unwrap();
        commit(directory, "a.txt", &LINES.replace('1', "fix"), "fix").await;
        commit(directory, "new.txt", "new\n", "new").await;
        run(directory, &["switch", "--quiet", "main"])
            .await
            .unwrap();
        folder
    }

    #[gpui::test]
    async fn takes_local_changes_along(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = two_branches().await;
        let directory = folder.path();
        // An older stash that must not be touched.
        std::fs::write(directory.join("b.txt"), "older\n").unwrap();
        run(directory, &["stash", "push", "--quiet"]).await.unwrap();
        let older = last_stash(directory).await;
        assert!(older.is_some());

        std::fs::write(directory.join("a.txt"), LINES.replace('9', "mine")).unwrap();
        std::fs::write(directory.join("b.txt"), "staged\n").unwrap();
        run(directory, &["add", "b.txt"]).await.unwrap();
        let before = status(directory).await;

        let fix = args(&["fix", "--"]);
        assert_eq!(
            checkout(directory, &fix).await.unwrap(),
            CheckoutOutcome::InTheWay(vec!["a.txt".to_string()])
        );
        assert_eq!(status(directory).await, before);

        assert_eq!(
            smart_checkout(directory, &fix).await.unwrap(),
            SmartCheckoutOutcome::Done
        );
        assert_eq!(branch(directory).await, "fix");
        assert_eq!(
            read(directory, "a.txt"),
            LINES.replace('1', "fix").replace('9', "mine")
        );
        assert_eq!(status(directory).await, before);
        assert_eq!(last_stash(directory).await, older);

        // Nothing to stash: the older stash still stays.
        run(directory, &["reset", "--quiet", "--hard"])
            .await
            .unwrap();
        smart_checkout(directory, &args(&["main", "--"]))
            .await
            .unwrap();
        assert_eq!(status(directory).await, "");
        assert_eq!(last_stash(directory).await, older);
    }

    #[gpui::test]
    async fn keeps_the_stash_on_conflicts(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = two_branches().await;
        let directory = folder.path();
        std::fs::write(directory.join("a.txt"), LINES.replace('1', "mine")).unwrap();
        assert_eq!(
            smart_checkout(directory, &args(&["fix", "--"]))
                .await
                .unwrap(),
            SmartCheckoutOutcome::Conflicts(vec!["a.txt".to_string()])
        );
        assert_eq!(branch(directory).await, "fix");
        assert!(last_stash(directory).await.is_some());
        // Conflicts have to be resolved first.
        assert!(
            smart_checkout(directory, &args(&["main", "--"]))
                .await
                .is_err()
        );
        assert_eq!(branch(directory).await, "fix");
    }

    #[gpui::test]
    async fn puts_changes_back_when_the_checkout_fails(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = two_branches().await;
        let directory = folder.path();
        let mine = LINES.replace('9', "mine");
        std::fs::write(directory.join("a.txt"), &mine).unwrap();
        // A new file with the name of one in the branch can't be taken along.
        std::fs::write(directory.join("new.txt"), "mine\n").unwrap();
        for target in ["fix", "missing"] {
            assert!(
                smart_checkout(directory, &args(&[target, "--"]))
                    .await
                    .is_err()
            );
            assert_eq!(branch(directory).await, "main");
            assert_eq!(read(directory, "a.txt"), mine);
            assert_eq!(read(directory, "new.txt"), "mine\n");
            assert_eq!(last_stash(directory).await, None);
        }
        let error = checkout(directory, &args(&["fix", "--"]))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("new.txt"), "{error}");
    }
}
