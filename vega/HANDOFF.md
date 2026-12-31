# Resume here

Where work stopped, what is open, and how to set up a computer. Keep it at about 100 lines: rewrite entries instead of adding dated ones, and move finished work to the top of `HISTORY.md`, which has the details of every feature (code paths, limits, what was checked).

## Current state (2026-12-31)

- **Published:** VEGA Preview 1.36.5 (2026-12-30), https://github.com/mahbubur001/vega/releases/tag/v1.36.5-pre (tag on `613635d321`). Mac only, so no projects on Linux servers over SSH. It's the only release: older ones are deleted after each new Preview (their tags stay). What each version brought: `vega/release-notes/`.
- **Code:** everything is pushed to `vega`; no feature is half-built. Since 1.36.5: fixes from the Inspect Project list, spelling in Markdown and commit messages, "add argument name"; the rest is docs, CI, checks and the GitHub issue forms.
- **Not clicked yet:** much of 1.36.5 (PHP phases 3B, 3C, 4 and 5 of `PHP_FIXES_SPELLING_PLAN.md`, templates, spelling); see the list below.
- **Upstream** is merged up to `a83ce67129` (2026-12-29); nothing newer on 2026-12-31. Look again about once a week (checklist: P14 in `ROADMAP.md`).
- **Disk (2026-12-31):** 80 GB free after `script/vega-clean-deps`. Run it before big builds.
- **Don't push changes to `.github/workflows/` while a release builds.** Creating the 1.36.1 draft failed with a 403: its commit had another workflow file than the default branch, which needs the `workflow` permission.
- **Next for the agent:** `NEXT_PLAN.md`, from the top (the upstream merge, about 2027-01-05). What the owner finds while clicking goes before it.

## Decisions by the owner

- Version numbers stay as they are: VEGA keeps Zed's numbering (not 1.0.0), and releases stay on the Preview channel. Ask before making a Stable release.
- The owner publishes releases, or says explicitly that the agent should; each release needs its own yes.
- Mac with Apple Silicon only for now. Windows and Linux code stays, so upstream merges stay cheap.
- No Apple developer account and no App Store. Release notes explain the first launch (System Settings › Privacy & Security › Open Anyway).
- PlantUML is skipped; math in the Markdown preview waits for upstream; ⌘B in `.md` files stays Bold; the extension catalogue isn't published.

- Zed's `legal/` folder and the README banner rule in `AGENTS.md` are deleted, and the code of conduct is the Contributor Covenant (2026-12-31). If an upstream merge brings the first two back, delete them again.

- **No AI features of VEGA's own** (owner, 2026-12-31): the owner codes with the Claude and Codex command-line tools in the terminal. No "Fix with AI", and the usage and cost meter is parked (preview: `vega/mockups/usage-cost.html`). Don't suggest new AI features; what helps the command-line tools in the terminal is welcome.

**Open decisions**
- Linux server files in the next release (only needed for projects over SSH).

## How the owner wants to work

- Keep going task by task without asking "should I go ahead?": finish, test, commit, push, then take the next recommended task. Ask only for decisions that are genuinely the owner's (product direction, money, publishing).
- Items that need a look in the running app stay on the list below until the owner checks them or sends screenshots.
- Compare the look with PhpStorm as well as the functions.
- Never add Claude co-author or attribution lines to commits.
- Previews and mock-ups go in local HTML files, never published as Artifacts.

## To click in the app

Everything here is built, and most of it has tests, but nobody has clicked it. Tick it off or delete it once checked. Use a throw-away repository for Git.

**Can be tried in 1.36.5:**
- [ ] Zoomed terminal: open and close the project panel, drag its edge, click a file and close it (`vega/mockups/zoomed-terminal.html`).
- [ ] New Scratch File › PHP: `<?php` on line 1, cursor on line 2. The Run bar above it: Run, and the PHP version menu.
- [ ] PHP suggestions: type `for` or `ret`; parameters and return types on the right. Functions of WordPress and the project.
- [ ] Live Templates: `fore`, `pubf`, `wpnonce` and one of the owner's own; Tools › Live Templates… (look, add, switch off, Import from PhpStorm).
- [ ] Postfix: `$a.isset`, `$a.foreach`, then Tab.
- [ ] The window buttons are as large as in VEGA Dev (built with the macOS 26 SDK).
- [ ] Spelling: the look of the green underline, light bulb and Alt+Enter on a typo, Rename of a `$variable` with phpactor, Save to dictionary and its Undo, Settings › Spelling and its two Open buttons.
- [ ] Alt+Enter menu: lines between the groups, icons, light bulb (yellow, red on a line with an error), F1 preview beside the menu, Add to Agent Context.
- [ ] PHP refactorings (Alt+Enter on a class, method, constant or variable name): the look of the dialog, and one real move of a class.
- [ ] Alt+Enter on a property name (getter, setter, constructor parameter) and on a condition (`isset`, `!empty`).
- [ ] Alt+Enter on `if`, `elseif`, `switch`, `?`, `[`, `fn`, `function`, `public` and a function name in PHP.
- [ ] Inspect Project (Tools menu): the list, a click on a problem, Stop and Run Again; with Intelephense switched on too.
- [ ] After 1.36.5: **Fix…** on a row of that list (or ⌥⏎) opens the file with the fixes; the row goes when the problem does.
- [ ] After 1.36.5: a typo in a commit message (underline, corrections with a right-click) and in a `.md` file (Alt+Enter); Settings › Spelling › Markdown and Commit Messages.
- [ ] After 1.36.5: Settings › AI › Claude Code › "Connect From The Terminal", off and on.
- [ ] After 1.36.5: Alt+Enter on an argument, "Add argument name" (project for PHP 8 or newer).
- [ ] Unused variables and dead code underlined while typing.
- [ ] Settings › PHP › Inspections: the look, Intelephense on and off (no double messages), PHPStan and PHP_CodeSniffer in a project that has them (PHPStan needs a newer PHP than 8.5.7, which crashes: `brew upgrade php`).
- [ ] Hover box: on a typo, on an argument such as `'ABSPATH'`, on a function, on an error; ⌥⇧Enter and "More actions…"; the php.net and Source links.
- [ ] PHP actions in the Alt+Enter menu: cursor on `||` or in a string.
- [ ] PHP: names in calls (`constant_name:`), and their switch in Settings › PHP.
- [ ] Project panel: no vertical lines in the folder tree.
- [ ] Git window, right-clicks: on a commit and on the branch tree.
- [ ] Git window, commit menu: Undo Commit, Squash Into, Drop Commit(s), Push All up to Here (no automated test), Create Patch, Open on GitHub.
- [ ] Git window, branches: Update Selected, delete tag, merge, rebase, favorites, Fetch.
- [ ] Git window, list: ⌘-click and ⇧-click, double-click on a file, dragging column edges, the filters Paths, Select… dates, regex and case.
- [ ] Push dialog: several commits, Force Push, a tag push that fails. Smart Checkout without a conflict.
- [ ] Icon strip: right-click an icon to dock its panel elsewhere, the tooltips, Settings › Status Bar › "Panel Icons in a Side Strip" off and on, a very low window (the strip scrolls).
- [ ] Account menu: the states Conflict, Failed and Sync off (only tested in code), Sync History and Turn Off in the submenu.
- [ ] Trust window: a wrong folder in the field, a project over SSH (says that not everything could be checked), a single file.
- [ ] Terminal, arrow next to +: connect to a real SSH server, split such a tab.
- [ ] Open Project question: "Don't ask again" (writes the settings file), File › Open with a folder, a remote project.
- [ ] Sidebar: hide and show panels in the "…" menu (writes the settings file; only tested in code).

**Can be tried in 1.36.2:**
- [ ] Check for Updates: should say it is up to date. "GitHub answered 403" means the hourly limit is used up; try again within the hour.
- [ ] After an update: macOS shouldn't ask for the keychain password again.
- [ ] Commit window: toolbar and ⚙ entries, right-click a group › Apply Patch…, stash picker (To New Branch…, Clear…), warnings (CRLF, over 50 MB, detached HEAD, no blank line below the title), Check TODO.
- [ ] Title bar: right-click the project name (Change Project Color, Set Custom Project Icon, Show Project Gradient); branch popup › Compare with…, favorites, pull progress.
- [ ] Markdown, images and files: ⌘U dialog, dropping images from the project panel and Finder, moving or renaming files and folders (links should follow).
- [ ] Markdown, editing: light bulb fixes, typing in a lined up table (also with a Bengali input method), Tab after a list marker, ⌘N › Table, table commands, header level, updating a table of contents.
- [ ] Markdown, the rest: Word import and export, HTML export, Run on a shell block, Convert to Reference Link, preview below the editor, scroll sync, Settings › Markdown.
- [ ] Deployment: copy, cut and paste between Remote Host and the project (both ways, also between two servers), Mappings folder picker, Sync re-compare, upload on save, conflict prompt, Configuration… and Options…, Import from PhpStorm (adds all its servers to the shared list).
- [ ] PHP: highlighting, phpactor, Xdebug, External Libraries, stubs download, Settings › PHP, Find in Files in libraries.
- [ ] Claude Code: Accept on a real edit.
- [ ] Others: New Scratch File popup (⇧⌘N), TODO panel, VEGA Dark theme, AI Provider on the welcome page, Settings Sync page, `vega .` in a terminal.

## Not built yet

- Notarized app (needs a paid Apple Developer account); apps for Windows, Linux and Intel Macs.
- JavaScript › Libraries page. Include paths and stubs in the file finder.
- PhpStorm comparison not finished for some Deployment screens: see `PHPSTORM_AUDIT.md`.
- "Zed" wording: only in hidden cloud and collaboration UI, where it means Zed's own services, in setting values ("Zed (Default)", base keymap "Zed"), and in the docs folder.
- Known failing test, not from VEGA's work (noted 2026-11): `extensions_ui` `test_suggestion_returns_after_failed_install`.
- From the PHP and spelling plan: extra dictionaries (other languages).
- Phases and the rest: `ROADMAP.md`, `NEXT_PLAN.md`.

## Making a release

1. Raise `version` in `crates/zed/Cargo.toml` if the tag `v<version>-pre` exists; the updater compares only `x.y.z`. `crates/zed/RELEASE_CHANNEL` stays `dev`.
2. Run the "VEGA release" workflow (`.github/workflows/vega_release.yml`; 15 to 50 minutes, plus waiting for a free Mac). It makes a signed draft.
3. Write the notes (`vega/release-notes/`), check the draft's files, then the owner publishes.
4. **After a new Preview is public, delete all older Preview releases** (owner, 2026-12-29, standing instruction). First check that the new one's public download works; keep the git tags; never touch Stable releases or drafts. `gh release delete <tag> --yes`. Then tell the owner which ones were deleted.

**Mac only for now** (owner, 2026-12-29): the "VEGA release" workflow builds the Linux server files only with `linux_server` ticked. A version without them can't open projects on Linux servers over SSH; say so in its release notes. The Mac job keeps its compiled dependencies in GitHub's cache (dropped after a week without a release).

**Preview builds are lighter** (owner, 2026-12-29): `.cargo/preview-config.toml` leaves out LTO and single codegen units, from 1.36.2; Stable keeps them. 1.36.2, the first one: Mac job 48 minutes without stored dependencies (1.36.0: about 95), download 128 MB (112), app 324 MB (1.36.1: 276). 1.36.3, with stored dependencies: Mac job 14 minutes. 1.36.4: 25 minutes, after 35 minutes of waiting for a free Mac (GitHub cancels after 15; `gh run rerun <id> --failed`). 1.36.5, the first on `macos-26`, without stored dependencies: 59 minutes, on the second try (the first got no Mac). Still to try: typing and scrolling in it.

**Signing:** the certificate "VEGA Code Signing" (valid to 2046) is in the old Mac's keychain, in its folder `~/VEGA-signing-backup`, and in the repo secrets `VEGA_SIGNING_CERTIFICATE` and `VEGA_SIGNING_PASSWORD`. Releases are signed on GitHub, so a new computer doesn't need it. To install local copies there without new keychain prompts, the owner copies that folder over by hand (USB or AirDrop) and opens `vega-signing.p12`; its password is in `password.txt`. Never put it in the repository or in a chat.

## Setting up a new computer

1. `git clone https://github.com/mahbubur001/vega && cd vega && git checkout vega`, then `git remote add upstream https://github.com/zed-industries/zed`. Before the first `git fetch upstream`, limit it to `main` with no tags, so Zed's ~1,800 branches and ~1,500 tags stay out of the clone: `git config remote.upstream.fetch '+refs/heads/main:refs/remotes/upstream/main' && git config remote.upstream.tagOpt --no-tags`.
   Then `gh repo set-default mahbubur001/vega`: with the `upstream` remote, `gh` otherwise means Zed's repository.
2. Rust via rustup (the toolchain comes from `rust-toolchain.toml`), `brew install cmake`.
3. With full Xcode, plain `cargo run` works. Without Xcode, add `--features gpui_platform/runtime_shaders` to every build, check, test and clippy command that compiles the app (crate tests: `cargo test -p <crate> -p markdown --features gpui_platform/runtime_shaders`; `gpui_platform` is no longer a workspace package, so a crate that depends on it directly, such as `markdown`, has to be selected for the feature to be accepted).
4. Run the app as "VEGA Dev.app" so the Dock shows the VEGA icon: `script/vega-dev-app --build ~/some/test/project` (it picks runtime shaders itself when Xcode is missing). Don't open this repo itself in VEGA.
5. Disk: the debug build cache grows by tens of GB per session. When space runs low, run `script/vega-clean-deps` (removes `target/debug/incremental` and every old copy in `target/debug/deps`, keeping the newest of each name; it freed 15 GB and 11 GB on 2026-11-21). Safe: cargo rebuilds what it needs.
6. Optional: `export GITHUB_TOKEN=<a read-only token>` before launching VEGA. Language-server downloads use GitHub's API, which allows 60 requests an hour without a token; without one VEGA falls back to reading github.com's release pages, which works but is slower.
   Before pushing, also run `cargo check -p zed` (without `--all-targets`): tests and clippy build with `test-support` on, so they accept test-only functions such as `Project::open_buffer_with_lsp` that the real app doesn't have.
   For a try on this Mac use `script/vega-release-app --quick [--install]` (`.cargo/quick-config.toml`, folder `target/vega-quick`, 14 GB): after a Commit window change it takes 40 s instead of about 8 minutes; the first one takes 8 minutes too. Releases always use the full build.
   `script/vega-release-app` sets the channel with `ZED_RELEASE_CHANNEL`. It used to write `crates/zed/RELEASE_CHANNEL`, which made every release build compile 150 of the 254 crates again and once got `preview` committed (`d71f966ac4`, fixed in `50992ee4ee`). That file stays `dev`.
7. CI: `.github/workflows/vega_ci.yml` (Linux only; the repo is public, so minutes are free). It fails on formatting, popup widths, new findings of `script/vega-upstream-check`, Clippy warnings in VEGA crates and failing tests of them, so run `cargo fmt --all` before every push. **Add a new VEGA crate to `VEGA_CRATES` there.** Not in CI: five ignored PHP tests that need a folder of real PHP code (`PHP_REPORT`, `PHP_FILES`).
8. Quit the dev app with `osascript -e 'tell application "VEGA Dev" to quit'`, never `pkill` (it orphans language servers). Build only with `CARGO_INCREMENTAL=0`; the scripts do it.
9. Deployment test servers: Docker setup in `crates/deployment/tests/servers`, see "Running the server tests" in `DEPLOYMENT.md`. The test projects named in `HISTORY.md` (`~/dev/vega-deploy-test`, `~/dev/vega-libs-test`, `/tmp/vega-merge-test`) aren't in the repository and may not exist on your computer.
