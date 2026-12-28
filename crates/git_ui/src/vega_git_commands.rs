//! VEGA: Git commands behind the Commit window's PhpStorm features (patches,
//! staging single lines, amending an older commit). They run in the working
//! directory of a local repository; the git store notices the changes itself.

use std::io::Write as _;
use std::ops::Range;
use std::path::Path;

use anyhow::{Context as _, Result, ensure};
use util::command::new_command;

pub(crate) async fn run_with(
    directory: &Path,
    env: &[(&str, &Path)],
    args: &[&str],
) -> Result<Vec<u8>> {
    let mut command = new_command("git");
    command.current_dir(directory).args(args);
    for (name, value) in env {
        command.env(name, value);
    }
    let output = command.output().await?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

pub(crate) async fn run(directory: &Path, args: &[&str]) -> Result<Vec<u8>> {
    run_with(directory, &[], args).await
}

pub(crate) async fn run_text(directory: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&run(directory, args).await?).into_owned())
}

/// A patch from the last commit to the files on disk, new files included.
/// Uses a throw-away index, so what is staged stays as it is.
pub(crate) async fn make_patch(directory: &Path, paths: &[String]) -> Result<Vec<u8>> {
    let folder = tempfile::tempdir()?;
    let index = folder.path().join("index");
    let env = [("GIT_INDEX_FILE", index.as_path())];
    let paths = || paths.iter().map(String::as_str);
    run_with(directory, &env, &["read-tree", "HEAD"]).await?;
    let add: Vec<&str> = ["--literal-pathspecs", "add", "--all", "--"]
        .into_iter()
        .chain(paths())
        .collect();
    run_with(directory, &env, &add).await?;
    let diff: Vec<&str> = [
        "--literal-pathspecs",
        "diff",
        "--cached",
        "--binary",
        "--no-color",
        "--no-ext-diff",
        "HEAD",
        "--",
    ]
    .into_iter()
    .chain(paths())
    .collect();
    let patch = run_with(directory, &env, &diff).await?;
    ensure!(!patch.is_empty(), "The selected files have no changes");
    Ok(patch)
}

/// Stashes only `paths`, new files included. Git itself would also put every
/// other staged file into the stash, so this stashes from a throw-away index.
pub(crate) async fn stash_files(directory: &Path, paths: &[String]) -> Result<()> {
    let conflicts = run(directory, &["ls-files", "--unmerged"]).await?;
    ensure!(conflicts.is_empty(), "Resolve the conflicts first");
    let folder = tempfile::tempdir()?;
    let index = folder.path().join("index");
    let env = [("GIT_INDEX_FILE", index.as_path())];
    run_with(directory, &env, &["read-tree", "HEAD"]).await?;
    let with_paths = |args: &[&'static str]| -> Vec<String> {
        args.iter()
            .map(|arg| arg.to_string())
            .chain(paths.iter().cloned())
            .collect()
    };
    let stash = with_paths(&[
        "--literal-pathspecs",
        "stash",
        "push",
        "--quiet",
        "--include-untracked",
        "--",
    ]);
    let stash: Vec<&str> = stash.iter().map(String::as_str).collect();
    run_with(directory, &env, &stash).await?;
    // The files are back to the last commit; so must be what is staged of them.
    let reset = with_paths(&["--literal-pathspecs", "reset", "--quiet", "HEAD", "--"]);
    let reset: Vec<&str> = reset.iter().map(String::as_str).collect();
    run(directory, &reset).await?;
    Ok(())
}

/// Applies a patch to the files on disk: all of it, or nothing.
pub(crate) async fn apply_patch(directory: &Path, patch: &Path) -> Result<()> {
    let patch = patch.to_string_lossy();
    run(directory, &["apply", "--whitespace=nowarn", "--", &patch]).await?;
    Ok(())
}

pub(crate) async fn apply_patch_text(directory: &Path, patch: &str) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(patch.as_bytes())?;
    // Copying from a web page often loses the last line break.
    if !patch.ends_with('\n') {
        file.write_all(b"\n")?;
    }
    file.flush()?;
    apply_patch(directory, file.path()).await
}

/// Files with changes on disk that aren't staged.
pub(crate) async fn unstaged_files(directory: &Path) -> Result<Vec<String>> {
    let output = run_text(directory, &["diff", "--name-only", "-z"]).await?;
    Ok(output
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect())
}

/// Stages only the changes in `rows` (zero-based lines of the file on disk).
pub(crate) async fn stage_lines(directory: &Path, path: &str, rows: Range<u32>) -> Result<()> {
    let entry = run_text(
        directory,
        &[
            "--literal-pathspecs",
            "ls-files",
            "--stage",
            "-z",
            "--",
            path,
        ],
    )
    .await?;
    let mode = entry
        .split(' ')
        .next()
        .filter(|mode| !mode.is_empty())
        .context("The file isn't tracked yet; stage the whole file instead")?
        .to_string();
    ensure!(
        !entry.contains(" 1\t") && !entry.contains(" 2\t") && !entry.contains(" 3\t"),
        "Resolve the file's conflicts first"
    );
    let staged = String::from_utf8(run(directory, &["show", &format!(":0:{path}")]).await?)
        .context("Only text files can be staged by line")?;
    // Hashing the file applies its line ending and filter settings.
    let blob = run_text(
        directory,
        &["hash-object", "-w", &format!("--path={path}"), "--", path],
    )
    .await?;
    let on_disk = String::from_utf8(run(directory, &["cat-file", "blob", blob.trim()]).await?)
        .context("Only text files can be staged by line")?;

    let merged = with_lines(&staged, &on_disk, &rows);
    ensure!(
        merged != staged,
        "The selected lines have no unstaged changes"
    );
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(merged.as_bytes())?;
    file.flush()?;
    let file_path = file.path().to_string_lossy();
    let sha = run_text(
        directory,
        &["hash-object", "-w", "--no-filters", "--", &file_path],
    )
    .await?;
    let info = format!("{mode},{},{path}", sha.trim());
    run(directory, &["update-index", "--cacheinfo", &info]).await?;
    Ok(())
}

/// `old` with only those changes towards `new` that touch `rows` of `new`.
/// In a changed block that is partly selected, old and new lines are paired
/// from the top. Removed lines belong to the lines on both sides of the gap.
fn with_lines(old: &str, new: &str, rows: &Range<u32>) -> String {
    let old_lines: Vec<&str> = old.split_inclusive('\n').collect();
    let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
    let line =
        |lines: &[&str], row: u32| lines.get(row as usize).copied().unwrap_or("").to_string();
    let mut result = String::new();
    let mut next = 0;
    for (old_rows, new_rows) in language::line_diff(old, new) {
        for row in next..old_rows.start {
            result.push_str(&line(&old_lines, row));
        }
        next = old_rows.end;
        if new_rows.is_empty() {
            let selected = rows.contains(&new_rows.start)
                || new_rows
                    .start
                    .checked_sub(1)
                    .is_some_and(|row| rows.contains(&row));
            if !selected {
                for row in old_rows {
                    result.push_str(&line(&old_lines, row));
                }
            }
            continue;
        }
        if new_rows.clone().all(|row| rows.contains(&row)) {
            for row in new_rows {
                result.push_str(&line(&new_lines, row));
            }
            continue;
        }
        let count = (old_rows.end - old_rows.start).max(new_rows.end - new_rows.start);
        for offset in 0..count {
            let new_row = new_rows.start + offset;
            let old_row = old_rows.start + offset;
            if new_row < new_rows.end && rows.contains(&new_row) {
                result.push_str(&line(&new_lines, new_row));
            } else if old_row < old_rows.end {
                result.push_str(&line(&old_lines, old_row));
            }
        }
    }
    for row in next..old_lines.len() as u32 {
        result.push_str(&line(&old_lines, row));
    }
    result
}

/// Taking over a commit's changes, or undoing them, as a new commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    CherryPick,
    Revert,
}

impl Pick {
    fn command(self) -> &'static str {
        match self {
            Pick::CherryPick => "cherry-pick",
            Pick::Revert => "revert",
        }
    }

    fn head(self) -> &'static str {
        match self {
            Pick::CherryPick => "CHERRY_PICK_HEAD",
            Pick::Revert => "REVERT_HEAD",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PickOutcome {
    Done,
    /// The branch already is as the commit would make it.
    NothingToDo,
    /// Git waits for these files to be resolved.
    Conflicts(Vec<String>),
}

pub(crate) async fn revision_exists(directory: &Path, revision: &str) -> bool {
    run(directory, &["rev-parse", "--quiet", "--verify", revision])
        .await
        .is_ok()
}

pub(crate) async fn pick(directory: &Path, pick: Pick, sha: &str) -> Result<PickOutcome> {
    // Otherwise what was started before could be taken for this pick.
    for head in ["CHERRY_PICK_HEAD", "REVERT_HEAD", "MERGE_HEAD"] {
        ensure!(
            !revision_exists(directory, head).await,
            "Finish or abort the merge, cherry-pick or revert in progress first"
        );
    }
    let editor = [("GIT_EDITOR", Path::new("true"))];
    let Err(error) = run_with(directory, &editor, &[pick.command(), sha]).await else {
        return Ok(PickOutcome::Done);
    };
    let conflicts = run_text(directory, &["diff", "--name-only", "--diff-filter=U", "-z"]).await?;
    let conflicts: Vec<String> = conflicts
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect();
    if !conflicts.is_empty() {
        return Ok(PickOutcome::Conflicts(conflicts));
    }
    let is_waiting = revision_exists(directory, pick.head()).await;
    let nothing_staged = run(directory, &["diff", "--cached", "--quiet"])
        .await
        .is_ok();
    // An empty revert only says so on stdout.
    if nothing_staged && (is_waiting || error.to_string().is_empty()) {
        if is_waiting {
            abort_pick(directory, pick).await?;
        }
        return Ok(PickOutcome::NothingToDo);
    }
    Err(error)
}

pub(crate) async fn abort_pick(directory: &Path, pick: Pick) -> Result<()> {
    run(directory, &[pick.command(), "--abort"]).await?;
    Ok(())
}

/// What a commit changed, in all files or in one; a merge is compared with the
/// branch it was made on.
pub(crate) async fn commit_patch(
    directory: &Path,
    sha: &str,
    path: Option<&str>,
) -> Result<Vec<u8>> {
    let mut args = vec![
        "--literal-pathspecs",
        "show",
        "-m",
        "--first-parent",
        "--format=",
        "--binary",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        sha,
        "--",
    ];
    args.extend(path);
    let patch = run(directory, &args).await?;
    ensure!(!patch.is_empty(), "The commit changes no files");
    Ok(patch)
}

/// Takes back what a commit did to one file, on disk only.
pub(crate) async fn revert_file(directory: &Path, sha: &str, path: &str) -> Result<()> {
    let patch = commit_patch(directory, sha, Some(path)).await?;
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(&patch)?;
    file.flush()?;
    let patch = file.path().to_string_lossy();
    run(
        directory,
        &["apply", "--reverse", "--whitespace=nowarn", "--", &patch],
    )
    .await?;
    Ok(())
}

/// The repository's own setting for a command to run before each commit. Git
/// never copies it with a clone, so nobody else can choose the command.
const BEFORE_COMMIT_KEY: &str = "vega.beforeCommit";

pub(crate) async fn before_commit_command(directory: &Path) -> Option<String> {
    let command = run_text(
        directory,
        &["config", "--local", "--get", BEFORE_COMMIT_KEY],
    )
    .await
    .ok()?;
    let command = command.trim();
    (!command.is_empty()).then(|| command.to_string())
}

pub(crate) async fn set_before_commit_command(directory: &Path, command: &str) -> Result<()> {
    if !command.is_empty() {
        run(
            directory,
            &["config", "--local", BEFORE_COMMIT_KEY, command],
        )
        .await?;
    } else if before_commit_command(directory).await.is_some() {
        run(
            directory,
            &["config", "--local", "--unset-all", BEFORE_COMMIT_KEY],
        )
        .await?;
    }
    Ok(())
}

/// Makes sure `stash@{index}` is still the stash the user picked.
async fn check_stash(directory: &Path, index: usize, sha: &str) -> Result<String> {
    let name = format!("stash@{{{index}}}");
    let current = run_text(directory, &["rev-parse", &name]).await?;
    ensure!(
        current.trim() == sha,
        "The list of stashes has changed; try again"
    );
    Ok(name)
}

/// Checks out a new branch where the stash was made, and pops the stash there.
pub(crate) async fn stash_to_branch(
    directory: &Path,
    index: usize,
    sha: &str,
    branch: &str,
) -> Result<()> {
    let stash = check_stash(directory, index, sha).await?;
    run(directory, &["check-ref-format", "--branch", branch])
        .await
        .map_err(|_| anyhow::anyhow!("“{branch}” can't be a branch name"))?;
    run(directory, &["stash", "branch", branch, &stash]).await?;
    Ok(())
}

pub(crate) async fn clear_stashes(directory: &Path) -> Result<()> {
    run(directory, &["stash", "clear"]).await?;
    Ok(())
}

/// Where the branch pushes to, when it has a remote branch.
async fn upstream(directory: &Path) -> Option<String> {
    let name = run_text(
        directory,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
    )
    .await
    .ok()?;
    Some(name.trim().to_string())
}

/// Commits a push question lists.
const MAX_OUTGOING: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChangedFile {
    /// Git's letter: `A`, `M`, `D`, `R`, …
    pub status: char,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OutgoingCommit {
    pub hash: String,
    pub subject: String,
    /// Empty for merges.
    pub files: Vec<ChangedFile>,
}

/// What a push would send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Outgoing {
    pub upstream: Option<String>,
    pub count: usize,
    /// Newest first, at most [`MAX_OUTGOING`].
    pub commits: Vec<OutgoingCommit>,
    /// Tags on the commits.
    pub tags: Vec<String>,
}

/// The commits a push of `revision` would send.
pub(crate) async fn outgoing(directory: &Path, revision: &str) -> Result<Outgoing> {
    let upstream = upstream(directory).await;
    let range = unpushed_range(upstream.is_some());
    let mut count = vec!["rev-list", "--count", revision];
    count.extend(range);
    let count = run_text(directory, &count).await?.trim().parse()?;
    if count == 0 {
        return Ok(Outgoing {
            upstream,
            count,
            commits: Vec::new(),
            tags: Vec::new(),
        });
    }

    let limit = format!("--max-count={MAX_OUTGOING}");
    let mut log = vec![
        "-c",
        "core.quotePath=false",
        "log",
        "--no-color",
        "--name-status",
        "--format=%x01%h%x00%s",
        &limit,
        revision,
    ];
    log.extend(range);
    let log = run_text(directory, &log).await?;

    let merged = format!("--merged={revision}");
    let mut tagged = vec!["for-each-ref", "--format=%(refname:strip=2)", &merged];
    let without: Vec<String> = match &upstream {
        Some(_) => vec!["--no-merged=@{upstream}".to_string()],
        None => run_text(
            directory,
            &["for-each-ref", "--format=%(refname)", "refs/remotes"],
        )
        .await?
        .lines()
        .map(|remote| format!("--no-merged={remote}"))
        .collect(),
    };
    tagged.extend(without.iter().map(String::as_str));
    tagged.push("refs/tags");
    // The push itself doesn't need them.
    let tags = run_text(directory, &tagged).await.unwrap_or_default();
    Ok(Outgoing {
        upstream,
        count,
        commits: parse_outgoing(&log),
        tags: tags.lines().map(str::to_string).collect(),
    })
}

fn parse_outgoing(log: &str) -> Vec<OutgoingCommit> {
    log.split('\u{1}')
        .filter_map(|record| {
            let mut lines = record.lines();
            let (hash, subject) = lines.next()?.split_once('\0')?;
            let files = lines
                .filter_map(|line| {
                    let (status, paths) = line.split_once('\t')?;
                    // A renamed file has its old name first.
                    let path = paths.rsplit('\t').next()?;
                    Some(ChangedFile {
                        status: status.chars().next()?,
                        path: path.to_string(),
                    })
                })
                .collect();
            Some(OutgoingCommit {
                hash: hash.to_string(),
                subject: subject.to_string(),
                files,
            })
        })
        .collect()
}

fn unpushed_range(has_upstream: bool) -> [&'static str; 2] {
    if has_upstream {
        ["--not", "@{upstream}"]
    } else {
        ["--not", "--remotes"]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UnpushedCommit {
    pub sha: String,
    pub message: String,
}

impl UnpushedCommit {
    pub(crate) fn subject(&self) -> &str {
        self.message.lines().next().unwrap_or_default()
    }
}

/// Commits that can still be rewritten without disturbing anyone: not pushed,
/// and with no merge after them. Newest first, starting with the last commit;
/// at most `limit`.
pub(crate) async fn unpushed_commits(
    directory: &Path,
    limit: usize,
) -> Result<Vec<UnpushedCommit>> {
    let has_upstream = upstream(directory).await.is_some();
    let limit = format!("--max-count={limit}");
    let mut args = vec![
        "log",
        "--no-color",
        &limit,
        "--format=%H%x00%P%x00%B%x01",
        "HEAD",
    ];
    args.extend(unpushed_range(has_upstream));
    let log = run_text(directory, &args).await?;
    let mut commits = Vec::new();
    for record in log.split('\u{1}') {
        let mut fields = record.trim_start().splitn(3, '\0');
        let (Some(sha), Some(parents), Some(message)) =
            (fields.next(), fields.next(), fields.next())
        else {
            break;
        };
        // A merge can't be replayed, and the first commit has nothing below it.
        if parents.split_whitespace().count() != 1 {
            break;
        }
        commits.push(UnpushedCommit {
            sha: sha.to_string(),
            message: message.trim().to_string(),
        });
    }
    Ok(commits)
}

/// The commits from the last one down to `sha`, if all can be rewritten.
pub(crate) async fn unpushed_from(
    directory: &Path,
    sha: &str,
    limit: usize,
) -> Result<Vec<UnpushedCommit>> {
    let mut commits = unpushed_commits(directory, limit).await?;
    let ix = commits
        .iter()
        .position(|commit| commit.sha == sha)
        .context("Only commits that aren't pushed yet can be changed, up to the last merge")?;
    commits.truncate(ix + 1);
    Ok(commits)
}

/// The message of the commit that `squash_into` folds into `sha`, giving it
/// `message`.
pub(crate) fn amend_message(sha: &str, message: &str) -> String {
    format!("amend! {sha}\n\n{message}")
}

/// Folds the last commit, made with [`amend_message`], into the commit `sha`.
/// When that conflicts, the branch stays as it is.
pub(crate) async fn squash_into(directory: &Path, sha: &str) -> Result<()> {
    let message = run_text(directory, &["log", "-1", "--no-color", "--format=%b"]).await?;
    crate::vega_rewrite::amend_older(directory, sha, &message).await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gpui::TestAppContext;

    pub(crate) async fn repository() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for args in [
            &["init", "--quiet", "--initial-branch=main"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.com"],
            &["config", "commit.gpgsign", "false"],
            &["config", "core.autocrlf", "false"],
            &["config", "core.hooksPath", "/dev/null"],
        ] {
            run(folder.path(), args).await.unwrap();
        }
        folder
    }

    pub(crate) async fn commit(directory: &Path, file: &str, text: &str, message: &str) {
        std::fs::write(directory.join(file), text).unwrap();
        run(directory, &["add", "."]).await.unwrap();
        run(directory, &["commit", "--quiet", "-m", message])
            .await
            .unwrap();
    }

    pub(crate) fn read(directory: &Path, file: &str) -> String {
        std::fs::read_to_string(directory.join(file)).unwrap()
    }

    pub(crate) async fn head(directory: &Path) -> String {
        let sha = run_text(directory, &["rev-parse", "HEAD"]).await.unwrap();
        sha.trim().to_string()
    }

    #[gpui::test]
    async fn picks_and_reverts_commits(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = repository().await;
        let directory = folder.path();
        commit(directory, "a.txt", "one\n", "first").await;
        run(directory, &["switch", "--quiet", "-c", "fix"])
            .await
            .unwrap();
        commit(directory, "b.txt", "b\n", "add b").await;
        let add_b = head(directory).await;
        commit(directory, "a.txt", "fix\n", "change a").await;
        let change_a = head(directory).await;
        run(directory, &["switch", "--quiet", "main"])
            .await
            .unwrap();

        // Changes that aren't in the way stay.
        std::fs::write(directory.join("a.txt"), "local\n").unwrap();
        let picked = pick(directory, Pick::CherryPick, &add_b).await.unwrap();
        assert_eq!(picked, PickOutcome::Done);
        assert_eq!(read(directory, "b.txt"), "b\n");
        assert_eq!(read(directory, "a.txt"), "local\n");
        // Changes that are in the way stop it, and nothing is left half done.
        assert!(pick(directory, Pick::CherryPick, &change_a).await.is_err());
        assert_eq!(read(directory, "a.txt"), "local\n");
        let again = pick(directory, Pick::CherryPick, &add_b).await.unwrap();
        assert_eq!(again, PickOutcome::NothingToDo);
        assert_eq!(read(directory, "a.txt"), "local\n");
        assert!(!revision_exists(directory, "CHERRY_PICK_HEAD").await);

        let reverted = pick(directory, Pick::Revert, &add_b).await.unwrap();
        assert_eq!(reverted, PickOutcome::Done);
        assert!(!directory.join("b.txt").exists());
        let again = pick(directory, Pick::Revert, &add_b).await.unwrap();
        assert_eq!(again, PickOutcome::NothingToDo);

        // A conflict waits until it is resolved or aborted.
        commit(directory, "a.txt", "main\n", "change a too").await;
        let before = head(directory).await;
        let conflict = pick(directory, Pick::CherryPick, &change_a).await.unwrap();
        assert_eq!(conflict, PickOutcome::Conflicts(vec!["a.txt".to_string()]));
        assert!(pick(directory, Pick::Revert, &before).await.is_err());
        abort_pick(directory, Pick::CherryPick).await.unwrap();
        assert_eq!(read(directory, "a.txt"), "main\n");
        assert_eq!(head(directory).await, before);
    }

    #[gpui::test]
    async fn makes_patches_of_commits(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = repository().await;
        let directory = folder.path();
        commit(directory, "a.txt", "one\n", "first").await;
        let first = head(directory).await;
        std::fs::write(directory.join("b.txt"), "b\n").unwrap();
        commit(directory, "a.txt", "two\n", "second").await;
        let second = head(directory).await;
        run(directory, &["switch", "--quiet", "-c", "side", &first])
            .await
            .unwrap();
        commit(directory, "c.txt", "c\n", "side").await;
        run(directory, &["switch", "--quiet", "main"])
            .await
            .unwrap();
        run(directory, &["merge", "--quiet", "--no-edit", "side"])
            .await
            .unwrap();
        let merge = head(directory).await;

        let patch = async |sha: &str, path| {
            String::from_utf8(commit_patch(directory, sha, path).await.unwrap()).unwrap()
        };
        assert!(patch(&first, None).await.starts_with("diff --git"));
        let both = patch(&second, None).await;
        assert!(both.contains("+two") && both.contains("+b"));
        assert!(!patch(&second, Some("a.txt")).await.contains("+b"));
        let merged = patch(&merge, None).await;
        assert!(merged.contains("+c") && !merged.contains("+two"));

        // Only the one file, only on disk.
        revert_file(directory, &second, "a.txt").await.unwrap();
        assert_eq!(read(directory, "a.txt"), "one\n");
        assert_eq!(read(directory, "b.txt"), "b\n");
        assert_eq!(head(directory).await, merge);
        assert!(revert_file(directory, &second, "a.txt").await.is_err());
        revert_file(directory, &second, "b.txt").await.unwrap();
        assert!(!directory.join("b.txt").exists());
    }

    #[gpui::test]
    async fn patches_round_trip(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = repository().await;
        let directory = folder.path();
        commit(directory, "a [1].txt", "one\n", "first").await;
        std::fs::write(directory.join("a [1].txt"), "one\ntwo\n").unwrap();
        std::fs::write(directory.join("new.txt"), "new\n").unwrap();
        std::fs::write(directory.join("other.txt"), "other\n").unwrap();

        let files = ["a [1].txt".to_string(), "new.txt".to_string()];
        let patch = String::from_utf8(make_patch(directory, &files).await.unwrap()).unwrap();
        assert!(patch.contains("+two") && patch.contains("+new") && !patch.contains("other"));
        // Nothing got staged.
        let staged = run_text(directory, &["diff", "--cached", "--name-only"]).await;
        assert_eq!(staged.unwrap(), "");

        run(directory, &["checkout", "--quiet", "--", "."])
            .await
            .unwrap();
        std::fs::remove_file(directory.join("new.txt")).unwrap();
        apply_patch_text(directory, patch.trim_end()).await.unwrap();
        assert_eq!(read(directory, "a [1].txt"), "one\ntwo\n");
        assert_eq!(read(directory, "new.txt"), "new\n");
        assert!(apply_patch_text(directory, &patch).await.is_err());
        assert!(
            make_patch(directory, &["gone.txt".to_string()])
                .await
                .is_err()
        );
    }

    #[test]
    fn selected_lines_are_taken_from_the_new_text() {
        let old = "a\nb\nc\nd\n";
        // A changed block of two lines, one of them selected.
        assert_eq!(with_lines(old, "a\nB\nC\nd\n", &(1..2)), "a\nB\nc\nd\n");
        assert_eq!(with_lines(old, "a\nB\nC\nd\n", &(1..3)), "a\nB\nC\nd\n");
        assert_eq!(with_lines(old, "a\nB\nC\nd\n", &(0..1)), old);
        // One of two added lines.
        assert_eq!(with_lines("a\n", "a\nx\ny\n", &(2..3)), "a\ny\n");
        // A removed line, seen from either side of the gap.
        assert_eq!(with_lines(old, "a\nc\nd\n", &(0..1)), "a\nc\nd\n");
        assert_eq!(with_lines(old, "a\nc\nd\n", &(1..2)), "a\nc\nd\n");
        assert_eq!(with_lines(old, "a\nc\nd\n", &(2..3)), old);
    }

    #[gpui::test]
    async fn stages_single_lines(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = repository().await;
        let directory = folder.path();
        commit(directory, "a.txt", "a\nb\nc\n", "first").await;
        std::fs::write(directory.join("a.txt"), "a\nx\ny\nb\nc\n").unwrap();
        stage_lines(directory, "a.txt", 1..2).await.unwrap();
        let staged = run_text(directory, &["show", ":a.txt"]).await.unwrap();
        assert_eq!(staged, "a\nx\nb\nc\n");
        assert_eq!(read(directory, "a.txt"), "a\nx\ny\nb\nc\n");
        assert_eq!(unstaged_files(directory).await.unwrap(), ["a.txt"]);
        assert!(stage_lines(directory, "a.txt", 4..5).await.is_err());
        std::fs::write(directory.join("new.txt"), "new\n").unwrap();
        assert!(stage_lines(directory, "new.txt", 0..1).await.is_err());
    }

    #[gpui::test]
    async fn amends_an_older_commit(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = repository().await;
        let directory = folder.path();
        commit(directory, "a.txt", "a\n", "root").await;
        commit(directory, "b.txt", "b\n", "add b\n\nbody").await;
        commit(directory, "c.txt", "c\n", "add c").await;
        let commits = unpushed_commits(directory, 30).await.unwrap();
        let subjects: Vec<&str> = commits.iter().map(UnpushedCommit::subject).collect();
        assert_eq!(subjects, ["add c", "add b"]);
        assert_eq!(commits[1].message, "add b\n\nbody");

        // Another change on disk survives.
        std::fs::write(directory.join("a.txt"), "a\nunfinished\n").unwrap();
        std::fs::write(directory.join("b.txt"), "b\nbetter\n").unwrap();
        run(directory, &["add", "b.txt"]).await.unwrap();
        let message = amend_message(&commits[1].sha, "add better b\n\nnew body");
        run(directory, &["commit", "--quiet", "-m", &message])
            .await
            .unwrap();
        squash_into(directory, &commits[1].sha).await.unwrap();
        let commits = unpushed_commits(directory, 30).await.unwrap();
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].message, "add c");
        assert_eq!(commits[1].message, "add better b\n\nnew body");
        assert_eq!(read(directory, "a.txt"), "a\nunfinished\n");
        let older = run_text(directory, &["show", "HEAD^:b.txt"]).await.unwrap();
        assert_eq!(older, "b\nbetter\n");

        // Only a new message.
        let message = amend_message(&commits[1].sha, "renamed");
        run(
            directory,
            &["commit", "--quiet", "--allow-empty", "-m", &message],
        )
        .await
        .unwrap();
        squash_into(directory, &commits[1].sha).await.unwrap();
        let commits = unpushed_commits(directory, 30).await.unwrap();
        let subjects: Vec<&str> = commits.iter().map(UnpushedCommit::subject).collect();
        assert_eq!(subjects, ["add c", "renamed"]);

        // A conflict leaves the branch as it was.
        run(directory, &["checkout", "--quiet", "--", "."])
            .await
            .unwrap();
        commit(directory, "b.txt", "one\n", "rewrite b").await;
        std::fs::write(directory.join("b.txt"), "two\n").unwrap();
        run(directory, &["add", "b.txt"]).await.unwrap();
        let message = amend_message(&commits[1].sha, "renamed");
        run(directory, &["commit", "--quiet", "-m", &message])
            .await
            .unwrap();
        let head = run_text(directory, &["rev-parse", "HEAD"]).await.unwrap();
        assert!(squash_into(directory, &commits[1].sha).await.is_err());
        assert_eq!(
            run_text(directory, &["rev-parse", "HEAD"]).await.unwrap(),
            head
        );
        assert_eq!(read(directory, "b.txt"), "two\n");
        assert!(run(directory, &["symbolic-ref", "HEAD"]).await.is_ok());
    }

    #[gpui::test]
    async fn stashing_files_leaves_other_staged_files_alone(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = repository().await;
        let directory = folder.path();
        for file in ["a.txt", "b.txt", "gone.txt", "staged.txt"] {
            commit(directory, file, "old\n", file).await;
        }
        for file in ["a.txt", "b.txt", "staged.txt", "new [1].txt", "added.txt"] {
            std::fs::write(directory.join(file), "changed\n").unwrap();
        }
        std::fs::remove_file(directory.join("gone.txt")).unwrap();
        run(directory, &["add", "staged.txt", "b.txt", "added.txt"])
            .await
            .unwrap();

        let files = ["a.txt", "b.txt", "gone.txt", "new [1].txt", "added.txt"];
        stash_files(directory, &files.map(str::to_string))
            .await
            .unwrap();
        let status = run_text(directory, &["status", "--porcelain"]).await;
        assert_eq!(status.unwrap(), "M  staged.txt\n");
        assert_eq!(read(directory, "a.txt"), "old\n");

        // The staged file isn't in the stash, so restoring doesn't clash.
        run(directory, &["stash", "pop"]).await.unwrap();
        for file in ["a.txt", "b.txt", "staged.txt", "new [1].txt", "added.txt"] {
            assert_eq!(read(directory, file), "changed\n", "{file}");
        }
        assert!(!directory.join("gone.txt").exists());
    }

    #[gpui::test]
    async fn stashes_move_to_a_branch(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = repository().await;
        let directory = folder.path();
        commit(directory, "a.txt", "a\n", "first").await;
        std::fs::write(directory.join("a.txt"), "changed\n").unwrap();
        run(directory, &["stash"]).await.unwrap();
        let sha = run_text(directory, &["rev-parse", "stash@{0}"])
            .await
            .unwrap();
        let sha = sha.trim();
        assert!(
            stash_to_branch(directory, 0, "0000", "topic")
                .await
                .is_err()
        );
        assert!(stash_to_branch(directory, 0, sha, "no good").await.is_err());
        stash_to_branch(directory, 0, sha, "topic").await.unwrap();
        assert_eq!(read(directory, "a.txt"), "changed\n");
        let branch = run_text(directory, &["symbolic-ref", "--short", "HEAD"]).await;
        assert_eq!(branch.unwrap().trim(), "topic");
        run(directory, &["stash"]).await.unwrap();
        clear_stashes(directory).await.unwrap();
        assert_eq!(run_text(directory, &["stash", "list"]).await.unwrap(), "");
    }

    #[gpui::test]
    async fn the_command_before_a_commit_belongs_to_the_repository(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = repository().await;
        let directory = folder.path();
        assert_eq!(before_commit_command(directory).await, None);
        set_before_commit_command(directory, "npm test")
            .await
            .unwrap();
        assert_eq!(
            before_commit_command(directory).await.as_deref(),
            Some("npm test")
        );
        set_before_commit_command(directory, "").await.unwrap();
        set_before_commit_command(directory, "").await.unwrap();
        assert_eq!(before_commit_command(directory).await, None);
    }

    #[gpui::test]
    async fn lists_what_a_push_sends(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let remote = tempfile::tempdir().unwrap();
        run(remote.path(), &["init", "--quiet", "--bare"])
            .await
            .unwrap();
        let folder = repository().await;
        let directory = folder.path();
        commit(directory, "a.txt", "a\n", "first").await;
        let url = remote.path().to_string_lossy().into_owned();
        run(directory, &["remote", "add", "origin", &url])
            .await
            .unwrap();
        let sent = outgoing(directory, "HEAD").await.unwrap();
        assert_eq!(
            (sent.upstream, sent.count, sent.commits.len()),
            (None, 1, 1)
        );
        run(directory, &["tag", "pushed"]).await.unwrap();
        run(directory, &["push", "--quiet", "-u", "origin", "main"])
            .await
            .unwrap();
        assert_eq!(outgoing(directory, "HEAD").await.unwrap().count, 0);
        commit(directory, "a.txt", "b\n", "second").await;
        let sent = outgoing(directory, "HEAD").await.unwrap();
        assert_eq!(sent.upstream.as_deref(), Some("origin/main"));
        assert_eq!(sent.commits.len(), 1);
        assert_eq!(sent.commits[0].subject, "second");
        assert_eq!(unpushed_commits(directory, 30).await.unwrap().len(), 1);

        run(directory, &["tag", "light"]).await.unwrap();
        run(directory, &["mv", "a.txt", "ü.txt"]).await.unwrap();
        commit(directory, "c.txt", "c\n", "third").await;
        run(directory, &["tag", "--annotate", "-m", "v1", "v1"])
            .await
            .unwrap();
        let sent = outgoing(directory, "HEAD").await.unwrap();
        assert_eq!(sent.tags, ["light", "v1"]);
        let files: Vec<_> = sent.commits[0]
            .files
            .iter()
            .map(|file| (file.status, file.path.as_str()))
            .collect();
        assert_eq!(files, [('A', "c.txt"), ('R', "ü.txt")]);
        // Only up to a commit: the newer tag stays out.
        let sent = outgoing(directory, "HEAD^").await.unwrap();
        assert_eq!((sent.count, sent.tags), (1, vec!["light".to_string()]));
    }
}
