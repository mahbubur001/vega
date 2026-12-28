//! VEGA: the parts of PhpStorm's Commit tool window the git panel lacks: the
//! toolbar, the "Amend last commit" row with the message history, and Commit
//! and Push.

use std::path::Path;

use super::*;
use util::command::new_command;

/// Messages offered by Commit Message History.
const MAX_HISTORY: usize = 25;
/// Characters of a message's first line shown in the menu.
const MAX_HISTORY_LABEL: usize = 60;
/// Characters of the amended commit's title shown beside the checkbox.
const MAX_TARGET_LABEL: usize = 24;

impl GitPanel {
    /// The space before a row's checkbox: files are one step to the right of
    /// their group's checkbox, when the list has groups.
    pub(super) fn vega_row_indent(&self) -> Pixels {
        if matches!(self.entries.first(), Some(GitListEntry::Header(_))) {
            px(44.)
        } else {
            px(10.)
        }
    }

    /// Lines the tree's guides up with the icons, right of the checkboxes.
    pub(super) fn vega_indent_guide_offset(&self, show_checkbox: bool) -> Pixels {
        let checkbox = if show_checkbox { px(22.) } else { px(0.) };
        INDENT_GUIDE_LEFT_OFFSET - px(10.) + self.vega_row_indent() + checkbox
    }

    /// PhpStorm's title row: the window's name, a menu with what the toolbar
    /// has no button for, and Hide.
    pub(super) fn vega_render_title(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let is_history = self.active_tab == GitPanelTab::History;
        let panel = cx.weak_entity();
        h_flex()
            .flex_none()
            .h(Tab::container_height(cx))
            .w_full()
            .pl_2p5()
            .pr_1()
            .gap_1()
            .justify_between()
            .child(
                h_flex()
                    .min_w_0()
                    .gap_1()
                    .when(is_history, |this| {
                        this.child(
                            IconButton::new("vega-back-to-changes", IconName::ArrowLeft)
                                .icon_size(IconSize::Small)
                                .tooltip(Tooltip::text("Back to Commit"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.set_active_tab(GitPanelTab::Changes, window, cx)
                                })),
                        )
                    })
                    .child(
                        Label::new(if is_history { "History" } else { "Commit" })
                            .weight(gpui::FontWeight::SEMIBOLD),
                    )
                    .when(self.is_branch_mode() && !is_history, |this| {
                        this.child(self.render_changes_mode_menu(cx))
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_0p5()
                    .child(
                        PopoverMenu::new("vega-title-menu")
                            .trigger_with_tooltip(
                                IconButton::new(
                                    "vega-title-menu-trigger",
                                    IconName::EllipsisVertical,
                                )
                                .icon_size(IconSize::Small)
                                .icon_color(Color::Warning),
                                Tooltip::text("Options"),
                            )
                            .menu(move |window, cx| {
                                Self::vega_title_menu(panel.clone(), window, cx)
                            })
                            .anchor(Anchor::TopRight),
                    )
                    .child(
                        IconButton::new("vega-hide", IconName::Dash)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Warning)
                            .tooltip(Tooltip::text("Hide"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(PanelEvent::Close))),
                    ),
            )
    }

    /// History is the Git window's Log. `false` when there is no such window.
    pub(super) fn vega_open_git_log(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !crate::vega_git_log::is_available(cx) {
            return false;
        }
        let Some(repository) = self.active_repository.as_ref() else {
            return false;
        };
        let repo_id = repository.read(cx).id;
        // The workspace may be mid-update.
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            workspace
                .update(cx, |workspace, cx| {
                    let source = git::repository::LogSource::All;
                    crate::vega_git_log::open(workspace, repo_id, &source, None, window, cx)
                })
                .ok();
        });
        true
    }

    fn vega_title_menu(
        panel: WeakEntity<GitPanel>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<ContextMenu>> {
        let state = panel
            .read_with(cx, |panel, _| {
                (
                    panel.active_tab == GitPanelTab::History,
                    panel.is_branch_mode(),
                    panel.has_unstaged_changes(),
                    panel.has_staged_changes(),
                    !panel.stash_entries.entries.is_empty(),
                    panel.list_focus_handle.clone(),
                )
            })
            .ok()?;
        let (is_history, is_branch_mode, has_unstaged, has_staged, has_stash, focus_handle) = state;
        let has_git_log = crate::vega_git_log::is_available(cx);
        Some(ContextMenu::build(window, cx, move |menu, _, _| {
            let show = |tab: GitPanelTab| {
                let panel = panel.clone();
                move |window: &mut Window, cx: &mut App| {
                    panel
                        .update(cx, |panel, cx| panel.set_active_tab(tab, window, cx))
                        .ok();
                }
            };
            let menu = menu
                .context(focus_handle)
                .toggleable_entry(
                    "Commit",
                    !is_history,
                    IconPosition::End,
                    Some(ActivateChangesTab.boxed_clone()),
                    show(GitPanelTab::Changes),
                )
                .toggleable_entry(
                    if has_git_log { "Git Log" } else { "History" },
                    is_history,
                    IconPosition::End,
                    Some(ActivateHistoryTab.boxed_clone()),
                    show(GitPanelTab::History),
                );
            if is_history {
                return menu;
            }
            let uncommitted = panel.clone();
            menu.separator()
                .toggleable_entry(
                    "Uncommitted Changes",
                    !is_branch_mode,
                    IconPosition::End,
                    None,
                    move |window, cx| {
                        uncommitted
                            .update(cx, |panel, cx| panel.enter_uncommitted_mode(window, cx))
                            .ok();
                    },
                )
                .submenu("Compare Against Base", move |menu, window, cx| {
                    Self::compare_against_base_submenu(menu, panel.clone(), window, cx)
                })
                .when(!is_branch_mode, |menu| {
                    menu.separator()
                        .action("View Diff", Diff.boxed_clone())
                        .action_disabled_when(!has_unstaged, "Stage All", StageAll.boxed_clone())
                        .action_disabled_when(!has_staged, "Unstage All", UnstageAll.boxed_clone())
                        .separator()
                        .action("View Stash", zed_actions::git::ViewStash.boxed_clone())
                        .action_disabled_when(!has_stash, "Stash Pop", StashPop.boxed_clone())
                        .separator()
                        .action("Apply Patch…", ApplyPatch.boxed_clone())
                        .action(
                            "Apply Patch from Clipboard",
                            ApplyPatchFromClipboard.boxed_clone(),
                        )
                })
        }))
    }

    pub(super) fn vega_render_toolbar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        self.active_repository.as_ref()?;
        if matches!(self.git_access, Some(Ok(GitAccess::No) | Err(_))) {
            return None;
        }
        let has_file = !self.is_branch_mode()
            && self
                .get_selected_entry()
                .is_some_and(GitListEntry::is_selectable);
        let can_change = self.has_write_access(cx) && !self.project.read(cx).is_read_only(cx);
        let compact = GitPanelSettings::get_global(cx).compact_header;
        let button = |id, icon, enabled: bool| {
            IconButton::new(id, icon)
                .icon_size(IconSize::Small)
                .icon_color(Color::Muted)
                .disabled(!enabled)
        };
        Some(
            h_flex()
                .px_1()
                .pb_1()
                .flex_none()
                .gap_0p5()
                .child(
                    button("vega-refresh", IconName::RotateCw, true)
                        .icon_color(Color::Success)
                        .tooltip(Tooltip::text("Refresh"))
                        .on_click(|_, _, cx| {
                            project::git_store::GitStore::rescan_after_global_config_write(cx)
                        }),
                )
                .child(
                    button("vega-rollback", IconName::Undo, has_file && can_change)
                        .tooltip(Tooltip::text("Rollback…"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.revert_selected(&RestoreFile::default(), window, cx)
                        })),
                )
                .child(
                    button("vega-show-diff", IconName::FileDiff, has_file)
                        .when(has_file, |button| button.icon_color(Color::Error))
                        .tooltip(Tooltip::text("Show Diff"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_solo_diff(&menu::SecondaryConfirm, window, cx)
                        })),
                )
                .child(
                    button(
                        "vega-stash",
                        IconName::Archive,
                        can_change && !self.is_branch_mode() && !self.change_entries.is_empty(),
                    )
                    .tooltip(Tooltip::text(if self.has_staged_changes() {
                        "Stash Staged Changes…"
                    } else {
                        "Stash All Changes…"
                    }))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let kind = if this.has_staged_changes() {
                            StashKind::Staged
                        } else {
                            StashKind::All
                        };
                        this.prompt_for_stash_message(kind, window, cx);
                    })),
                )
                .when(compact, |this| {
                    this.child(self.render_view_options_menu("vega-view-options"))
                })
                .child(Divider::vertical().h_4().mx_1())
                .child(
                    button(
                        "vega-select-opened",
                        IconName::Crosshair,
                        !self.is_branch_mode(),
                    )
                    .tooltip(Tooltip::text("Select Opened File"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.vega_select_opened_file(window, cx)),
                    ),
                )
                .child(
                    button("vega-expand-all", IconName::ExpandVertical, true)
                        .tooltip(Tooltip::text("Expand All"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.vega_set_all_expanded(true, window, cx)
                        })),
                )
                .child(
                    button("vega-collapse-all", IconName::ListCollapse, true)
                        .tooltip(Tooltip::text("Collapse All"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.vega_set_all_expanded(false, window, cx)
                        })),
                ),
        )
    }

    /// Unfolds every group and folder, or folds them.
    pub(super) fn vega_set_all_expanded(
        &mut self,
        expanded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if expanded {
            self.collapsed_sections.clear();
        } else {
            let sections: Vec<Section> = self
                .entries
                .iter()
                .filter_map(|entry| match entry {
                    GitListEntry::Header(header) => Some(header.header),
                    _ => None,
                })
                .collect();
            self.collapsed_sections.extend(sections);
        }
        if let Some(state) = self.view_mode.tree_state_mut() {
            let folders: Vec<TreeKey> = state.directory_descendants.keys().cloned().collect();
            for folder in folders {
                state.expanded_dirs.insert(folder, expanded);
            }
            self.tree_expanded_dirs = state.expanded_dirs.clone();
        }
        self.update_visible_entries(window, cx);
    }

    /// "Amend last commit" and Commit Message History, above the message.
    pub(super) fn vega_render_amend_row(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        self.head_commit(cx)?;
        let is_local = self.project.read(cx).is_local();
        // A tooltip would cover the first entries of the button's own menu.
        let menu_open = self.context_menu.is_some();
        let can_amend = self.pending_commit.is_none() && self.has_write_access(cx);
        let label = match &self.vega_amend_target {
            Some(commit) => format!(
                "Amend “{}”",
                util::truncate_and_trailoff(commit.subject(), MAX_TARGET_LABEL)
            ),
            None => "Amend last commit".to_string(),
        };
        Some(
            h_flex()
                .px_2()
                .py_1()
                .gap_2()
                .justify_between()
                .border_t_1()
                .border_color(cx.theme().colors().border)
                .child(
                    h_flex()
                        .min_w_0()
                        .overflow_hidden()
                        .gap_0p5()
                        .child(
                            Checkbox::new(
                                "vega-amend",
                                if self.amend_pending {
                                    ToggleState::Selected
                                } else {
                                    ToggleState::Unselected
                                },
                            )
                            .label(label)
                            .label_size(LabelSize::Small)
                            .disabled(!can_amend)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_amend_pending(cx))),
                        )
                        .when(is_local, |this| {
                            this.child(
                                IconButton::new("vega-amend-target", IconName::ChevronDown)
                                    .icon_size(IconSize::XSmall)
                                    .icon_color(Color::Muted)
                                    .disabled(!can_amend)
                                    .when(!menu_open, |button| {
                                        button.tooltip(Tooltip::text("Choose the Commit to Amend"))
                                    })
                                    .on_click(cx.listener(
                                        |this, event: &ClickEvent, window, cx| {
                                            this.vega_show_amend_targets(
                                                event.position(),
                                                window,
                                                cx,
                                            )
                                        },
                                    )),
                            )
                        })
                        .when(is_local, |this| {
                            this.child(
                                IconButton::new("vega-message-history", IconName::Clock)
                                    .icon_size(IconSize::Small)
                                    .icon_color(Color::Muted)
                                    .when(!menu_open, |button| {
                                        button.tooltip(Tooltip::text("Commit Message History"))
                                    })
                                    .on_click(cx.listener(
                                        |this, event: &ClickEvent, window, cx| {
                                            this.vega_show_message_history(
                                                event.position(),
                                                window,
                                                cx,
                                            )
                                        },
                                    )),
                            )
                        }),
                )
                .child(
                    h_flex().flex_none().gap_0p5().child(
                        IconButton::new("vega-commit-options", IconName::Settings)
                            .icon_size(IconSize::Small)
                            .icon_color(if self.vega_author.is_some() {
                                Color::Accent
                            } else {
                                Color::Muted
                            })
                            .when(!menu_open, |button| {
                                button.tooltip(Tooltip::text(match &self.vega_author {
                                    Some((name, _)) => format!("Commit Options (Author: {name})"),
                                    None => "Commit Options".to_string(),
                                }))
                            })
                            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                                this.vega_show_commit_options(event.position(), window, cx)
                            })),
                    ),
                ),
        )
    }

    fn vega_show_message_history(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repository) = self.active_repository.clone() else {
            return;
        };
        let work_directory = repository.read(cx).work_directory_abs_path.to_path_buf();
        cx.spawn_in(window, async move |this, cx| {
            let messages = recent_messages(&work_directory).await;
            this.update_in(cx, |this, window, cx| {
                let panel = cx.weak_entity();
                let menu = ContextMenu::build(window, cx, move |mut menu, _, _| {
                    menu = menu.header("Commit Message History");
                    if messages.is_empty() {
                        return menu.label("No commits of yours yet");
                    }
                    for message in messages {
                        let panel = panel.clone();
                        menu = menu.entry(history_label(&message), None, move |window, cx| {
                            panel
                                .update(cx, |panel, cx| {
                                    panel
                                        .commit_message_buffer(cx)
                                        .update(cx, |buffer, cx| buffer.set_text(&*message, cx));
                                    panel.commit_editor.focus_handle(cx).focus(window, cx);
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

    pub(super) fn vega_commit_and_push(
        &mut self,
        _: &CommitAndPush,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.configure_commit_button(cx).0 {
            self.commit_editor.focus_handle(cx).focus(window, cx);
            return;
        }
        self.vega_push_after_commit = true;
        self.commit_changes(self.commit_options(), window, cx);
    }

    /// Pushes the commit that was just made for Commit and Push.
    pub(super) fn vega_push_new_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_remote_operation.is_some() {
            self.show_error_toast(
                "push",
                anyhow::anyhow!(
                    "The commit was made, but not pushed: another Git operation is still running. Push again when it is done."
                ),
                cx,
            );
            return;
        }
        self.push(false, false, window, cx);
    }

    pub(super) fn vega_render_commit_and_push(&self, cx: &mut Context<Self>) -> Option<Button> {
        if !self.can_push_and_pull(cx) {
            return None;
        }
        let (can_commit, reason) = self.configure_commit_button(cx);
        Some(
            Button::new(
                "vega-commit-and-push",
                if self.amend_pending {
                    "Amend and Push"
                } else {
                    "Commit and Push"
                },
            )
            .label_size(LabelSize::Small)
            .style(ButtonStyle::Outlined)
            .layer(ElevationIndex::ModalSurface)
            .disabled(!can_commit || self.modal_open)
            .tooltip(move |_, cx| {
                if can_commit {
                    Tooltip::for_action("Commit, then push", &CommitAndPush, cx)
                } else {
                    Tooltip::simple(reason, cx)
                }
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.vega_commit_and_push(&CommitAndPush, window, cx)
            })),
        )
    }
}

fn history_label(message: &str) -> String {
    let line = message.lines().next().unwrap_or_default();
    util::truncate_and_trailoff(line, MAX_HISTORY_LABEL)
}

/// The user's own latest commit messages on the current branch, newest first.
async fn recent_messages(work_directory: &Path) -> Vec<String> {
    let mut command = new_command("git");
    command.current_dir(work_directory).args([
        "log",
        "--no-merges",
        "--format=%B%x00",
        "--max-count=100",
    ]);
    let email = new_command("git")
        .current_dir(work_directory)
        .args(["config", "user.email"])
        .output()
        .await;
    if let Ok(email) = email
        && email.status.success()
    {
        let email = String::from_utf8_lossy(&email.stdout).trim().to_string();
        if !email.is_empty() {
            command
                .arg("--fixed-strings")
                .arg(format!("--author=<{email}>"));
        }
    }
    match command.output().await {
        Ok(output) if output.status.success() => {
            parse_messages(&String::from_utf8_lossy(&output.stdout))
        }
        _ => Vec::new(),
    }
}

fn parse_messages(log: &str) -> Vec<String> {
    let mut messages: Vec<String> = Vec::new();
    for message in log.split('\0').map(str::trim) {
        if !message.is_empty() && !messages.iter().any(|known| known == message) {
            messages.push(message.to_string());
        }
    }
    messages.truncate(MAX_HISTORY);
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_history_drops_repeats() {
        assert_eq!(
            parse_messages("Fix login\n\nDetails\n\0\nWIP\n\0\nWIP\n\0\n"),
            ["Fix login\n\nDetails", "WIP"]
        );
        assert!(parse_messages("").is_empty());
        assert_eq!(history_label("Fix login\n\nDetails"), "Fix login");
    }
}
