//! VEGA: PhpStorm's right-click actions in the Commit window (Commit File,
//! Delete, Stash Files, patches), the commit's author, amending an older
//! commit, and staging single lines from the editor.

use std::path::PathBuf;

use super::*;
use crate::vega_git_commands::{self as commands, UnpushedCommit};
use crate::vega_push_dialog::PushModal;
use futures::channel::oneshot;
use project::ProjectItem as _;
use vega_dialog::NameModal;
use zed_actions::deployment;

impl GitPanel {
    /// The repository's folder, when Git can be run in it directly.
    fn vega_local_directory(&self, cx: &App) -> Option<PathBuf> {
        if !self.project.read(cx).is_local() {
            return None;
        }
        let repository = self.active_repository.as_ref()?.read(cx);
        Some(repository.work_directory_abs_path.to_path_buf())
    }

    /// Runs `task` and shows its error as "`action` failed".
    fn vega_run(
        &mut self,
        action: &'static str,
        task: impl Future<Output = anyhow::Result<()>> + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                this.update(cx, |this, cx| this.show_error_toast(action, error, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// Commit File…: ticks only the selected files and goes to the message.
    pub(super) fn vega_commit_file(
        &mut self,
        _: &CommitFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repository) = self.active_repository.clone() else {
            return;
        };
        let selected: Vec<RepoPath> = self
            .effective_status_entries()
            .into_iter()
            .map(|entry| entry.repo_path)
            .collect();
        if selected.is_empty() {
            return;
        }
        let others: Vec<&GitStatusEntry> = self
            .change_entries
            .iter()
            .filter(|entry| !selected.contains(&entry.repo_path) && entry.staging.has_staged())
            .collect();
        // Unticking such a file would lose the choice of its hunks.
        if let Some(partial) = others
            .iter()
            .find(|entry| entry.staging == StageStatus::PartiallyStaged)
        {
            let message = format!(
                "Only a part of {} is staged. Commit or unstage it first.",
                partial.repo_path.as_unix_str()
            );
            self.show_error_toast("commit file", anyhow::anyhow!(message), cx);
            return;
        }
        let others: Vec<RepoPath> = others
            .into_iter()
            .map(|entry| entry.repo_path.clone())
            .collect();
        let unstage = repository.update(cx, |repo, cx| repo.unstage_entries(others, cx));
        let stage = repository.update(cx, |repo, cx| repo.stage_entries(selected, cx));
        self.vega_run(
            "commit file",
            async move {
                unstage.await?;
                stage.await
            },
            cx,
        );
        if self.commit_editor_layout.is_collapsed() {
            self.toggle_commit_editor(&ToggleCommitEditor, window, cx);
        }
        self.commit_editor.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn vega_stash_files(
        &mut self,
        _: &StashFiles,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repository) = self.active_repository.clone() else {
            return;
        };
        let paths: Vec<RepoPath> = self
            .effective_status_entries()
            .into_iter()
            .map(|entry| entry.repo_path)
            .collect();
        if paths.is_empty() {
            return;
        }
        if let Some(directory) = self.vega_local_directory(cx).filter(|path| path.is_dir()) {
            let paths: Vec<String> = paths
                .iter()
                .map(|path| path.as_unix_str().to_string())
                .collect();
            self.vega_run(
                "stash files",
                async move { commands::stash_files(&directory, &paths).await },
                cx,
            );
        } else {
            let stash = repository.update(cx, |repo, cx| repo.stash_entries(paths, None, cx));
            self.vega_run("stash files", stash, cx);
        }
    }

    /// Delete…: moves the selected files to the trash, tracked ones too.
    pub(super) fn vega_delete_files(
        &mut self,
        _: &DeleteFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repository) = self.active_repository.clone() else {
            return;
        };
        let files: Vec<RepoPath> = self
            .effective_status_entries()
            .into_iter()
            .filter(|entry| !entry.status.is_deleted())
            .map(|entry| entry.repo_path)
            .collect();
        if files.is_empty() {
            return;
        }
        let mut detail = files
            .iter()
            .take(5)
            .map(|path| path.as_unix_str())
            .join("\n");
        if files.len() > 5 {
            detail.push_str(&format!("\nand {} more…", files.len() - 5));
        }
        let question = if files.len() == 1 {
            "Move this file to the trash?".to_string()
        } else {
            format!("Move these {} files to the trash?", files.len())
        };
        let answer = prompt(&question, Some(&detail), window, cx);
        let project = self.project.clone();
        cx.spawn(async move |this, cx| {
            match answer.await? {
                TrashCancel::Trash => {}
                TrashCancel::Cancel => return anyhow::Ok(()),
            }
            let tasks: Vec<_> = project.update(cx, |project, cx| {
                files
                    .iter()
                    .filter_map(|path| {
                        let path = repository.read(cx).repo_path_to_project_path(path, cx)?;
                        project.trash_file(path, cx)
                    })
                    .collect()
            });
            for result in futures::future::join_all(tasks).await {
                if let Err(error) = result {
                    this.update(cx, |this, cx| this.show_error_toast("delete", error, cx))?;
                    break;
                }
            }
            Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn vega_selected_paths(&self) -> Vec<String> {
        self.effective_status_entries()
            .into_iter()
            .map(|entry| entry.repo_path.as_unix_str().to_string())
            .collect()
    }

    pub(super) fn vega_copy_as_patch(
        &mut self,
        _: &CopyAsPatch,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = self.vega_selected_paths();
        let Some(directory) = self.vega_local_directory(cx).filter(|_| !paths.is_empty()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let patch = commands::make_patch(&directory, &paths).await;
            this.update(cx, |this, cx| match patch {
                Ok(patch) => cx.write_to_clipboard(ClipboardItem::new_string(
                    String::from_utf8_lossy(&patch).into_owned(),
                )),
                Err(error) => this.show_error_toast("copy as patch", error, cx),
            })
        })
        .detach_and_log_err(cx);
    }

    pub(super) fn vega_create_patch(
        &mut self,
        _: &CreatePatch,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = self.vega_selected_paths();
        let Some(directory) = self.vega_local_directory(cx).filter(|_| !paths.is_empty()) else {
            return;
        };
        let name = match paths.as_slice() {
            // Without the file's own ending: macOS hides `.patch`, so the name
            // would look like the file itself.
            [path] => std::path::Path::new(path)
                .file_stem()
                .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned()),
            _ => "changes".to_string(),
        };
        let target = cx.prompt_for_new_path(&directory, Some(&format!("{name}.patch")));
        let fs = self.project.read(cx).fs().clone();
        self.vega_run(
            "create patch",
            async move {
                // Made after the question, so it has what is on disk by then.
                let Some(target) = target.await?? else {
                    return Ok(());
                };
                let patch = commands::make_patch(&directory, &paths).await?;
                fs.write(&target, &patch).await
            },
            cx,
        );
    }

    pub(super) fn vega_apply_patch(
        &mut self,
        _: &ApplyPatch,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(directory) = self.vega_local_directory(cx) else {
            return;
        };
        let files = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Apply Patch".into()),
        });
        self.vega_run(
            "apply patch",
            async move {
                let Some(file) = files.await??.and_then(|files| files.into_iter().next()) else {
                    return Ok(());
                };
                commands::apply_patch(&directory, &file).await
            },
            cx,
        );
    }

    pub(super) fn vega_apply_patch_from_clipboard(
        &mut self,
        _: &ApplyPatchFromClipboard,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(directory) = self.vega_local_directory(cx) else {
            return;
        };
        let patch = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        self.vega_run(
            "apply patch",
            async move {
                anyhow::ensure!(!patch.trim().is_empty(), "The clipboard has no text");
                commands::apply_patch_text(&directory, &patch).await
            },
            cx,
        );
    }

    /// Select Opened File: the active editor's file in the list.
    pub(super) fn vega_select_opened_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self
            .workspace
            .upgrade()
            .and_then(|workspace| workspace.read(cx).active_item(cx)?.project_path(cx));
        let Some(path) = path else {
            return;
        };
        if !self.collapsed_sections.is_empty() {
            self.collapsed_sections.clear();
            self.update_visible_entries(window, cx);
        }
        self.clear_marks();
        self.select_entry_by_path(path, window, cx);
        cx.notify();
    }

    pub(super) fn vega_edit_author(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let initial = self
            .vega_author
            .as_ref()
            .map(|(name, email)| format!("{name} <{email}>"))
            .unwrap_or_default();
        let panel = cx.weak_entity();
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, |window, cx| {
                    NameModal::with_validator(
                        "Commit Author",
                        "Name <email>, empty for yourself",
                        &initial,
                        |text| {
                            (!text.is_empty() && parse_author(text).is_none())
                                .then_some("Write it as Name <name@example.com>.")
                        },
                        move |text, _, cx| {
                            panel
                                .update(cx, |panel, cx| {
                                    panel.vega_author = parse_author(&text);
                                    cx.notify();
                                })
                                .ok();
                        },
                        window,
                        cx,
                    )
                })
            })
            .ok();
    }

    /// ⚙ in the amend row: PhpStorm's commit options.
    pub(super) fn vega_show_commit_options(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let directory = self.vega_local_directory(cx);
        let can_set_author = self.vega_amend_target.is_none();
        cx.spawn_in(window, async move |this, cx| {
            let command = match &directory {
                Some(directory) => commands::before_commit_command(directory).await,
                None => None,
            };
            this.update_in(cx, |this, window, cx| {
                let settings = GitPanelSettings::get_global(cx);
                let (reformat, analyze) = (
                    settings.reformat_before_commit,
                    settings.analyze_before_commit,
                );
                let check_todo = SettingsStore::global(cx)
                    .merged_settings()
                    .todo
                    .as_ref()
                    .and_then(|todo| todo.check_before_commit)
                    .unwrap_or(true);
                let (signoff, skip_hooks) = (this.signoff_enabled, this.skip_hooks_enabled);
                let uploads = directory
                    .as_deref()
                    .and_then(|directory| deployment::upload_after_commit(directory, cx));
                let fs = this.project.read(cx).fs().clone();
                let panel = cx.weak_entity();
                let menu = ContextMenu::build(window, cx, move |menu, _, _| {
                    let menu = menu.header("Git").when(can_set_author, |menu| {
                        let panel = panel.clone();
                        menu.entry("Author…", None, move |window, cx| {
                            panel
                                .update(cx, |panel, cx| panel.vega_edit_author(window, cx))
                                .ok();
                        })
                    });
                    let signoff_panel = panel.clone();
                    let hooks_panel = panel.clone();
                    let menu = menu
                        .toggleable_entry(
                            "Sign-off Commit",
                            signoff,
                            IconPosition::End,
                            None,
                            move |_, cx| {
                                signoff_panel
                                    .update(cx, |panel, cx| panel.set_signoff_enabled(!signoff, cx))
                                    .ok();
                            },
                        )
                        .toggleable_entry(
                            "Skip Git Hooks",
                            skip_hooks,
                            IconPosition::End,
                            None,
                            move |_, cx| {
                                hooks_panel
                                    .update(cx, |panel, cx| {
                                        panel.set_skip_hooks_enabled(!skip_hooks, cx)
                                    })
                                    .ok();
                            },
                        )
                        .separator();
                    let reformat_fs = fs.clone();
                    let todo_fs = fs.clone();
                    let menu = menu.header("Commit Checks").toggleable_entry(
                        "Reformat Code",
                        reformat,
                        IconPosition::End,
                        None,
                        move |_, cx| {
                            update_settings_file(reformat_fs.clone(), cx, move |settings, _| {
                                settings
                                    .git_panel
                                    .get_or_insert_default()
                                    .reformat_before_commit = Some(!reformat);
                            })
                        },
                    );
                    let menu = menu.toggleable_entry(
                        "Analyze Code",
                        analyze,
                        IconPosition::End,
                        None,
                        move |_, cx| {
                            update_settings_file(fs.clone(), cx, move |settings, _| {
                                settings
                                    .git_panel
                                    .get_or_insert_default()
                                    .analyze_before_commit = Some(!analyze);
                            })
                        },
                    );
                    let menu = menu.toggleable_entry(
                        "Check TODO",
                        check_todo,
                        IconPosition::End,
                        None,
                        move |_, cx| {
                            update_settings_file(todo_fs.clone(), cx, move |settings, _| {
                                settings.todo.get_or_insert_default().check_before_commit =
                                    Some(!check_todo);
                            })
                        },
                    );
                    let Some(directory) = directory else {
                        return menu;
                    };
                    let upload_directory = directory.clone();
                    let menu = menu.toggleable_entry(
                        "Run Command or Tests…",
                        command.is_some(),
                        IconPosition::End,
                        None,
                        move |window, cx| {
                            panel
                                .update(cx, |panel, cx| {
                                    panel.vega_edit_before_commit(
                                        directory.clone(),
                                        command.as_deref().unwrap_or_default(),
                                        window,
                                        cx,
                                    )
                                })
                                .ok();
                        },
                    );
                    let Some(uploads) = uploads else {
                        return menu;
                    };
                    let label = format!("Upload Files To: {}", uploads.selected_name());
                    menu.separator()
                        .header("After Commit")
                        .submenu(label, move |mut menu, _, _| {
                            let choices = std::iter::once((None, "<None>".to_string())).chain(
                                uploads
                                    .servers
                                    .iter()
                                    .map(|(id, name)| (Some(id.clone()), name.clone())),
                            );
                            for (id, name) in choices {
                                let directory = upload_directory.clone();
                                menu = menu.toggleable_entry(
                                    name,
                                    id == uploads.selected,
                                    IconPosition::End,
                                    None,
                                    move |_, cx| {
                                        deployment::set_upload_after_commit(
                                            &directory,
                                            id.clone(),
                                            cx,
                                        )
                                    },
                                );
                            }
                            menu
                        })
                });
                this.set_context_menu(menu, position, None, window, cx);
            })
        })
        .detach_and_log_err(cx);
    }

    fn vega_edit_before_commit(
        &mut self,
        directory: PathBuf,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = cx.weak_entity();
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, |window, cx| {
                    NameModal::with_validator(
                        "Run Before Each Commit in This Repository",
                        "Command, such as npm test; empty for none",
                        initial,
                        |_| None,
                        move |command, _, cx| {
                            panel
                                .update(cx, |panel, cx| {
                                    panel.vega_run(
                                        "save the command",
                                        async move {
                                            commands::set_before_commit_command(
                                                &directory, &command,
                                            )
                                            .await
                                        },
                                        cx,
                                    )
                                })
                                .ok();
                        },
                        window,
                        cx,
                    )
                })
            })
            .ok();
    }

    /// Problems in the message that Git or other tools would trip over.
    pub(super) fn vega_render_message_warnings(&self, cx: &App) -> Vec<AnyElement> {
        let message = self.commit_editor.read(cx).text(cx);
        let max_length = GitPanelSettings::get_global(cx).commit_body_max_length;
        let mut warnings = Vec::new();
        if misses_blank_line(&message) {
            warnings.push("Leave a blank line below the commit message's title.".to_string());
        }
        if let Some(line) = long_body_line(&message, max_length) {
            warnings.push(format!(
                "Line {line} of the commit message exceeds {max_length} characters."
            ));
        }
        warnings
            .into_iter()
            .map(|warning| {
                h_flex()
                    .px_2()
                    .py_1()
                    .gap_1()
                    .border_t_1()
                    .border_color(cx.theme().status().warning_border)
                    .bg(cx.theme().status().warning_background.opacity(0.5))
                    .child(
                        Icon::new(IconName::Warning)
                            .size(IconSize::XSmall)
                            .color(Color::Warning),
                    )
                    .child(Label::new(warning).size(LabelSize::Small))
                    .into_any_element()
            })
            .collect()
    }

    /// "last commit ▾": the commits that can be amended.
    pub(super) fn vega_show_amend_targets(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(directory) = self.vega_local_directory(cx) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let commits = commands::unpushed_commits(&directory, MAX_AMEND_TARGETS).await;
            this.update_in(cx, |this, window, cx| {
                let commits = match commits {
                    Ok(commits) => commits,
                    Err(error) => return this.show_error_toast("list commits", error, cx),
                };
                let head = this.head_commit(cx).map(|commit| commit.sha.to_string());
                let panel = cx.weak_entity();
                let menu = ContextMenu::build(window, cx, move |menu, _, _| {
                    let last = panel.clone();
                    let mut menu = menu.entry("Last commit", None, move |_, cx| {
                        last.update(cx, |panel, cx| {
                            panel.set_amend_pending(false, cx);
                            panel.toggle_amend_pending(cx);
                        })
                        .ok();
                    });
                    let older: Vec<UnpushedCommit> = commits
                        .into_iter()
                        .filter(|commit| Some(&commit.sha) != head.as_ref())
                        .collect();
                    menu = menu.separator().header("Older, Not Pushed Yet");
                    if older.is_empty() {
                        return menu.label("None");
                    }
                    for commit in older {
                        let panel = panel.clone();
                        let label = util::truncate_and_trailoff(commit.subject(), MAX_COMMIT_LABEL);
                        menu = menu.entry(label, None, move |_, cx| {
                            panel
                                .update(cx, |panel, cx| {
                                    panel.vega_amend_older_commit(commit.clone(), cx)
                                })
                                .ok();
                        });
                    }
                    menu
                });
                this.set_context_menu(menu, position, None, window, cx);
            })
        })
        .detach_and_log_err(cx);
    }

    pub(super) fn vega_amend_older_commit(
        &mut self,
        commit: UnpushedCommit,
        cx: &mut Context<Self>,
    ) {
        // Keeps the message being written, and brings it back afterwards.
        self.set_amend_pending(false, cx);
        self.set_amend_pending(true, cx);
        self.commit_message_buffer(cx)
            .update(cx, |buffer, cx| buffer.set_text(&*commit.message, cx));
        // The author of an older commit stays the same.
        self.vega_author = None;
        self.vega_amend_target = Some(commit);
        self.serialize(cx);
        cx.notify();
    }

    /// The Git Log's commands work on the repository it shows, which is this
    /// window's one except in the History tab of another repository's file.
    fn vega_shows(&mut self, repository: &Entity<Repository>, cx: &mut Context<Self>) -> bool {
        let is_shown = self.active_repository.as_ref() == Some(repository);
        if !is_shown {
            self.show_error_toast(
                "change commits",
                anyhow::anyhow!(
                    "The Commit window shows another repository; choose this one first"
                ),
                cx,
            );
        }
        is_shown
    }

    /// Undo Commit in the Git Log, once confirmed.
    pub(crate) fn vega_undo_commit(
        &mut self,
        repository: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.vega_shows(repository, cx) {
            self.uncommit(window, cx);
        }
    }

    /// Squash Into in the Git Log: the next commit goes into `commit`.
    pub(crate) fn vega_squash_into(
        &mut self,
        repository: &Entity<Repository>,
        commit: UnpushedCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.vega_shows(repository, cx) {
            return;
        }
        let head = self.head_commit(cx).map(|commit| commit.sha.to_string());
        if head.as_ref() == Some(&commit.sha) {
            self.set_amend_pending(false, cx);
            self.toggle_amend_pending(cx);
        } else {
            self.vega_amend_older_commit(commit, cx);
        }
        if self.commit_editor_layout.is_collapsed() {
            self.toggle_commit_editor(&ToggleCommitEditor, window, cx);
        }
        self.commit_editor.focus_handle(cx).focus(window, cx);
    }

    /// Push All up to Here: the unpushed commits from the oldest to `sha`.
    pub(crate) fn vega_push_up_to(
        &mut self,
        repository: &Entity<Repository>,
        sha: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_push_and_pull(cx) || !self.vega_shows(repository, cx) {
            return;
        }
        let (Some(directory), Some(branch)) = (
            self.vega_local_directory(cx),
            repository.read(cx).branch.clone(),
        ) else {
            return;
        };
        let repository = repository.clone();
        cx.spawn_in(window, async move |this, cx| {
            let outgoing = commands::outgoing(&directory, &sha).await?;
            if outgoing.commits.is_empty() {
                this.update(cx, |this, cx| {
                    this.show_error_toast(
                        "push",
                        anyhow::anyhow!("These commits are already pushed"),
                        cx,
                    )
                })?;
                return anyhow::Ok(());
            }
            let answer = this.update_in(cx, |this, window, cx| {
                this.vega_ask_push(branch.name(), outgoing, false, window, cx)
            })?;
            let Ok(tags) = answer.await else {
                return Ok(());
            };
            if !this.update(cx, |this, cx| {
                this.start_remote_operation(RemoteOperationKind::Push, cx)
            })? {
                return Ok(());
            }
            let _clear_pending_remote_operation = cx.on_drop(&this, |this, cx| {
                this.clear_remote_operation(cx);
            });
            let upstream = branch
                .upstream
                .as_ref()
                .filter(|upstream| matches!(upstream.tracking, UpstreamTracking::Tracked(_)));
            let tracked = upstream.and_then(|upstream| {
                Some((
                    upstream.remote_name()?.to_string(),
                    upstream.branch_name()?.to_string(),
                ))
            });
            let (remote, remote_branch) = match tracked {
                Some((remote, name)) => (
                    Remote {
                        name: remote.into(),
                    },
                    name,
                ),
                None => {
                    let remote = this
                        .update_in(cx, |this, window, cx| {
                            this.get_remote(false, true, window, cx)
                        })?
                        .await;
                    match remote {
                        Ok(Some(remote)) => (remote, branch.name().to_string()),
                        Ok(None) => return Ok(()),
                        Err(error) => {
                            this.update(cx, |this, cx| this.show_error_toast("push", error, cx))?;
                            return Ok(());
                        }
                    }
                }
            };
            let askpass = this.update_in(cx, |this, window, cx| {
                this.askpass_delegate(format!("git push {}", remote.name), window, cx)
            })?;
            let push = repository.update(cx, |repository, cx| {
                repository.push(
                    sha.into(),
                    format!("refs/heads/{remote_branch}").into(),
                    remote.name.clone(),
                    None,
                    askpass,
                    cx,
                )
            });
            let mut output = push.await?;
            if output.is_ok()
                && let Err(error) =
                    Self::vega_push_tags(&this, &repository, &remote, tags, cx).await
            {
                output = Err(error);
            }
            let action = RemoteAction::Push(branch.name().to_owned().into(), remote);
            this.update(cx, |this, cx| match output {
                Ok(output) => this.show_remote_output(action, output, cx),
                Err(error) => this.show_error_toast(action.name(), error, cx),
            })
        })
        .detach_and_log_err(cx);
    }

    /// What comes after a commit: folding it into the older commit it amends,
    /// and pushing.
    pub(super) fn vega_after_commit(
        &mut self,
        amended: Option<UnpushedCommit>,
        directory: PathBuf,
        push: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(commit) = amended else {
            if push {
                self.vega_push_new_commit(window, cx);
            }
            return;
        };
        self.pending_commit = Some(cx.spawn_in(window, async move |this, cx| {
            let result = commands::squash_into(&directory, &commit.sha).await;
            this.update_in(cx, |this, window, cx| {
                this.pending_commit.take();
                cx.notify();
                match result {
                    Ok(()) if push => this.vega_push_new_commit(window, cx),
                    Ok(()) => {}
                    Err(error) => this.show_error_toast(
                        "amend",
                        error.context(format!(
                            "The changes conflict with later commits, so “{}” stays as it was. They are in a new “amend!” commit at the top of the branch; Uncommit takes it back",
                            commit.subject()
                        )),
                        cx,
                    ),
                }
            })
            .ok();
        }));
    }

    /// Asks before a push, with the commits it would send. `None` when there
    /// is nothing to ask; the answer is the tags to push too, or `None` for
    /// Cancel.
    pub(super) fn vega_preview_push(
        &self,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Task<Option<Vec<String>>>> {
        if !GitPanelSettings::get_global(cx).preview_before_push {
            return None;
        }
        let directory = self.vega_local_directory(cx).filter(|path| path.is_dir())?;
        let branch = self.active_repository.as_ref()?.read(cx).branch.clone()?;
        Some(cx.spawn_in(window, async move |this, cx| {
            let Some(outgoing) = commands::outgoing(&directory, "HEAD").await.log_err() else {
                return Some(Vec::new());
            };
            if outgoing.commits.is_empty() {
                return Some(Vec::new());
            }
            this.update_in(cx, |this, window, cx| {
                this.vega_ask_push(branch.name(), outgoing, force, window, cx)
            })
            .ok()?
            .await
            .ok()
        }))
    }

    /// Shows the push dialog. The answer is dropped on Cancel.
    fn vega_ask_push(
        &self,
        branch: &str,
        outgoing: commands::Outgoing,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<Vec<String>> {
        let (sender, receiver) = oneshot::channel();
        let branch = branch.to_string();
        let workspace = self.workspace.clone();
        // The workspace may be the one that is calling.
        window.defer(cx, move |window, cx| {
            workspace
                .update(cx, |workspace, cx| {
                    workspace.toggle_modal(window, cx, |_, cx| {
                        PushModal::new(&branch, outgoing, force, sender, cx)
                    })
                })
                .ok();
        });
        receiver
    }

    /// Pushes `tags` one by one, after the branch.
    pub(super) async fn vega_push_tags(
        this: &WeakEntity<Self>,
        repository: &Entity<Repository>,
        remote: &Remote,
        tags: Vec<String>,
        cx: &mut AsyncWindowContext,
    ) -> anyhow::Result<()> {
        for tag in tags {
            let askpass = this.update_in(cx, |this, window, cx| {
                this.askpass_delegate(format!("git push {} {tag}", remote.name), window, cx)
            })?;
            let reference = SharedString::from(format!("refs/tags/{tag}"));
            let push = repository.update(cx, |repository, cx| {
                repository.push(
                    reference.clone(),
                    reference,
                    remote.name.clone(),
                    None,
                    askpass,
                    cx,
                )
            });
            push.await?
                .with_context(|| format!("The branch is pushed, but not the tag {tag}"))?;
        }
        Ok(())
    }
}

/// Commits offered in the "last commit" menu.
const MAX_AMEND_TARGETS: usize = 30;

/// Characters of a commit's title shown in a menu.
const MAX_COMMIT_LABEL: usize = 60;

/// Reads `Name <email>`.
fn parse_author(text: &str) -> Option<(SharedString, SharedString)> {
    let (name, email) = text.trim().strip_suffix('>')?.split_once('<')?;
    let (name, email) = (name.trim(), email.trim());
    let plain = |text: &str| !text.is_empty() && !text.contains(['<', '>', '\n']);
    (plain(name) && plain(email) && email.contains('@'))
        .then(|| (name.to_string().into(), email.to_string().into()))
}

/// The message has text right below its title, which Git then reads as a part
/// of the title.
pub(super) fn misses_blank_line(message: &str) -> bool {
    let mut lines = message.lines().filter(|line| !line.starts_with('#'));
    let title = lines.next().unwrap_or_default();
    let second = lines.next().unwrap_or_default();
    !title.trim().is_empty() && !second.trim().is_empty()
}

/// The first line below the title that is too long, counted from 1.
fn long_body_line(message: &str, max_length: usize) -> Option<usize> {
    let too_long = |line: &str| {
        // Links can't be wrapped.
        !line.starts_with('#')
            && !line.contains("://")
            && commit_title_exceeds_limit(line, max_length)
    };
    let index = message.lines().skip(1).position(too_long)?;
    Some(index + 2)
}

/// Stage Selected Lines, from the active editor.
pub(super) fn stage_selected_lines(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(editor) = workspace.active_item_as::<Editor>(cx) else {
        return;
    };
    let project = workspace.project().clone();
    let rows: Vec<std::ops::Range<u32>> = editor.update(cx, |editor, cx| {
        let snapshot = editor.display_snapshot(cx);
        editor
            .selections
            .all::<language::Point>(&snapshot)
            .into_iter()
            .map(|selection| {
                // A selection that ends at the start of a line leaves it out.
                let ends_before = selection.end.column == 0 && !selection.is_empty();
                selection.start.row..selection.end.row + u32::from(!ends_before)
            })
            .collect()
    });
    let Some(buffer) = editor.read(cx).buffer().read(cx).as_singleton() else {
        return;
    };
    let target = project.read(cx).is_local().then(|| {
        let path = buffer.read(cx).project_path(cx)?;
        let (repository, path) = project
            .read(cx)
            .git_store()
            .read(cx)
            .repository_and_path_for_project_path(&path, cx)?;
        let directory = repository.read(cx).work_directory_abs_path.to_path_buf();
        Some((directory, path.as_unix_str().to_string()))
    });
    let workspace_handle = cx.entity();
    let Some((directory, path)) = target.flatten() else {
        show_error_toast(
            workspace_handle,
            "stage lines",
            anyhow::anyhow!("The file isn't in a local Git repository"),
            cx,
        );
        return;
    };
    let save = buffer
        .read(cx)
        .is_dirty()
        .then(|| project.update(cx, |project, cx| project.save_buffer(buffer.clone(), cx)));
    cx.spawn_in(window, async move |_, cx| {
        let result = async {
            if let Some(save) = save {
                save.await?;
            }
            for rows in rows {
                commands::stage_lines(&directory, &path, rows).await?;
            }
            anyhow::Ok(())
        }
        .await;
        if let Err(error) = result {
            cx.update(|_, cx| show_error_toast(workspace_handle, "stage lines", error, cx))
                .ok();
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authors_need_a_name_and_an_email() {
        let author = parse_author(" Ada Lovelace <ada@example.com> ").unwrap();
        assert_eq!(author, ("Ada Lovelace".into(), "ada@example.com".into()));
        for wrong in [
            "",
            "Ada",
            "ada@example.com",
            "<ada@example.com>",
            "Ada <>",
            "A <b> <c@d>",
        ] {
            assert_eq!(parse_author(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_title_needs_a_blank_line_below_it() {
        assert!(misses_blank_line("Title\nbody"));
        assert!(!misses_blank_line("Title\n\nbody"));
        assert!(!misses_blank_line("Title\n# comment\n\nbody"));
        assert!(!misses_blank_line("Title"));
        assert!(!misses_blank_line(""));
    }

    #[test]
    fn long_lines_below_the_title_are_found() {
        assert_eq!(long_body_line("A long title\n\nok\ntoo long", 5), Some(4));
        assert_eq!(
            long_body_line("A long title\n\nhttps://example.com", 5),
            None
        );
        assert_eq!(long_body_line("A long title\n\ntoo long", 0), None);
    }
}
