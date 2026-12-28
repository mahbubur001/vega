//! VEGA: rewriting commits that aren't pushed yet (edit a message, fixup,
//! squash, drop, reorder), as in PhpStorm's Git Log.
//!
//! The new commits are made next to the old ones, without touching any file
//! (`git merge-tree` and `git commit-tree`, Git 2.40 or later). The branch only
//! moves once all of them exist, so a conflict changes nothing. Files are
//! updated the way a checkout does it: what is staged or changed on disk stays,
//! and Git refuses when that is in the way.

use std::io::Write as _;
use std::path::Path;

use anyhow::{Context as _, Result, bail, ensure};
use util::command::new_command;

use crate::vega_git_commands::{UnpushedCommit, revision_exists, run, run_text, run_with};
use crate::vega_git_commands::{unpushed_commits, unpushed_from};

/// The most commits that can be rewritten at once.
pub(crate) const MAX_COMMITS: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Action {
    Pick,
    Reword(String),
    /// Joins the commit before it, and adds its message there.
    Squash,
    /// Joins the commit before it, whose message stays.
    Fixup,
    Drop,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Step {
    pub commit: UnpushedCommit,
    pub action: Action,
}

/// Where the branch was, and where it is now.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Rewritten {
    pub old: String,
    pub new: String,
}

/// Why the steps (oldest first) can't be done, if they can't.
pub(crate) fn problem(steps: &[Step]) -> Option<&'static str> {
    let first = steps.iter().find(|step| step.action != Action::Drop);
    if first.is_some_and(|step| matches!(step.action, Action::Squash | Action::Fixup)) {
        return Some("The first commit has no commit before it to be squashed into");
    }
    steps
        .iter()
        .any(|step| matches!(&step.action, Action::Reword(message) if message.trim().is_empty()))
        .then_some("A commit needs a message")
}

/// Steps that leave `commits` (newest first) as they are.
pub(crate) fn picks(commits: &[UnpushedCommit]) -> Vec<Step> {
    commits
        .iter()
        .rev()
        .map(|commit| Step {
            commit: commit.clone(),
            action: Action::Pick,
        })
        .collect()
}

pub(crate) fn drop_steps(commits: &[UnpushedCommit], shas: &[String]) -> Vec<Step> {
    let mut steps = picks(commits);
    for step in &mut steps {
        if shas.contains(&step.commit.sha) {
            step.action = Action::Drop;
        }
    }
    steps
}

pub(crate) fn reword_steps(commits: &[UnpushedCommit], sha: &str, message: &str) -> Vec<Step> {
    let mut steps = picks(commits);
    for step in &mut steps {
        if step.commit.sha == sha {
            step.action = Action::Reword(message.to_string());
        }
    }
    steps
}

/// Joins `shas` where the oldest of them is.
pub(crate) fn squash_steps(
    commits: &[UnpushedCommit],
    shas: &[String],
    message: &str,
) -> Vec<Step> {
    let (mut squashed, others): (Vec<Step>, Vec<Step>) = picks(commits)
        .into_iter()
        .partition(|step| shas.contains(&step.commit.sha));
    let Some(oldest) = squashed.first().map(|step| step.commit.sha.clone()) else {
        return others;
    };
    for (ix, step) in squashed.iter_mut().enumerate() {
        step.action = if ix == 0 {
            Action::Reword(message.to_string())
        } else {
            Action::Fixup
        };
    }
    let below = commits
        .iter()
        .rev()
        .take_while(|commit| commit.sha != oldest)
        .count();
    let mut steps = others;
    steps.splice(below..below, squashed);
    steps
}

/// A merge, rebase, cherry-pick or revert that waits for the user would be
/// mixed up with what happens here.
pub(crate) async fn ensure_idle(directory: &Path) -> Result<()> {
    let mut is_busy = false;
    for head in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"] {
        is_busy |= revision_exists(directory, head).await;
    }
    for state in ["rebase-merge", "rebase-apply"] {
        let path = run_text(directory, &["rev-parse", "--git-path", state]).await?;
        is_busy |= directory.join(path.trim_end_matches('\n')).is_dir();
    }
    ensure!(
        !is_busy,
        "Finish or abort the merge, rebase, cherry-pick or revert in progress first"
    );
    Ok(())
}

async fn resolve(directory: &Path, revision: &str) -> Result<String> {
    let sha = run_text(directory, &["rev-parse", "--verify", revision]).await?;
    Ok(sha.trim().to_string())
}

/// The files that result from doing `sha` on top of `onto`.
async fn pick_tree(directory: &Path, onto: &str, commit: &UnpushedCommit) -> Result<String> {
    let base = format!("--merge-base={}^", commit.sha);
    let output = new_command("git")
        .current_dir(directory)
        .args([
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
            &base,
            onto,
            &commit.sha,
        ])
        .output()
        .await?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut names = text.split('\0').filter(|name| !name.is_empty());
    match (output.status.code(), names.next()) {
        (Some(0), Some(tree)) => Ok(tree.trim().to_string()),
        (Some(1), Some(_)) => {
            let files: Vec<&str> = names.collect();
            bail!(
                "“{}” conflicts in {}. Nothing was changed",
                commit.subject(),
                match files.as_slice() {
                    [file] => file.to_string(),
                    files => format!("{} files", files.len()),
                }
            )
        }
        _ => bail!(
            "Git couldn't redo “{}” (this needs Git 2.40 or later): {}",
            commit.subject(),
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
}

/// Makes a commit by the author of `author_of`, without a branch.
async fn commit_tree(
    directory: &Path,
    tree: &str,
    parent: &str,
    author_of: &str,
    message: &str,
    sign: bool,
) -> Result<String> {
    let author = run_text(
        directory,
        &[
            "log",
            "-1",
            "--no-color",
            "--no-show-signature",
            "--date=raw",
            "--format=%an%x00%ae%x00%ad",
            author_of,
        ],
    )
    .await?;
    let mut author = author.trim_end_matches('\n').splitn(3, '\0');
    let (Some(name), Some(email), Some(date)) = (author.next(), author.next(), author.next())
    else {
        bail!("Couldn't read who made the commit {author_of}");
    };
    let date = format!("@{date}");
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(message.trim().as_bytes())?;
    file.write_all(b"\n")?;
    file.flush()?;
    let file_path = file.path().to_string_lossy();
    let mut args = vec!["commit-tree", "-p", parent, "-F", &file_path];
    if sign {
        args.push("-S");
    }
    args.push(tree);
    let sha = run_with(
        directory,
        &[
            ("GIT_AUTHOR_NAME", Path::new(name)),
            ("GIT_AUTHOR_EMAIL", Path::new(email)),
            ("GIT_AUTHOR_DATE", Path::new(&date)),
        ],
        &args,
    )
    .await?;
    Ok(String::from_utf8_lossy(&sha).trim().to_string())
}

/// `commit.gpgsign`, which `git commit-tree` doesn't look at itself.
async fn signs_commits(directory: &Path) -> bool {
    run_text(directory, &["config", "--type=bool", "commit.gpgsign"])
        .await
        .is_ok_and(|value| value.trim() == "true")
}

/// The commit that later steps can still be squashed into.
struct Open {
    parent: String,
    author_of: String,
    message: String,
}

/// Makes the new commits on top of `base` and returns the last one.
async fn replay(directory: &Path, base: &str, steps: &[Step]) -> Result<String> {
    if let Some(problem) = problem(steps) {
        bail!(problem);
    }
    let sign = signs_commits(directory).await;
    let steps: Vec<&Step> = steps
        .iter()
        .filter(|step| step.action != Action::Drop)
        .collect();
    let mut last = base.to_string();
    let mut open: Option<Open> = None;
    for (ix, step) in steps.iter().enumerate() {
        let commit = &step.commit;
        // Only what stays is signed; that can ask for a password.
        let sign = sign
            && !steps
                .get(ix + 1)
                .is_some_and(|next| matches!(next.action, Action::Squash | Action::Fixup));
        let into = match &step.action {
            Action::Squash | Action::Fixup => {
                let mut into = open.take().context("There is no commit to squash into")?;
                if step.action == Action::Squash {
                    into.message = format!("{}\n\n{}", into.message.trim(), commit.message.trim());
                }
                into
            }
            Action::Pick | Action::Reword(_) | Action::Drop => {
                let message = match &step.action {
                    Action::Reword(message) => message,
                    _ => &commit.message,
                };
                let is_same = message.trim() == commit.message.trim()
                    && resolve(directory, &format!("{}^", commit.sha)).await? == last;
                let new = Open {
                    parent: last.clone(),
                    author_of: commit.sha.clone(),
                    message: message.clone(),
                };
                if is_same {
                    last = commit.sha.clone();
                    open = Some(new);
                    continue;
                }
                new
            }
        };
        let tree = pick_tree(directory, &last, commit).await?;
        last = commit_tree(
            directory,
            &tree,
            &into.parent,
            &into.author_of,
            &into.message,
            sign,
        )
        .await?;
        open = Some(into);
    }
    Ok(last)
}

/// Moves the current branch from `old` to `new` and updates the files between
/// them. Fails without a change when the branch isn't at `old` any more, or
/// when local changes are in the way.
pub(crate) async fn move_branch(
    directory: &Path,
    old: &str,
    new: &str,
    reason: &str,
) -> Result<()> {
    ensure_idle(directory).await?;
    ensure!(
        resolve(directory, "HEAD").await? == old,
        "The branch has changed in the meantime; try again"
    );
    let has_other_files = resolve(directory, &format!("{old}^{{tree}}")).await?
        != resolve(directory, &format!("{new}^{{tree}}")).await?;
    if has_other_files {
        // Fails when files have changed, which is fine: it is only about
        // files that were touched but are still the same.
        run(directory, &["update-index", "-q", "--refresh"])
            .await
            .ok();
        run(directory, &["read-tree", "-m", "-u", old, new])
            .await
            .context("Your local changes are in the way; commit or stash them first")?;
    }
    let reason = format!("vega: {reason}");
    let moved = run(directory, &["update-ref", "-m", &reason, "HEAD", new, old]).await;
    if moved.is_err() && has_other_files {
        run(directory, &["read-tree", "-m", "-u", new, old]).await?;
    }
    moved?;
    // Where `git reset` and `git rebase` keep the way back, too.
    run(directory, &["update-ref", "ORIG_HEAD", old]).await?;
    Ok(())
}

/// Checks that `steps` are about exactly the newest commits of the branch,
/// none of them pushed. Returns the branch's last commit and the commit below
/// the steps.
async fn check_steps(directory: &Path, steps: &[Step]) -> Result<(String, String)> {
    let commits = unpushed_commits(directory, steps.len()).await?;
    let mut current: Vec<&str> = commits.iter().map(|commit| commit.sha.as_str()).collect();
    let mut expected: Vec<&str> = steps.iter().map(|step| step.commit.sha.as_str()).collect();
    let (Some(head), Some(oldest)) = (commits.first(), commits.last()) else {
        bail!("There are no commits that can be changed");
    };
    current.sort_unstable();
    expected.sort_unstable();
    ensure!(
        current == expected,
        "The branch has changed in the meantime; try again"
    );
    let base = resolve(directory, &format!("{}^", oldest.sha)).await?;
    Ok((head.sha.clone(), base))
}

/// Replaces the newest commits of the branch with what `steps` (oldest first)
/// make of them. `steps` has to name every commit from the last one down.
pub(crate) async fn rewrite(directory: &Path, steps: &[Step], reason: &str) -> Result<Rewritten> {
    ensure_idle(directory).await?;
    let (old, base) = check_steps(directory, steps).await?;
    let new = replay(directory, &base, steps).await?;
    if new != old {
        move_branch(directory, &old, &new, reason).await?;
    }
    Ok(Rewritten { old, new })
}

/// The files Fixup adds to a commit: what is staged, or else every changed
/// file Git knows.
pub(crate) async fn fixup_files(directory: &Path) -> Result<Vec<String>> {
    for args in [
        &["diff", "--cached", "--name-only", "-z"][..],
        &["diff", "--name-only", "-z"],
    ] {
        let files: Vec<String> = run_text(directory, args)
            .await?
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_string)
            .collect();
        if !files.is_empty() {
            return Ok(files);
        }
    }
    Ok(Vec::new())
}

/// Adds the changes of [`fixup_files`] to the commit `sha`. Files on disk stay
/// as they are.
pub(crate) async fn fixup(directory: &Path, sha: &str) -> Result<Rewritten> {
    ensure_idle(directory).await?;
    let commits = unpushed_from(directory, sha, MAX_COMMITS).await?;
    let steps = picks(&commits);
    let (old, base) = check_steps(directory, &steps).await?;

    let has_staged = run(directory, &["diff", "--cached", "--quiet"])
        .await
        .is_err();
    let tree = if has_staged {
        run_text(directory, &["write-tree"]).await?
    } else {
        // A throw-away index, so nothing is staged when this fails.
        let folder = tempfile::tempdir()?;
        let index = folder.path().join("index");
        let env = [("GIT_INDEX_FILE", index.as_path())];
        run_with(directory, &env, &["read-tree", "HEAD"]).await?;
        run_with(directory, &env, &["add", "--update", ":/"]).await?;
        let tree = run_with(directory, &env, &["write-tree"]).await?;
        String::from_utf8_lossy(&tree).into_owned()
    };
    let tree = tree.trim();
    ensure!(
        tree != resolve(directory, "HEAD^{tree}").await?,
        "There are no changes to add"
    );
    let changes = UnpushedCommit {
        sha: commit_tree(directory, tree, &old, &old, "Local changes", false).await?,
        message: "Your changes".to_string(),
    };
    let mut steps = steps;
    // The target is the oldest of the steps.
    steps.insert(
        1,
        Step {
            commit: changes,
            action: Action::Fixup,
        },
    );
    let new = replay(directory, &base, &steps).await?;
    // Otherwise the files on disk would differ from the new commits.
    ensure!(
        resolve(directory, &format!("{new}^{{tree}}")).await? == tree,
        "The changes don't fit into that commit. Nothing was changed"
    );
    run(
        directory,
        &["update-ref", "-m", "vega: fixup", "HEAD", &new, &old],
    )
    .await?;
    run(directory, &["update-ref", "ORIG_HEAD", &old]).await?;
    if !has_staged {
        run(directory, &["add", "--update", ":/"]).await?;
    }
    Ok(Rewritten { old, new })
}

/// Folds the last commit, just made from the files on disk, into the older
/// commit `sha` and gives that `message`. A conflict changes nothing.
pub(crate) async fn amend_older(directory: &Path, sha: &str, message: &str) -> Result<()> {
    let commits = unpushed_from(directory, sha, MAX_COMMITS).await?;
    let mut steps = reword_steps(&commits, sha, message);
    let mut last = steps.pop().context("There is no commit to amend")?;
    ensure!(!steps.is_empty(), "There is no newer commit to fold in");
    last.action = Action::Fixup;
    steps.insert(1, last);
    rewrite(directory, &steps, "amend").await?;
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ResetMode {
    Soft,
    #[default]
    Mixed,
    Hard,
    Keep,
}

impl ResetMode {
    pub(crate) const ALL: [ResetMode; 4] = [Self::Soft, Self::Mixed, Self::Hard, Self::Keep];

    pub(crate) fn name(self) -> &'static str {
        match self {
            ResetMode::Soft => "Soft",
            ResetMode::Mixed => "Mixed",
            ResetMode::Hard => "Hard",
            ResetMode::Keep => "Keep",
        }
    }

    pub(crate) fn description(self) -> &'static str {
        match self {
            ResetMode::Soft => "Files stay as they are; the differences are staged.",
            ResetMode::Mixed => "Files stay as they are; nothing is staged.",
            ResetMode::Hard => "Files go back to the commit. Local changes are lost.",
            ResetMode::Keep => "Files go back to the commit, but local changes are kept.",
        }
    }

    fn flag(self) -> &'static str {
        match self {
            ResetMode::Soft => "--soft",
            ResetMode::Mixed => "--mixed",
            ResetMode::Hard => "--hard",
            ResetMode::Keep => "--keep",
        }
    }
}

pub(crate) async fn reset(directory: &Path, mode: ResetMode, sha: &str) -> Result<()> {
    run(directory, &["reset", "--quiet", mode.flag(), sha]).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::vega_git_commands::tests::{commit, head, read, repository};

    /// `root`, then a commit per file: a, b and c.
    async fn three_commits() -> (tempfile::TempDir, Vec<UnpushedCommit>) {
        let folder = repository().await;
        for name in ["root", "a", "b", "c"] {
            let message = format!("add {name}\n\nbody of {name}");
            commit(
                folder.path(),
                &format!("{name}.txt"),
                &format!("{name}\n"),
                &message,
            )
            .await;
        }
        let commits = commits(folder.path()).await;
        assert_eq!(commits.len(), 3);
        (folder, commits)
    }

    async fn commits(directory: &Path) -> Vec<UnpushedCommit> {
        unpushed_commits(directory, MAX_COMMITS).await.unwrap()
    }

    async fn subjects(directory: &Path) -> Vec<String> {
        commits(directory)
            .await
            .iter()
            .map(|commit| commit.subject().to_string())
            .collect()
    }

    async fn status(directory: &Path) -> String {
        run_text(directory, &["status", "--porcelain"])
            .await
            .unwrap()
    }

    fn shas(commits: &[UnpushedCommit], picked: &[usize]) -> Vec<String> {
        picked.iter().map(|ix| commits[*ix].sha.clone()).collect()
    }

    #[gpui::test]
    async fn rewords_without_touching_local_changes(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (folder, before) = three_commits().await;
        let directory = folder.path();
        run(
            directory,
            &[
                "commit",
                "--quiet",
                "--amend",
                "--no-edit",
                "--author=Ada <ada@example.com>",
                "--date=2020-01-02T03:04:05+0600",
            ],
        )
        .await
        .unwrap();
        let before = [&commits(directory).await[..1], &before[1..]].concat();
        std::fs::write(directory.join("a.txt"), "staged\n").unwrap();
        run(directory, &["add", "a.txt"]).await.unwrap();
        std::fs::write(directory.join("a.txt"), "on disk\n").unwrap();
        std::fs::write(directory.join("new.txt"), "new\n").unwrap();
        let local = status(directory).await;

        let steps = reword_steps(&before, &before[1].sha, "better b\n\n# not a comment\n");
        let done = rewrite(directory, &steps, "test").await.unwrap();
        assert_eq!(done.old, before[0].sha);
        assert_eq!(done.new, head(directory).await);
        let after = commits(directory).await;
        assert_eq!(after[0].message, before[0].message);
        assert_eq!(after[1].message, "better b\n\n# not a comment");
        // What is below stays the same commit.
        assert_eq!(after[2], before[2]);
        let author = run_text(directory, &["log", "-1", "--format=%an %ae %aI"]).await;
        assert_eq!(
            author.unwrap().trim(),
            "Ada ada@example.com 2020-01-02T03:04:05+06:00"
        );
        assert_eq!(status(directory).await, local);
        assert_eq!(read(directory, "a.txt"), "on disk\n");
        assert!(run(directory, &["symbolic-ref", "HEAD"]).await.is_ok());

        // And back.
        move_branch(directory, &done.new, &done.old, "undo")
            .await
            .unwrap();
        assert_eq!(commits(directory).await, before);
        assert_eq!(status(directory).await, local);
        // The steps are about commits that are there again, but not twice.
        let stale = reword_steps(&after, &after[0].sha, "x");
        assert!(rewrite(directory, &stale, "test").await.is_err());
        assert_eq!(head(directory).await, before[0].sha);
    }

    #[gpui::test]
    async fn squashes_and_drops(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (folder, before) = three_commits().await;
        let directory = folder.path();

        // Two commits that aren't next to each other: a and c, below b.
        let steps = squash_steps(&before, &shas(&before, &[0, 2]), "a and c");
        rewrite(directory, &steps, "test").await.unwrap();
        assert_eq!(subjects(directory).await, ["add b", "a and c"]);
        let files = run_text(directory, &["show", "--format=", "--name-only", "HEAD^"]).await;
        assert_eq!(files.unwrap(), "a.txt\nc.txt\n");
        assert_eq!(status(directory).await, "");

        // Dropping takes the files away, except when they have local changes.
        let commits_now = commits(directory).await;
        std::fs::write(directory.join("a.txt"), "local\n").unwrap();
        let steps = drop_steps(&commits_now, &shas(&commits_now, &[1]));
        let error = rewrite(directory, &steps, "test").await.unwrap_err();
        assert!(error.to_string().contains("local changes"), "{error:#}");
        assert_eq!(head(directory).await, commits_now[0].sha);
        assert_eq!(read(directory, "a.txt"), "local\n");
        assert!(directory.join("c.txt").exists());

        run(directory, &["checkout", "--quiet", "--", "a.txt"])
            .await
            .unwrap();
        std::fs::write(directory.join("root.txt"), "local\n").unwrap();
        let done = rewrite(directory, &steps, "test").await.unwrap();
        assert_eq!(subjects(directory).await, ["add b"]);
        assert!(!directory.join("a.txt").exists() && !directory.join("c.txt").exists());
        assert_eq!(status(directory).await, " M root.txt\n");
        move_branch(directory, &done.new, &done.old, "undo")
            .await
            .unwrap();
        assert_eq!(read(directory, "c.txt"), "c\n");
        assert_eq!(status(directory).await, " M root.txt\n");

        // All of them.
        let steps = drop_steps(&commits_now, &shas(&commits_now, &[0, 1]));
        rewrite(directory, &steps, "test").await.unwrap();
        assert!(commits(directory).await.is_empty());
    }

    #[gpui::test]
    async fn does_an_interactive_rebase(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (folder, before) = three_commits().await;
        let directory = folder.path();
        let step = |ix: usize, action| Step {
            commit: before[ix].clone(),
            action,
        };
        // c, then b with a squashed into it.
        let steps = [
            step(0, Action::Pick),
            step(1, Action::Reword("new b".into())),
            step(2, Action::Squash),
        ];
        rewrite(directory, &steps, "test").await.unwrap();
        let after = commits(directory).await;
        let messages: Vec<&str> = after.iter().map(|commit| commit.message.as_str()).collect();
        assert_eq!(
            messages,
            ["new b\n\nadd a\n\nbody of a", "add c\n\nbody of c"]
        );
        assert_eq!(status(directory).await, "");

        assert!(problem(&[step(0, Action::Drop), step(1, Action::Fixup)]).is_some());
        assert!(problem(&[step(0, Action::Reword("  ".into()))]).is_some());
        assert_eq!(problem(&steps), None);
    }

    #[gpui::test]
    async fn conflicts_change_nothing(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (folder, _) = three_commits().await;
        let directory = folder.path();
        commit(directory, "a.txt", "changed\n", "change a").await;
        std::fs::write(directory.join("b.txt"), "local\n").unwrap();
        let before = commits(directory).await;
        let steps = drop_steps(&before, &shas(&before, &[3]));
        let error = rewrite(directory, &steps, "test").await.unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("“change a” conflicts in a.txt"),
            "{error:#}"
        );
        assert_eq!(commits(directory).await, before);
        assert_eq!(status(directory).await, " M b.txt\n");

        // Something else that waits for the user is left alone.
        run(directory, &["checkout", "--quiet", "--", "b.txt"])
            .await
            .unwrap();
        run(directory, &["switch", "--quiet", "-c", "side", "HEAD^"])
            .await
            .unwrap();
        commit(directory, "a.txt", "other\n", "change a too").await;
        assert!(run(directory, &["rebase", "main"]).await.is_err());
        let now = commits(directory).await;
        let steps = reword_steps(&now, &now[0].sha, "x");
        assert!(rewrite(directory, &steps, "test").await.is_err());
        assert!(directory.join(".git/rebase-merge").is_dir());
    }

    #[gpui::test]
    async fn adds_local_changes_to_an_older_commit(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (folder, before) = three_commits().await;
        let directory = folder.path();
        assert!(fixup(directory, &before[1].sha).await.is_err());

        // Only what is staged, when something is.
        std::fs::write(directory.join("b.txt"), "b\nmore\n").unwrap();
        run(directory, &["add", "b.txt"]).await.unwrap();
        std::fs::write(directory.join("c.txt"), "c\nlater\n").unwrap();
        assert_eq!(fixup_files(directory).await.unwrap(), ["b.txt"]);
        fixup(directory, &before[1].sha).await.unwrap();
        assert_eq!(subjects(directory).await, ["add c", "add b", "add a"]);
        let older = run_text(directory, &["show", "HEAD^:b.txt"]).await.unwrap();
        assert_eq!(older, "b\nmore\n");
        assert_eq!(status(directory).await, " M c.txt\n");

        // Otherwise all changed files, but no new ones.
        std::fs::write(directory.join("new.txt"), "new\n").unwrap();
        assert_eq!(fixup_files(directory).await.unwrap(), ["c.txt"]);
        // c.txt isn't there yet in the first commit.
        let now = commits(directory).await;
        assert!(fixup(directory, &now[2].sha).await.is_err());
        assert_eq!(head(directory).await, now[0].sha);
        assert_eq!(status(directory).await, " M c.txt\n?? new.txt\n");
        fixup(directory, &now[0].sha).await.unwrap();
        assert_eq!(status(directory).await, "?? new.txt\n");
        assert_eq!(subjects(directory).await, ["add c", "add b", "add a"]);
    }

    #[gpui::test]
    async fn resets_in_all_modes(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (folder, before) = three_commits().await;
        let directory = folder.path();
        for (mode, expected) in [
            (ResetMode::Soft, " M root.txt\nA  c.txt\n"),
            (ResetMode::Mixed, " M root.txt\n?? c.txt\n"),
            (ResetMode::Keep, " M root.txt\n"),
            (ResetMode::Hard, ""),
        ] {
            run(directory, &["reset", "--quiet", "--hard", &before[0].sha])
                .await
                .unwrap();
            std::fs::write(directory.join("root.txt"), "local\n").unwrap();
            reset(directory, mode, &before[1].sha).await.unwrap();
            assert_eq!(head(directory).await, before[1].sha);
            let mut lines: Vec<String> = status(directory)
                .await
                .lines()
                .map(|line| format!("{line}\n"))
                .collect();
            let mut expected: Vec<String> =
                expected.lines().map(|line| format!("{line}\n")).collect();
            lines.sort();
            expected.sort();
            assert_eq!(lines, expected, "{}", mode.name());
        }
    }
}
