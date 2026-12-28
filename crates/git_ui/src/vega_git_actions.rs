//! VEGA: what the menus of the branch popup and the Git window do to branches,
//! tags and commits. Most of it runs `git` in the repository folder, so it is
//! only offered for local projects ([`GitActions::is_local`]). Errors are shown
//! as a toast.

use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use git::repository::Branch;
use gpui::{Action as _, App, AsyncApp, Entity, PromptLevel, SharedString, WeakEntity, Window};
use project::git_store::Repository;
use ui::ContextMenu;
use vega_dialog::NameModal;
use workspace::notifications::NotificationId;
use workspace::{Toast, Workspace};

use crate::vega_checkout::{self, CheckoutOutcome, SmartCheckoutOutcome};
use crate::vega_compare::{self, Side};
use crate::vega_git_commands::{self, Pick, PickOutcome};

struct GitActionToast;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefKind {
    Local,
    Remote,
    Tag,
}

/// A branch or tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitRef {
    /// `dev`, or `origin/dev` for a remote branch.
    pub name: SharedString,
    pub kind: RefKind,
    pub is_current: bool,
    /// The upstream of a branch, e.g. `origin/dev`.
    pub upstream: Option<SharedString>,
}

impl GitRef {
    pub fn from_branch(branch: &Branch) -> Self {
        Self {
            name: branch.name().to_string().into(),
            kind: if branch.is_remote() {
                RefKind::Remote
            } else {
                RefKind::Local
            },
            is_current: branch.is_head,
            upstream: branch.upstream.as_ref().map(|upstream| {
                upstream
                    .ref_name
                    .strip_prefix("refs/remotes/")
                    .unwrap_or(upstream.ref_name.as_ref())
                    .to_string()
                    .into()
            }),
        }
    }

    pub fn tag(name: SharedString) -> Self {
        Self {
            name,
            kind: RefKind::Tag,
            is_current: false,
            upstream: None,
        }
    }

    /// The unambiguous name git resolves, e.g. `refs/heads/dev`.
    pub fn full_ref(&self) -> String {
        match self.kind {
            RefKind::Local => format!("refs/heads/{}", self.name),
            RefKind::Remote => format!("refs/remotes/{}", self.name),
            RefKind::Tag => format!("refs/tags/{}", self.name),
        }
    }

    /// Whether [`GitActions::update`] can bring it up to date.
    pub fn can_update(&self) -> bool {
        self.is_current || (self.kind == RefKind::Local && self.upstream.is_some())
    }

    pub fn can_delete(&self) -> bool {
        !self.is_current && self.kind != RefKind::Remote
    }
}

#[derive(Clone)]
pub struct GitActions {
    workspace: WeakEntity<Workspace>,
    repository: Entity<Repository>,
    /// The repository folder, for local projects only.
    directory: Option<Arc<Path>>,
}

impl GitActions {
    pub fn new(workspace: WeakEntity<Workspace>, repository: Entity<Repository>, cx: &App) -> Self {
        let is_local = workspace
            .upgrade()
            .is_some_and(|workspace| workspace.read(cx).project().read(cx).is_local());
        let directory = is_local.then(|| repository.read(cx).work_directory_abs_path.clone());
        Self {
            workspace,
            repository,
            directory,
        }
    }

    pub fn repository(&self) -> &Entity<Repository> {
        &self.repository
    }

    pub(crate) fn workspace(&self) -> &WeakEntity<Workspace> {
        &self.workspace
    }

    pub fn directory(&self) -> Option<&Arc<Path>> {
        self.directory.as_ref()
    }

    pub fn is_local(&self) -> bool {
        self.directory.is_some()
    }

    pub(crate) fn toast(message: String) -> Toast {
        Toast::new(NotificationId::unique::<GitActionToast>(), message)
    }

    pub(crate) fn show(&self, toast: Toast, cx: &mut App) {
        self.workspace
            .update(cx, |workspace, cx| workspace.show_toast(toast, cx))
            .ok();
    }

    /// Runs `task` and shows its error, if it has one.
    pub(crate) fn run(&self, task: impl Future<Output = Result<()>> + 'static, cx: &mut App) {
        let actions = self.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            if let Err(error) = task.await {
                cx.update(|cx| actions.show(Self::toast(format!("{error:#}")), cx));
            }
        })
        .detach();
    }

    /// Runs `git args…` in the repository folder (local projects).
    fn run_git(&self, args: Vec<String>, cx: &mut App) {
        let Some(directory) = self.directory.clone() else {
            return;
        };
        self.run(
            async move {
                let output = util::command::new_command("git")
                    .args(&args)
                    .current_dir(directory.as_ref())
                    .output()
                    .await?;
                if output.status.success() {
                    return Ok(());
                }
                // A merge explains its conflicts on stdout.
                let problem = [&output.stderr, &output.stdout]
                    .map(|text| String::from_utf8_lossy(text).trim().to_string())
                    .into_iter()
                    .find(|text| !text.is_empty())
                    .unwrap_or_default();
                anyhow::bail!("git {} failed: {problem}", args.join(" "))
            },
            cx,
        );
    }

    pub fn checkout(&self, target: &GitRef, cx: &mut App) {
        if target.is_current {
            return;
        }
        match target.kind {
            // A local branch that tracks it, like PhpStorm's Checkout.
            RefKind::Remote => self.checkout_with(
                vec!["--track".into(), target.name.to_string()],
                target.name.to_string(),
                cx,
            ),
            RefKind::Tag => self.checkout_revision(target.full_ref(), cx),
            RefKind::Local if self.directory.as_ref().is_some_and(|path| path.is_dir()) => self
                .checkout_with(
                    vec![target.name.to_string(), "--".into()],
                    target.name.to_string(),
                    cx,
                ),
            RefKind::Local => {
                let job = self.repository.update(cx, |repository, _| {
                    repository.change_branch(target.name.to_string())
                });
                self.run(async move { job.await? }, cx);
            }
        }
    }

    pub fn checkout_revision(&self, revision: String, cx: &mut App) {
        let label = revision.strip_prefix("refs/tags/").unwrap_or(&revision);
        let is_hash = label.len() == 40 && label.chars().all(|c| c.is_ascii_hexdigit());
        let label = label.chars().take(if is_hash { 7 } else { 80 }).collect();
        self.checkout_with(vec![revision, "--".into()], label, cx);
    }

    /// Runs `git checkout args…`. When local changes are in the way, offers to
    /// take them along.
    fn checkout_with(&self, args: Vec<String>, label: String, cx: &mut App) {
        let Some(directory) = self.directory.clone() else {
            return;
        };
        let actions = self.clone();
        let async_cx = cx.to_async();
        self.run(
            async move {
                let files = match vega_checkout::checkout(&directory, &args).await? {
                    CheckoutOutcome::Done => return Ok(()),
                    CheckoutOutcome::InTheWay(files) => files,
                };
                let message = format!(
                    "Can't check out {label}: your changes in {} would be lost. Smart Checkout \
                     stashes them, checks out and puts them back.",
                    files_label(&files)
                );
                let toast = Self::toast(message).on_click("Smart Checkout", {
                    let actions = actions.clone();
                    move |_, cx| {
                        actions.dismiss(cx);
                        actions.smart_checkout(args.clone(), label.clone(), cx);
                    }
                });
                async_cx.update(|cx| actions.show(toast, cx));
                Ok(())
            },
            cx,
        );
    }

    fn smart_checkout(&self, args: Vec<String>, label: String, cx: &mut App) {
        let Some(directory) = self.directory.clone() else {
            return;
        };
        let actions = self.clone();
        let async_cx = cx.to_async();
        self.run(
            async move {
                let outcome = vega_checkout::smart_checkout(&directory, &args).await?;
                if let SmartCheckoutOutcome::Conflicts(files) = outcome {
                    let toast = Self::toast(format!(
                        "Checked out {label}, but your changes conflict with it in {}. Resolve \
                         them; your changes are also still in the stash “Smart Checkout”.",
                        files_label(&files)
                    ));
                    async_cx.update(|cx| actions.show(toast, cx));
                }
                Ok(())
            },
            cx,
        );
    }

    /// Pulls the current branch. Another one is brought up to date with its
    /// upstream, fast-forward only (git refuses when the two have diverged).
    pub fn update(&self, target: &GitRef, window: &mut Window, cx: &mut App) {
        if target.is_current {
            window.dispatch_action(git::Pull.boxed_clone(), cx);
        } else if let Some(args) = target
            .upstream
            .as_ref()
            .and_then(|upstream| update_args(&target.name, upstream))
        {
            self.run_git(args, cx);
        }
    }

    pub fn merge_into_current(&self, name: &str, cx: &mut App) {
        self.run_git(vec!["merge".into(), name.to_string()], cx);
    }

    pub fn rebase_current_onto(&self, name: &str, cx: &mut App) {
        self.run_git(vec!["rebase".into(), name.to_string()], cx);
    }

    /// Opens a tab with what changes when going from `old` to `new`.
    pub fn compare(&self, old: Side, new: Side, window: &mut Window, cx: &mut App) {
        let opened = vega_compare::open(
            old,
            new,
            self.repository.clone(),
            self.workspace.clone(),
            window,
            cx,
        );
        self.run(opened, cx);
    }

    pub fn compare_with_current(&self, target: &GitRef, window: &mut Window, cx: &mut App) {
        let current = Side {
            revision: "HEAD".to_string(),
            label: self.current_label(cx),
        };
        self.compare(current, target.side(), window, cx);
    }

    /// The current branch, or `HEAD` when none is checked out.
    pub fn current_label(&self, cx: &App) -> SharedString {
        self.repository
            .read(cx)
            .branch
            .as_ref()
            .map_or_else(|| "HEAD".into(), |branch| branch.name().to_string().into())
    }

    /// Asks before a tag is deleted. Git itself refuses to delete a branch
    /// whose commits would be lost.
    pub fn delete(&self, target: &GitRef, window: &mut Window, cx: &mut App) {
        let name = target.name.to_string();
        match target.kind {
            RefKind::Remote => {}
            RefKind::Local => {
                let job = self.repository.update(cx, |repository, _| {
                    repository.delete_branch(false, name, false)
                });
                self.run(async move { job.await? }, cx);
            }
            RefKind::Tag => {
                let actions = self.clone();
                self.confirm(
                    format!("Delete the tag “{name}”?"),
                    "It is deleted here, not on the server.",
                    "Delete",
                    window,
                    cx,
                    move |cx| {
                        actions.run_git(vec!["tag".into(), "--delete".into(), name], cx);
                    },
                );
            }
        }
    }

    /// Asks for a name, then creates the branch from `base` (or the current
    /// commit) and checks it out. `label` is `base` as people read it.
    pub fn new_branch(
        &self,
        base: Option<String>,
        label: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let actions = self.clone();
        let title = match label {
            Some(label) => format!("New Branch from {label}"),
            None => "New Branch".to_string(),
        };
        self.ask(
            title,
            "Branch name",
            "",
            branch_name_problem,
            window,
            cx,
            move |name, cx| {
                let job = actions
                    .repository
                    .update(cx, |repository, _| repository.create_branch(name, base));
                actions.run(async move { job.await? }, cx);
            },
        );
    }

    pub fn rename(&self, old: String, window: &mut Window, cx: &mut App) {
        let actions = self.clone();
        let title = format!("Rename {old}");
        let initial = old.clone();
        self.ask(
            title,
            "New name",
            &initial,
            branch_name_problem,
            window,
            cx,
            move |name, cx| {
                if name == old {
                    return;
                }
                let job = actions
                    .repository
                    .update(cx, |repository, _| repository.rename_branch(old, name));
                actions.run(async move { job.await? }, cx);
            },
        );
    }

    pub fn ask_revision(&self, window: &mut Window, cx: &mut App) {
        let actions = self.clone();
        self.ask(
            "Checkout Tag or Revision".to_string(),
            "Tag, branch or commit",
            "",
            revision_problem,
            window,
            cx,
            move |revision, cx| actions.checkout_revision(revision, cx),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn ask(
        &self,
        title: String,
        label: &'static str,
        initial: &str,
        validate: fn(&str) -> Option<&'static str>,
        window: &mut Window,
        cx: &mut App,
        on_confirm: impl FnOnce(String, &mut App) + 'static,
    ) {
        let initial = initial.to_string();
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, move |window, cx| {
                    NameModal::with_validator(
                        title,
                        label,
                        &initial,
                        validate,
                        move |name, _, cx| on_confirm(name, cx),
                        window,
                        cx,
                    )
                });
            })
            .ok();
    }

    pub(crate) fn confirm(
        &self,
        question: String,
        detail: &str,
        yes: &str,
        window: &mut Window,
        cx: &mut App,
        on_yes: impl FnOnce(&mut App) + 'static,
    ) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &question,
            Some(detail),
            &[yes, "Cancel"],
            cx,
        );
        cx.spawn(async move |cx| {
            if answer.await == Ok(0) {
                cx.update(on_yes);
            }
        })
        .detach();
    }

    pub(crate) fn cherry_pick(&self, sha: String, cx: &mut App) {
        self.pick(Pick::CherryPick, sha, cx);
    }

    pub(crate) fn revert(&self, sha: String, cx: &mut App) {
        self.pick(Pick::Revert, sha, cx);
    }

    fn pick(&self, pick: Pick, sha: String, cx: &mut App) {
        let Some(directory) = self.directory.clone() else {
            return;
        };
        let actions = self.clone();
        self.run(
            {
                let cx = cx.to_async();
                async move {
                    let outcome = vega_git_commands::pick(&directory, pick, &sha).await?;
                    let toast = match outcome {
                        PickOutcome::Done => return Ok(()),
                        PickOutcome::NothingToDo => Self::toast(
                            match pick {
                                Pick::CherryPick => "The branch already has these changes",
                                Pick::Revert => "The branch no longer has these changes",
                            }
                            .to_string(),
                        ),
                        PickOutcome::Conflicts(files) => {
                            let actions = actions.clone();
                            Self::toast(conflict_message(pick, &files)).on_click(
                                "Abort",
                                move |_, cx| {
                                    let directory = directory.clone();
                                    actions.dismiss(cx);
                                    actions.run(
                                        async move {
                                            vega_git_commands::abort_pick(&directory, pick).await
                                        },
                                        cx,
                                    );
                                },
                            )
                        }
                    };
                    cx.update(|cx| actions.show(toast, cx));
                    Ok(())
                }
            },
            cx,
        );
    }

    pub(crate) fn dismiss(&self, cx: &mut App) {
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.dismiss_toast(&NotificationId::unique::<GitActionToast>(), cx)
            })
            .ok();
    }

    /// Asks where to save what a commit changed.
    pub(crate) fn create_patch(&self, sha: String, subject: &str, cx: &mut App) {
        let Some(directory) = self.directory.clone() else {
            return;
        };
        let target = cx.prompt_for_new_path(&directory, Some(&patch_name(subject)));
        self.run(
            async move {
                let Some(target) = target.await?? else {
                    return Ok(());
                };
                let patch = vega_git_commands::commit_patch(&directory, &sha, None).await?;
                std::fs::write(&target, patch)?;
                Ok(())
            },
            cx,
        );
    }

    /// Asks, then takes back what a commit did to one file.
    pub(crate) fn revert_file(&self, sha: String, path: String, window: &mut Window, cx: &mut App) {
        let Some(directory) = self.directory.clone() else {
            return;
        };
        let actions = self.clone();
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        let short = sha.get(..7).unwrap_or(&sha);
        self.confirm(
            format!("Revert what commit {short} changed in “{name}”?"),
            "The file on disk is changed; nothing is committed.",
            "Revert",
            window,
            cx,
            move |cx| {
                actions.run(
                    async move { vega_git_commands::revert_file(&directory, &sha, &path).await },
                    cx,
                );
            },
        );
    }

    /// The commands for a branch or tag, as in PhpStorm's branch menu.
    pub fn ref_menu(&self, menu: ContextMenu, target: &GitRef, cx: &App) -> ContextMenu {
        let current_label = self.current_label(cx);
        let name = target.name.clone();
        let entry = |menu: ContextMenu,
                     label: String,
                     run: fn(&GitActions, &GitRef, &mut Window, &mut App)| {
            let (actions, target) = (self.clone(), target.clone());
            menu.entry(label, None, move |window, cx| {
                run(&actions, &target, window, cx)
            })
        };
        let mut menu = menu;
        // Checking out a remote branch or a tag runs git here.
        if !target.is_current && (target.kind == RefKind::Local || self.is_local()) {
            menu = entry(menu, "Checkout".into(), |actions, target, _, cx| {
                actions.checkout(target, cx)
            });
        }
        menu = entry(
            menu,
            format!("New Branch from '{name}'…"),
            |actions, target, window, cx| {
                actions.new_branch(
                    Some(target.name.to_string()),
                    Some(&target.name),
                    window,
                    cx,
                )
            },
        );
        if self.is_local() {
            menu = menu.separator();
            if !target.is_current {
                menu = entry(
                    menu,
                    format!("Compare with '{current_label}'"),
                    |actions, target, window, cx| actions.compare_with_current(target, window, cx),
                );
            }
            menu = entry(
                menu,
                "Show Diff with Working Tree".into(),
                |actions, target, window, cx| {
                    actions.compare(target.side(), Side::working_tree(), window, cx)
                },
            );
            if !target.is_current {
                menu = entry(
                    menu.separator(),
                    format!("Rebase '{current_label}' onto '{name}'"),
                    |actions, target, _, cx| actions.rebase_current_onto(&target.name, cx),
                );
                menu = entry(
                    menu,
                    format!("Merge '{name}' into '{current_label}'"),
                    |actions, target, _, cx| actions.merge_into_current(&target.name, cx),
                );
                if target.can_update() {
                    menu = entry(
                        menu.separator(),
                        "Update".into(),
                        |actions, target, window, cx| actions.update(target, window, cx),
                    );
                }
            }
        }
        if target.is_current {
            menu = menu
                .separator()
                .entry("Update", Some(git::Pull.boxed_clone()), |window, cx| {
                    window.dispatch_action(git::Pull.boxed_clone(), cx)
                })
                .entry("Push…", Some(git::Push.boxed_clone()), |window, cx| {
                    window.dispatch_action(git::Push.boxed_clone(), cx)
                });
        }
        if target.kind == RefKind::Local {
            menu = entry(
                menu.separator(),
                "Rename…".into(),
                |actions, target, window, cx| actions.rename(target.name.to_string(), window, cx),
            );
        }
        if target.can_delete() && (target.kind == RefKind::Local || self.is_local()) {
            if target.kind == RefKind::Tag {
                menu = menu.separator();
            }
            menu = entry(menu, "Delete".into(), |actions, target, window, cx| {
                actions.delete(target, window, cx)
            });
        }
        menu
    }
}

impl GitRef {
    fn side(&self) -> Side {
        Side {
            revision: self.full_ref(),
            label: self.name.clone(),
        }
    }
}

fn conflict_message(pick: Pick, files: &[String]) -> String {
    let action = match pick {
        Pick::CherryPick => "Cherry-pick",
        Pick::Revert => "Revert",
    };
    let files = files_label(files);
    format!("{action} stopped at conflicts in {files}. Resolve them, then commit.")
}

fn files_label(files: &[String]) -> String {
    match files {
        [file] => file.clone(),
        files => format!("{} files", files.len()),
    }
}

/// `Fix the login` becomes `Fix_the_login.patch`, as in PhpStorm.
fn patch_name(subject: &str) -> String {
    let words: Vec<&str> = subject
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let name: String = words.join("_").chars().take(60).collect();
    let name = name.trim_end_matches('_');
    format!("{}.patch", if name.is_empty() { "commit" } else { name })
}

/// `git fetch origin dev:dev` for local branch `dev` tracking `origin/dev`:
/// fetches and fast-forwards a branch that isn't checked out.
fn update_args(name: &str, upstream: &str) -> Option<Vec<String>> {
    let (remote, branch) = upstream.split_once('/')?;
    if remote.is_empty() || branch.is_empty() {
        return None;
    }
    Some(vec![
        "fetch".into(),
        remote.into(),
        format!("{branch}:{name}"),
    ])
}

/// Why `name` can't be a git branch name, if it can't (a short version of
/// `git check-ref-format`).
fn branch_name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("Enter a name");
    }
    let bad = name
        .chars()
        .any(|c| c.is_whitespace() || "~^:?*[\\".contains(c))
        || name.contains("..")
        || name.contains("@{")
        || name.starts_with(['-', '/', '.'])
        || name.ends_with(['/', '.'])
        || name.ends_with(".lock");
    bad.then_some("Not a valid branch name")
}

fn revision_problem(revision: &str) -> Option<&'static str> {
    if revision.is_empty() {
        Some("Enter a tag, branch or commit")
    } else if revision.chars().any(char::is_whitespace) || revision.starts_with('-') {
        Some("Not a valid revision")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_another_branch_by_fast_forward_fetch() {
        assert_eq!(
            update_args("main", "origin/main"),
            Some(vec!["fetch".into(), "origin".into(), "main:main".into()])
        );
        assert_eq!(
            update_args("fb", "origin/feature/fb"),
            Some(vec![
                "fetch".into(),
                "origin".into(),
                "feature/fb:fb".into()
            ])
        );
        assert_eq!(update_args("main", "main"), None);
    }

    #[test]
    fn uses_full_refs_so_a_tag_cannot_shadow_a_branch() {
        let branch = |name: &'static str, kind| GitRef {
            name: name.into(),
            kind,
            is_current: false,
            upstream: None,
        };
        assert_eq!(branch("dev", RefKind::Local).full_ref(), "refs/heads/dev");
        assert_eq!(
            branch("origin/dev", RefKind::Remote).full_ref(),
            "refs/remotes/origin/dev"
        );
        assert_eq!(GitRef::tag("v1".into()).full_ref(), "refs/tags/v1");
    }

    #[test]
    fn checks_branch_names_like_git() {
        assert_eq!(branch_name_problem("feature/login"), None);
        assert!(branch_name_problem("").is_some());
        assert!(branch_name_problem("has space").is_some());
        assert!(branch_name_problem("a..b").is_some());
        assert!(branch_name_problem("-x").is_some());
        assert!(branch_name_problem("x.lock").is_some());
        assert!(branch_name_problem("x/").is_some());
        assert_eq!(revision_problem("v6.0.2"), None);
        assert!(revision_problem("a b").is_some());
    }

    #[test]
    fn names_patches_after_the_commit() {
        assert_eq!(patch_name("Fix the login!"), "Fix_the_login.patch");
        assert_eq!(patch_name("../../x"), "x.patch");
        assert_eq!(patch_name("…"), "commit.patch");
        assert!(patch_name(&"word ".repeat(50)).len() <= 66);
    }
}
