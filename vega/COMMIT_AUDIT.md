# PhpStorm's Commit window in VEGA

Made 2026-12-28 from PhpStorm 2026.2.3: a capture of its Commit window (`~/dev/vega-deploy-test`),
and the actions, menus and labels in its installed files (`VcsActions.xml`, `VcsBundle`,
`ActionsBundle`, `GitBundle`). Its menus and dialogs were not opened one by one.

VEGA's base is the Git panel (`crates/git_ui/src/git_panel.rs`), which works on Git's staging area:
a ticked file is a staged file. PhpStorm offers the same as "Enable staging area", which turns its
changelists off.

☑ there · ◐ partly · ☐ missing · – left out

## Window and toolbar

| PhpStorm | VEGA | |
|---|---|---|
| Commit window, ⌘0; focus the message, ⌘K | Git panel, same shortcuts (JetBrains keymap) | ☑ |
| Refresh | Not needed: the panel follows the disk | – |
| Rollback… | Toolbar button and right-click | ☑ batch 1 |
| Show Diff | Toolbar button, click, right-click | ☑ batch 1 |
| Shelve Silently | Toolbar button stashes (staged changes, else all), asks for a message | ◐ see Shelf |
| View Options: group by directory, repository | List or Tree; by status or staging | ◐ |
| View Options: show ignored files | Not in this list; the project panel shows them greyed out | – |
| Expand All, Collapse All | Toolbar buttons | ☑ batch 1 |
| Select Opened File | Toolbar button | ☑ batch 2 |

## File list

| PhpStorm | VEGA | |
|---|---|---|
| Row: checkbox on the left, file type icon, name colored by status, folder in gray | Same (defaults `file_icons: true`, `status_style: label_color`); plus the changed line counts | ☑ |
| Tick files, folders and groups | Stages them | ☑ |
| Tick single hunks in the diff | Stage hunk in the diff | ☑ |
| Tick single lines in the diff | Right-click in a file's editor: Stage Selected Lines (tracked files; not from a diff tab) | ◐ batch 3 |
| Unversioned Files, Merge Conflicts groups | Untracked, Conflicts | ☑ |
| Click for a diff, double-click for the source | Setting `entry_primary_click_action` | ☑ |
| Right-click: Commit File… | Ticks only the selected files, goes to the message | ☑ batch 2 |
| Right-click: Rollback, Show Diff, Jump to Source, Copy Path, Show History, .gitignore | Same | ☑ |
| Right-click: Delete… | Moves the files to the trash, after a question | ☑ batch 2 |
| Right-click: Create Patch…, Copy as Patch to Clipboard | Same; what is staged stays as it is | ☑ batch 2 |
| Apply Patch…, Apply Patch from Clipboard… | Right-click on a group or empty space; all of the patch or nothing, no preview or partial apply | ◐ batch 2 |
| Right-click: Stash Files | Same, without asking for a message | ☑ batch 2 |
| Compare with Branch or Tag…, Annotate | Branch popup, blame | ◐ |

## Message and commit

| PhpStorm | VEGA | |
|---|---|---|
| Title row, single toolbar, row height, file colors | Same; the rest is in ⋮. Setting `git_panel.compact_header` | ☑ |
| Number of changed files on the window's icon | Badge on the Git panel icon while the panel is closed (owner's choice, 2026-12-28; the open panel shows the numbers on its groups); setting `git_panel.show_count_badge`, on by default in VEGA | ☑ |
| Amend checkbox | "Amend last commit" above the message | ☑ batch 1 |
| Amend a chosen commit ("last commit ▾") | Arrow beside the checkbox: commits not pushed yet, up to the first merge. A conflict leaves the older commit as it was, with the changes in an "amend!" commit on top | ☑ batch 3 |
| Commit Message History | Clock button; your last 25 different messages on the branch | ☑ batch 1 |
| Commit | Commit, Commit Tracked | ☑ |
| Commit and Push… ⌥⌘K | Commit and Push. Every push first lists its commits (setting `preview_before_push`); no diff or target choice there | ◐ batch 1 and 3 |
| Generate a message with AI | Yes, own key | ☑ |
| Message checks: title length | Setting `commit_title_max_length` | ☑ |
| Message checks: blank line after the title, body length | Warnings above the message; length: setting `commit_body_max_length`, off by default | ☑ batch 2 |
| Message checks: spelling | Typos are underlined, corrections in the right-click menu (since 1.36.6) | ☑ |

## Commit options (⚙)

| PhpStorm | VEGA | |
|---|---|---|
| Author | ⚙ › Author…, for the next commit only | ☑ batch 2 |
| Sign-off commit | ⚙ › Sign-off Commit, also in the Commit button's menu | ☑ |
| Run Git hooks | ⚙ › Skip Git Hooks, also in the Commit button's menu | ☑ |
| Check TODO | ⚙ › Check TODO | ☑ |
| Reformat code | ⚙ › Reformat Code; skips files with unsaved edits, partly staged files, and commits over 100 files | ☑ batch 2 |
| Optimize imports, Cleanup, Rearrange | They need an IDE engine | – |
| Analyze code | ⚙ › Analyze Code; errors the language servers already know, not a fresh analysis | ◐ batch 2 |
| Run Configuration / tests before a commit | ⚙ › Run Command or Tests…; per repository, kept in its local Git configuration (`vega.beforeCommit`), which is never cloned | ☑ batch 3 |
| Upload files after commit | ⚙ › Upload Files To (when the project has servers), also Deployment › Options | ☑ |
| Warn about CRLF, large files, detached HEAD or rebase | Settings › Git Panel | ☑ batch 1 |

## Changelists, Shelf, Stash

| PhpStorm | VEGA | |
|---|---|---|
| Stash tab: list, view, Pop, Apply, Drop | Stash picker | ☑ |
| Stash: Unstash to a new branch, Clear | To New Branch…, Clear… in the stash picker | ☑ batch 3 |
| Shelf tab: shelve, unshelve, rename, restore, import patches | Stash does the same job in Git | – |
| Changelists | Can't be combined with the staging area, in PhpStorm either | – |
| Working Trees tab | Create and switch worktrees; no list in the panel | ◐ |

## Status

All three batches were built 2026-12-28. They are covered by tests, most of them against real Git;
compared live with PhpStorm 2026.2.3 the same day, with the menus opened in both. In VEGA, amending an older commit, Commit File, Stash File
and the push question were clicked and checked with Git. Everything that runs Git directly (patches, single lines,
older commits, push preview, history, ⚙ command) works in local projects only.

Code in `crates/git_ui/src/`: `git_panel/vega_commit_window.rs`, `git_panel/vega_commit_actions.rs`,
`vega_git_commands.rs`, `vega_code_checks.rs`, `vega_commit_warnings.rs`, `vega_commit_check.rs`.
