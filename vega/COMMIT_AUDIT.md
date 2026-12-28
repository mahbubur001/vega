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
| View Options: show ignored files | | ☐ batch 3 |
| Expand All, Collapse All | Toolbar buttons | ☑ batch 1 |
| Select Opened File | | ☐ batch 2 |

## File list

| PhpStorm | VEGA | |
|---|---|---|
| Tick files, folders and groups | Stages them | ☑ |
| Tick single hunks in the diff | Stage hunk in the diff | ☑ |
| Tick single lines in the diff | | ☐ batch 3 |
| Unversioned Files, Merge Conflicts groups | Untracked, Conflicts | ☑ |
| Click for a diff, double-click for the source | Setting `entry_primary_click_action` | ☑ |
| Right-click: Commit File… | | ☐ batch 2 |
| Right-click: Rollback, Show Diff, Jump to Source, Copy Path, Show History, .gitignore | Same | ☑ |
| Right-click: Delete… | Only untracked files (Trash) | ◐ batch 2 |
| Right-click: Create Patch…, Copy as Patch to Clipboard | | ☐ batch 2 |
| Apply Patch…, Apply Patch from Clipboard… | | ☐ batch 2 |
| Right-click: Stash Files | | ☐ batch 2 |
| Compare with Branch or Tag…, Annotate | Branch popup, blame | ◐ |

## Message and commit

| PhpStorm | VEGA | |
|---|---|---|
| Amend checkbox | "Amend last commit" above the message | ☑ batch 1 |
| Amend a chosen commit ("last commit ▾") | | ☐ batch 3 |
| Commit Message History | Clock button; your last 25 different messages on the branch | ☑ batch 1 |
| Commit | Commit, Commit Tracked | ☑ |
| Commit and Push… ⌥⌘K | Commit and Push; pushes without PhpStorm's preview | ☑ batch 1, preview ☐ batch 3 |
| Generate a message with AI | Yes, own key | ☑ |
| Message checks: title length | Setting `commit_title_max_length` | ☑ |
| Message checks: blank line after the title, body length, spelling | | ☐ batch 2 |

## Commit options (⚙)

| PhpStorm | VEGA | |
|---|---|---|
| Author | | ☐ batch 2 |
| Sign-off commit | Commit button's menu | ☑ |
| Run Git hooks | "Skip Hooks" in the same menu | ☑ |
| Check TODO | Yes | ☑ |
| Reformat code, Optimize imports, Cleanup, Rearrange | | ☐ batch 2: Reformat; the others need an IDE engine |
| Analyze code | | ☐ batch 2, from VEGA's diagnostics |
| Run Configuration / tests before a commit | | ☐ batch 3, as a VEGA task |
| Upload files after commit | Yes, Deployment › Options | ☑ |
| Warn about CRLF, large files, detached HEAD or rebase | Settings › Git Panel | ☑ batch 1 |

## Changelists, Shelf, Stash

| PhpStorm | VEGA | |
|---|---|---|
| Stash tab: list, view, Pop, Apply, Drop | Stash picker | ☑ |
| Stash: Unstash to a new branch, Clear | | ☐ batch 3 |
| Shelf tab: shelve, unshelve, rename, restore, import patches | Stash does the same job in Git | – |
| Changelists | Can't be combined with the staging area, in PhpStorm either | – |
| Working Trees tab | Create and switch worktrees; no list in the panel | ◐ |

## Order

1. Batch 1: what the window shows at first sight, and the warnings.
2. Batch 2: right-click actions, patches, author, checks on the code.
3. Batch 3: push preview, amend a chosen commit, tasks before a commit, stash extras.
