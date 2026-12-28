//! VEGA: the commands on a commit in the Git Log, as in PhpStorm's menu.

use git::repository::Branch;
use ui::ContextMenuEntry;

use super::*;
use crate::create_tag_at_commit;
use crate::vega_compare::Side;
use crate::vega_git_actions::{GitActions, GitRef};
use crate::vega_git_commands::{self, UnpushedCommit};
use crate::vega_rewrite::MAX_COMMITS;

impl GitGraph {
    fn vega_actions(&self, cx: &App) -> Option<GitActions> {
        let repository = self.get_repository(cx)?;
        Some(GitActions::new(self.workspace.clone(), repository, cx))
    }

    pub(super) fn vega_is_local(&self, cx: &App) -> bool {
        self.vega_actions(cx)
            .is_some_and(|actions| actions.is_local())
    }

    /// Git can't cherry-pick or revert a merge without being told which side
    /// to keep.
    fn vega_is_merge(&self, ix: usize) -> bool {
        self.graph_data
            .commits
            .get(ix)
            .is_some_and(|commit| commit.data.parents.len() > 1)
    }

    fn vega_is_in_current_branch(&self, sha: Oid, cx: &App) -> bool {
        self.get_repository(cx).is_some_and(|repository| {
            repository
                .read(cx)
                .get_graph_data(LogSource::Branch("HEAD".into()), self.log_order)
                .is_some_and(|head| head.commit_oid_to_index.contains_key(&sha))
        })
    }

    pub(super) fn vega_can_cherry_pick(&self, cx: &App) -> bool {
        self.selected_entry_idx
            .and_then(|ix| Some((ix, self.graph_data.commits.get(ix)?.data.sha)))
            .is_some_and(|(ix, sha)| {
                !self.vega_is_merge(ix) && !self.vega_is_in_current_branch(sha, cx)
            })
    }

    pub(super) fn vega_cherry_pick_selected(&mut self, cx: &mut Context<Self>) {
        if let (Some(sha), Some(actions)) = (self.selected_commit_sha, self.vega_actions(cx)) {
            actions.cherry_pick(sha.to_string(), cx);
        }
    }

    pub(super) fn vega_revert_selected_file(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let (Some(sha), Some(file), Some(actions)) = (
            self.selected_commit_sha,
            self.vega_selected_file(cx),
            self.vega_actions(cx),
        ) {
            let path = file.repo_path.as_unix_str().to_string();
            actions.revert_file(sha.to_string(), path, window, cx);
        }
    }

    /// The name of the site and the address of the commit there.
    fn vega_commit_link(&self, sha: Oid, cx: &mut App) -> Option<(String, String)> {
        let remote_url = self.get_repository(cx)?.read(cx).default_remote_url()?;
        let registry = GitHostingProviderRegistry::default_global(cx);
        let (provider, remote) = parse_git_remote_url(registry, &remote_url)?;
        let url = provider.build_commit_permalink(
            &remote,
            BuildCommitPermalinkParams {
                sha: &sha.to_string(),
            },
        );
        Some((provider.name(), url.to_string()))
    }

    /// Opens the menu of the selected commits, or of the one at `ix`. Which
    /// commits can still be changed is asked from Git first.
    pub(super) fn vega_show_commit_menu(
        &mut self,
        ix: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(commit), Some(actions)) =
            (self.graph_data.commits.get(ix), self.vega_actions(cx))
        else {
            return;
        };
        let sha = commit.data.sha;
        let Some(directory) = actions.directory().cloned() else {
            self.vega_build_commit_menu(ix, Vec::new(), position, window, cx);
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let commits = vega_git_commands::unpushed_commits(&directory, MAX_COMMITS)
                .await
                .log_err()
                .unwrap_or_default();
            this.update_in(cx, |this, window, cx| {
                let selected = this.vega_selected_commits();
                if selected.len() > 1 && selected.contains(&sha) {
                    this.vega_build_commits_menu(selected, commits, position, window, cx);
                    return;
                }
                // The log can have been read again in the meantime.
                let ix = this
                    .graph_data
                    .commits
                    .iter()
                    .position(|commit| commit.data.sha == sha);
                if let Some(ix) = ix {
                    this.vega_build_commit_menu(ix, commits, position, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The menu of several selected commits.
    fn vega_build_commits_menu(
        &mut self,
        selected: Vec<Oid>,
        commits: Vec<UnpushedCommit>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(actions) = self.vega_actions(cx) else {
            return;
        };
        let shas: Vec<String> = selected.iter().map(|sha| sha.to_string()).collect();
        let commits = commits_down_to(&commits, &shas);
        let can_change = commits.is_some();
        let commits = commits.unwrap_or_default();
        let menu = ContextMenu::build(window, cx, move |menu, _, _| {
            let entry = |label: &'static str, run: ChangeCommits| {
                let (actions, commits, shas) = (actions.clone(), commits.clone(), shas.clone());
                ContextMenuEntry::new(label)
                    .disabled(!can_change)
                    .handler(move |window, cx| {
                        run(&actions, commits.clone(), shas.clone(), window, cx)
                    })
            };
            let copied = shas.join("\n");
            menu.entry("Copy Revision Numbers", None, move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))
            })
            .separator()
            .item(entry("Squash Commits…", GitActions::squash_commits))
            .item(entry("Drop Commits…", GitActions::drop_commits))
            .when(!can_change, |menu| {
                menu.separator()
                    .label("Pushed commits and merges can't be changed")
            })
        });
        self.set_context_menu(menu, position, None, window, cx);
    }

    /// `commits` are the ones that can be changed, newest first.
    fn vega_build_commit_menu(
        &mut self,
        ix: usize,
        commits: Vec<UnpushedCommit>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(commit), Some(repository), Some(actions)) = (
            self.graph_data.commits.get(ix),
            self.get_repository(cx),
            self.vega_actions(cx),
        ) else {
            return;
        };
        let sha = commit.data.sha;
        let short = sha.display_short();
        let commits = commits_down_to(&commits, &[sha.to_string()]).unwrap_or_default();
        let is_last = commits.len() == 1;
        let in_branch = self.vega_is_in_current_branch(sha, cx) || !commits.is_empty();
        let parents: Vec<Oid> = commit.data.parents.iter().copied().collect();
        // A child is always above its parents.
        let children: Vec<Oid> = self
            .graph_data
            .commits
            .iter()
            .take(ix)
            .filter(|child| child.data.parents.contains(&sha))
            .map(|child| child.data.sha)
            .collect();
        let tags = commit.data.tag_names();
        let tags: Vec<SharedString> = tags.iter().map(|tag| tag.to_string().into()).collect();
        let branches = local_branches_at(&commit.data.ref_names, &repository.read(cx).branch_list);
        let subject = match repository.update(cx, |repository, cx| {
            match repository.fetch_commit_data(sha, false, cx) {
                CommitDataState::Loaded(data) => Some(data.subject.clone()),
                CommitDataState::Loading(_) => None,
            }
        }) {
            Some(subject) => subject,
            None => short.clone().into(),
        };
        let subjects = |shas: Vec<Oid>, cx: &mut Context<Self>| -> Vec<(Oid, SharedString)> {
            repository.update(cx, |repository, cx| {
                shas.into_iter()
                    .map(|sha| {
                        let label = match repository.fetch_commit_data(sha, false, cx) {
                            CommitDataState::Loaded(data) => {
                                format!("{} {}", sha.display_short(), data.subject)
                            }
                            CommitDataState::Loading(_) => sha.display_short(),
                        };
                        (sha, util::truncate_and_trailoff(&label, 60).into())
                    })
                    .collect()
            })
        };
        let parents = subjects(parents, cx);
        let children = subjects(children, cx);
        let is_merge = self.vega_is_merge(ix);
        let can_cherry_pick = !is_merge && !self.vega_is_in_current_branch(sha, cx);
        let link = self.vega_commit_link(sha, cx);
        let git_tasks = git_context_menu_tasks(
            git_task_context(&Some(repository.downgrade()), sha, None, cx),
            &self.workspace,
            cx,
        );
        let graph = cx.weak_entity();
        let workspace = self.workspace.clone();
        let focus_handle = self.focus_handle.clone();

        let menu = ContextMenu::build(window, cx, move |menu, _, _| {
            let is_local = actions.is_local();
            let sha_text = sha.to_string();
            let entry = |label: String, run: fn(&GitActions, String, &mut App)| {
                let (actions, sha) = (actions.clone(), sha_text.clone());
                ContextMenuEntry::new(label).handler(move |_, cx| run(&actions, sha.clone(), cx))
            };
            let mut menu = menu.context(focus_handle).entry(
                "Copy Revision Number",
                Some(CopyCommitSha.boxed_clone()),
                {
                    let sha = sha_text.clone();
                    move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(sha.clone()))
                },
            );
            for tag in tags {
                menu = menu.entry(format!("Copy Tag '{tag}'"), None, move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(tag.to_string()))
                });
            }
            if is_local {
                let patch = {
                    let (actions, sha) = (actions.clone(), sha_text.clone());
                    let subject = subject.clone();
                    move |_: &mut Window, cx: &mut App| {
                        actions.create_patch(sha.clone(), &subject, cx)
                    }
                };
                menu = menu
                    .entry("Create Patch…", None, patch)
                    .item(
                        entry("Cherry-Pick".into(), |actions, sha, cx| {
                            actions.cherry_pick(sha, cx)
                        })
                        .disabled(!can_cherry_pick),
                    )
                    .separator();

                let revision = entry(
                    if branches.is_empty() {
                        format!("Checkout Revision '{short}'")
                    } else {
                        format!("Revision '{short}'")
                    },
                    |actions, sha, cx| actions.checkout_revision(sha, cx),
                );
                menu = if branches.is_empty() {
                    menu.item(revision)
                } else {
                    let actions = actions.clone();
                    let (short, sha) = (short.clone(), sha_text.clone());
                    menu.submenu("Checkout", move |mut menu, _, _| {
                        for branch in branches.clone() {
                            let actions = actions.clone();
                            menu = menu.item(
                                ContextMenuEntry::new(format!("'{}'", branch.name))
                                    .disabled(branch.is_current)
                                    .handler(move |_, cx| actions.checkout(&branch, cx)),
                            );
                        }
                        let (actions, sha) = (actions.clone(), sha.clone());
                        menu.entry(format!("Revision '{short}'"), None, move |_, cx| {
                            actions.checkout_revision(sha.clone(), cx)
                        })
                    })
                };
                let compare = {
                    let actions = actions.clone();
                    let old = Side {
                        revision: sha_text.clone(),
                        label: short.clone().into(),
                    };
                    move |window: &mut Window, cx: &mut App| {
                        actions.compare(old.clone(), Side::working_tree(), window, cx)
                    }
                };
                let reset = {
                    let (actions, sha) = (actions.clone(), sha_text.clone());
                    move |window: &mut Window, cx: &mut App| {
                        actions.reset_to(sha.clone(), &subject, window, cx)
                    }
                };
                let push = {
                    let (actions, sha) = (actions.clone(), sha_text.clone());
                    move |window: &mut Window, cx: &mut App| {
                        actions.push_up_to(sha.clone(), window, cx)
                    }
                };
                // These need the commits from the last one down to this one.
                let change = |label: &'static str, run: ChangeCommits| {
                    let (actions, commits) = (actions.clone(), commits.clone());
                    let shas = vec![sha_text.clone()];
                    ContextMenuEntry::new(label)
                        .disabled(commits.is_empty())
                        .handler(move |window, cx| {
                            run(&actions, commits.clone(), shas.clone(), window, cx)
                        })
                };
                menu = menu
                    .entry("Compare with Working Tree", None, compare)
                    .separator()
                    .entry("Reset Current Branch to Here…", None, reset)
                    .item(
                        entry("Revert Commit".into(), |actions, sha, cx| {
                            actions.revert(sha, cx)
                        })
                        .disabled(is_merge),
                    )
                    .item(
                        change("Undo Commit…", |actions, commits, _, window, cx| {
                            if let Some(commit) = commits.first() {
                                actions.undo_commit(commit, window, cx)
                            }
                        })
                        .disabled(!is_last),
                    )
                    .separator()
                    .item(change(
                        "Edit Commit Message…",
                        |actions, commits, _, window, cx| actions.edit_message(commits, window, cx),
                    ))
                    .item(change("Fixup…", |actions, mut commits, _, window, cx| {
                        if let Some(commit) = commits.pop() {
                            actions.fixup(commit, window, cx)
                        }
                    }))
                    .item(change(
                        "Squash Into…",
                        |actions, mut commits, _, window, cx| {
                            if let Some(commit) = commits.pop() {
                                actions.squash_into(commit, window, cx)
                            }
                        },
                    ))
                    .item(change("Drop Commit…", GitActions::drop_commits))
                    .item(change(
                        "Interactive Rebase from Here…",
                        |actions, commits, _, window, cx| {
                            actions.interactive_rebase(commits, window, cx)
                        },
                    ))
                    .separator()
                    .item(
                        ContextMenuEntry::new("Push All up to Here…")
                            .disabled(!in_branch)
                            .handler(push),
                    );
            }

            let new_branch = {
                let (actions, sha, short) = (actions.clone(), sha_text, short);
                move |window: &mut Window, cx: &mut App| {
                    actions.new_branch(Some(sha.clone()), Some(&short), window, cx)
                }
            };
            let new_tag = {
                let (workspace, repository) = (workspace.clone(), repository.clone());
                move |window: &mut Window, cx: &mut App| {
                    workspace
                        .update(cx, |workspace, cx| {
                            create_tag_at_commit(
                                sha,
                                false,
                                repository.clone(),
                                workspace,
                                window,
                                cx,
                            )
                        })
                        .ok();
                }
            };
            menu = menu
                .separator()
                .entry("New Branch…", None, new_branch)
                .entry("New Tag…", None, new_tag)
                .separator();
            menu = go_to(menu, "Go to Child Commit", children, &graph);
            menu = go_to(menu, "Go to Parent Commit", parents, &graph);
            if let Some((site, url)) = link {
                menu = menu
                    .separator()
                    .entry(format!("Open on {site}"), None, move |_, cx| {
                        cx.open_url(&url)
                    });
            }
            if !git_tasks.is_empty() {
                menu = menu.separator().header("Custom Commands");
            }
            for (source, task) in git_tasks {
                let workspace = workspace.clone();
                let label = task.display_label().to_string();
                menu = menu.entry(label, None, move |window, cx| {
                    workspace
                        .update(cx, |workspace, cx| {
                            workspace.schedule_resolved_task(
                                source.clone(),
                                task.clone(),
                                false,
                                window,
                                cx,
                            )
                        })
                        .ok();
                });
            }
            menu
        });
        self.set_context_menu(menu, position, Some(ix), window, cx);
    }
}

type ChangeCommits = fn(&GitActions, Vec<UnpushedCommit>, Vec<String>, &mut Window, &mut App);

/// The part of `commits` (newest first) that ends at the oldest of `shas`, when
/// all of `shas` are in it.
fn commits_down_to(commits: &[UnpushedCommit], shas: &[String]) -> Option<Vec<UnpushedCommit>> {
    let positions = shas
        .iter()
        .map(|sha| commits.iter().position(|commit| commit.sha == *sha));
    let oldest = positions.collect::<Option<Vec<_>>>()?.into_iter().max()?;
    Some(commits[..=oldest].to_vec())
}

/// The local branches among the names shown at a commit.
fn local_branches_at(ref_names: &[SharedString], branches: &[Branch]) -> Vec<GitRef> {
    let names: Vec<SharedString> = ref_names
        .iter()
        .filter(|name| !name.starts_with("tag: "))
        .filter_map(|name| GitGraph::ref_name_from_decoration(name))
        .collect();
    branches
        .iter()
        .filter(|branch| !branch.is_remote())
        .filter(|branch| names.iter().any(|name| name.as_ref() == branch.name()))
        .map(GitRef::from_branch)
        .collect()
}

fn go_to(
    menu: ContextMenu,
    label: &'static str,
    commits: Vec<(Oid, SharedString)>,
    graph: &WeakEntity<GitGraph>,
) -> ContextMenu {
    let graph = graph.clone();
    match commits.as_slice() {
        [] => menu.item(ContextMenuEntry::new(label).disabled(true)),
        [(sha, _)] => {
            let sha = *sha;
            menu.entry(label, None, move |_, cx| {
                graph
                    .update(cx, |graph, cx| graph.select_commit_by_sha(sha, cx))
                    .ok();
            })
        }
        _ => menu.submenu(label, move |mut menu, _, _| {
            for (sha, label) in commits.clone() {
                let graph = graph.clone();
                menu = menu.entry(label, None, move |_, cx| {
                    graph
                        .update(cx, |graph, cx| graph.select_commit_by_sha(sha, cx))
                        .ok();
                });
            }
            menu
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_commits_down_to_the_oldest_selected() {
        let commits = ["d", "c", "b", "a"].map(|sha| UnpushedCommit {
            sha: sha.into(),
            message: String::new(),
        });
        let down_to = |shas: &[&str]| {
            let shas: Vec<String> = shas.iter().map(|sha| sha.to_string()).collect();
            commits_down_to(&commits, &shas).map(|commits| commits.len())
        };
        assert_eq!(down_to(&["d"]), Some(1));
        assert_eq!(down_to(&["b", "d"]), Some(3));
        assert_eq!(down_to(&["b", "pushed"]), None);
        assert_eq!(down_to(&[]), None);
    }
}
