//! VEGA: the Git Log's commands that change commits or move the branch. Each
//! asks first; a rewrite can be undone from the message that follows it.

use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use gpui::{App, Window};

use crate::git_panel::GitPanel;
use crate::vega_git_actions::GitActions;
use crate::vega_git_commands::{self, UnpushedCommit};
use crate::vega_rewrite::{self, Rewritten, Step};
use crate::vega_rewrite_dialogs::{MessageModal, RebaseModal, ResetModal};

const LISTED: usize = 10;

impl GitActions {
    /// Runs a rewrite, then says what was done, with a way back.
    fn rewrite_commits(
        &self,
        task: impl Future<Output = Result<Rewritten>> + 'static,
        done: String,
        cx: &mut App,
    ) {
        let Some(directory) = self.directory().cloned() else {
            return;
        };
        let actions = self.clone();
        let async_cx = cx.to_async();
        self.run(
            async move {
                let rewritten = task.await?;
                if rewritten.old == rewritten.new {
                    return Ok(());
                }
                let toast = {
                    let actions = actions.clone();
                    Self::toast(done).on_click("Undo", move |_, cx| {
                        actions.dismiss(cx);
                        actions.undo_rewrite(directory.clone(), rewritten.clone(), cx);
                    })
                };
                async_cx.update(|cx| actions.show(toast, cx));
                Ok(())
            },
            cx,
        );
    }

    fn undo_rewrite(&self, directory: Arc<Path>, rewritten: Rewritten, cx: &mut App) {
        self.run(
            async move {
                vega_rewrite::move_branch(&directory, &rewritten.new, &rewritten.old, "undo").await
            },
            cx,
        );
    }

    fn rewrite_steps(&self, steps: Vec<Step>, reason: &'static str, done: String, cx: &mut App) {
        if let Some(directory) = self.directory().cloned() {
            self.rewrite_commits(
                async move { vega_rewrite::rewrite(&directory, &steps, reason).await },
                done,
                cx,
            );
        }
    }

    pub(crate) fn reset_to(&self, sha: String, subject: &str, window: &mut Window, cx: &mut App) {
        let Some(directory) = self.directory().cloned() else {
            return;
        };
        let actions = self.clone();
        let question = format!(
            "{} → {} “{}”",
            self.current_label(cx),
            short(&sha),
            util::truncate_and_trailoff(subject, 50)
        );
        self.workspace()
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, |_, cx| {
                    ResetModal::new(
                        question,
                        move |mode, cx| {
                            actions.run(
                                async move { vega_rewrite::reset(&directory, mode, &sha).await },
                                cx,
                            )
                        },
                        cx,
                    )
                })
            })
            .ok();
    }

    /// Takes the last commit back; its changes and message stay in the Commit
    /// window.
    pub(crate) fn undo_commit(&self, commit: &UnpushedCommit, window: &mut Window, cx: &mut App) {
        let Some(directory) = self.directory().cloned() else {
            return;
        };
        let answer = window.prompt(
            gpui::PromptLevel::Info,
            &format!("Undo the commit “{}”?", commit.subject()),
            Some(
                "Its changes stay in the files, staged, and its message goes to the Commit window.",
            ),
            &["Undo Commit", "Cancel"],
            cx,
        );
        let actions = self.clone();
        let sha = commit.sha.clone();
        window
            .spawn(cx, async move |cx| {
                if answer.await != Ok(0) {
                    return;
                }
                let head = vega_git_commands::run_text(&directory, &["rev-parse", "HEAD"]).await;
                cx.update(|window, cx| {
                    if !head.is_ok_and(|head| head.trim() == sha) {
                        let message = "The branch has changed in the meantime; try again";
                        actions.show(Self::toast(message.to_string()), cx);
                        return;
                    }
                    actions.with_panel(window, cx, |panel, repository, window, cx| {
                        panel.vega_undo_commit(repository, window, cx)
                    });
                })
                .ok();
            })
            .detach();
    }

    fn with_panel(
        &self,
        window: &mut Window,
        cx: &mut App,
        run: impl FnOnce(
            &mut GitPanel,
            &gpui::Entity<project::git_store::Repository>,
            &mut Window,
            &mut gpui::Context<GitPanel>,
        ),
    ) {
        let panel = self
            .workspace()
            .update(cx, |workspace, cx| {
                workspace.focus_panel::<GitPanel>(window, cx)
            })
            .ok()
            .flatten();
        if let Some(panel) = panel {
            panel.update(cx, |panel, cx| run(panel, self.repository(), window, cx));
        }
    }

    pub(crate) fn squash_into(&self, commit: UnpushedCommit, window: &mut Window, cx: &mut App) {
        self.with_panel(window, cx, |panel, repository, window, cx| {
            panel.vega_squash_into(repository, commit, window, cx)
        });
    }

    pub(crate) fn push_up_to(&self, sha: String, window: &mut Window, cx: &mut App) {
        self.with_panel(window, cx, |panel, repository, window, cx| {
            panel.vega_push_up_to(repository, sha, window, cx)
        });
    }

    fn ask_message(
        &self,
        title: String,
        button: &'static str,
        message: String,
        window: &mut Window,
        cx: &mut App,
        on_confirm: impl FnOnce(String, &mut App) + 'static,
    ) {
        self.workspace()
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, |window, cx| {
                    MessageModal::new(title, button, &message, on_confirm, window, cx)
                })
            })
            .ok();
    }

    /// `commits` are the rewritable ones from the last commit down to the one
    /// whose message is edited.
    pub(crate) fn edit_message(
        &self,
        commits: Vec<UnpushedCommit>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(commit) = commits.last().cloned() else {
            return;
        };
        let actions = self.clone();
        self.ask_message(
            format!("Edit the Message of {}", short(&commit.sha)),
            "Save",
            commit.message.clone(),
            window,
            cx,
            move |message, cx| {
                let steps = vega_rewrite::reword_steps(&commits, &commit.sha, &message);
                actions.rewrite_steps(steps, "edit message", "Changed the message".into(), cx);
            },
        );
    }

    /// Adds the staged changes, or else all of them, to a commit.
    pub(crate) fn fixup(&self, commit: UnpushedCommit, window: &mut Window, cx: &mut App) {
        let Some(directory) = self.directory().cloned() else {
            return;
        };
        let actions = self.clone();
        window
            .spawn(cx, async move |cx| {
                let files = vega_rewrite::fixup_files(&directory).await;
                cx.update(|window, cx| {
                    let files = match files {
                        Ok(files) if files.is_empty() => {
                            let message = "There are no changes to add to the commit";
                            return actions.show(Self::toast(message.to_string()), cx);
                        }
                        Ok(files) => files,
                        Err(error) => return actions.show(Self::toast(format!("{error:#}")), cx),
                    };
                    let subject = commit.subject().to_string();
                    let this = actions.clone();
                    actions.confirm(
                        format!("Add these changes to “{subject}”?"),
                        &listed(&files),
                        "Fixup",
                        window,
                        cx,
                        move |cx| {
                            this.rewrite_commits(
                                async move { vega_rewrite::fixup(&directory, &commit.sha).await },
                                format!("Added the changes to “{subject}”"),
                                cx,
                            )
                        },
                    );
                })
                .ok();
            })
            .detach();
    }

    /// `commits` are the rewritable ones, newest first; `shas` some of them.
    pub(crate) fn squash_commits(
        &self,
        commits: Vec<UnpushedCommit>,
        shas: Vec<String>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let actions = self.clone();
        let count = shas.len();
        self.ask_message(
            format!("Squash {count} Commits"),
            "Squash",
            joined_message(&commits, &shas),
            window,
            cx,
            move |message, cx| {
                let steps = vega_rewrite::squash_steps(&commits, &shas, &message);
                actions.rewrite_steps(steps, "squash", format!("Squashed {count} commits"), cx);
            },
        );
    }

    pub(crate) fn drop_commits(
        &self,
        commits: Vec<UnpushedCommit>,
        shas: Vec<String>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let subjects: Vec<String> = commits
            .iter()
            .filter(|commit| shas.contains(&commit.sha))
            .map(|commit| format!("{} {}", short(&commit.sha), commit.subject()))
            .collect();
        let count = match subjects.len() {
            1 => "commit".to_string(),
            count => format!("{count} commits"),
        };
        let actions = self.clone();
        self.confirm(
            format!(
                "Drop {}?",
                if subjects.len() == 1 {
                    "this commit".into()
                } else {
                    format!("these {count}")
                }
            ),
            &format!(
                "{}\n\nTheir changes are removed from the branch and the files.",
                listed(&subjects)
            ),
            "Drop",
            window,
            cx,
            move |cx| {
                let steps = vega_rewrite::drop_steps(&commits, &shas);
                actions.rewrite_steps(steps, "drop", format!("Dropped {count}"), cx);
            },
        );
    }

    /// `commits` are the rewritable ones from the last commit down to the one
    /// the rebase starts at.
    pub(crate) fn interactive_rebase(
        &self,
        commits: Vec<UnpushedCommit>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let actions = self.clone();
        let title = format!("Rebase the Commits of {}", self.current_label(cx));
        self.workspace()
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, |_, cx| {
                    RebaseModal::new(
                        title,
                        &commits,
                        move |steps, cx| {
                            actions.rewrite_steps(steps, "rebase", "Rebased the commits".into(), cx)
                        },
                        cx,
                    )
                })
            })
            .ok();
    }
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn listed(lines: &[String]) -> String {
    let mut text = lines
        .iter()
        .take(LISTED)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    if lines.len() > LISTED {
        text.push_str(&format!("\n…and {} more", lines.len() - LISTED));
    }
    text
}

/// The messages of the squashed commits, oldest first.
fn joined_message(commits: &[UnpushedCommit], shas: &[String]) -> String {
    let messages: Vec<&str> = commits
        .iter()
        .rev()
        .filter(|commit| shas.contains(&commit.sha))
        .map(|commit| commit.message.as_str())
        .collect();
    messages.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_messages_from_the_oldest_on() {
        let commit = |sha: &str| UnpushedCommit {
            sha: sha.into(),
            message: format!("message {sha}"),
        };
        let commits = [commit("c"), commit("b"), commit("a")];
        let shas = ["c".to_string(), "a".to_string()];
        assert_eq!(joined_message(&commits, &shas), "message a\n\nmessage c");
    }

    #[test]
    fn long_lists_are_cut() {
        let lines = vec!["x".to_string(); 12];
        assert!(listed(&lines).ends_with("x\n…and 2 more"));
        assert_eq!(listed(&lines[..2]), "x\nx");
    }
}
