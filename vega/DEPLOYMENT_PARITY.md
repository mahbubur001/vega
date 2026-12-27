# Deployment & Remote Host: PhpStorm parity (2026-12-27)

Head-to-head of PhpStorm against VEGA's `deployment` and `deployment_ui` crates. Sources: the
PhpStorm 2026.3 docs, the installed 2026.2.3 app's `webDeployment` plugin labels and keymap,
and the running app itself (Tools › Deployment menu, Deployment and Options dialogs, Remote
Host window, its menus and the status bar widget, opened on `~/dev/sandbox.radiustheme.net`). ✓ = same, ≈ = same idea, different shape, ✗ = missing.

## Same or close

| Area | PhpStorm | VEGA |
|---|---|---|
| Server types | FTP, SFTP, FTPS, WebDAV, Local or mounted folder, In place, Server group | ✓ all (FTPS explicit and implicit are two types) |
| Server list | Add, Remove, Use as Default, Duplicate, Rename, Visible only for this project | ✓ |
| Connection | Host, Port, Root path + Autodetect, User, Password, anonymous, Test Connection, Web server URL | ✓ |
| SFTP auth | Password, Key pair, OpenSSH config and agent | ✓ (+ system OpenSSH client) |
| Host keys | Strict host key checking Yes / Accept New / No / Ask | ✓ |
| FTP advanced | Passive, LIST instead of MLSD, encoding, keep-alive, connections | ✓ (passive is always on) |
| FTPS advanced | Data channel protection, disable TLS 1.3 | ✓ |
| Mappings | Local / Deployment / Web path, several per server | ✓ |
| Excluded paths | Local and Deployment paths; Remote Host Exclude / Remove From Excluded | ✓ |
| Options page | every option on the page (exclude by name, logging, overwrite up-to-date, temp file, timestamps, delete target, empty dirs, prompt local overwrite, confirm upload, auto-upload Always / On explicit save / Never, skip external, delete remote on local delete, permissions, warn on newer file, notify remote changes) | ✓ |
| Menu | Upload to / Upload To… (⌥⇧⌘X), Download, Compare, Sync, Configuration…, Options…, Automatic Upload, Browse Remote Host | ✓ |
| Context menus | Deployment submenu in project panel, editor, tab | ✓ |
| Remote Host | server combo, "…", Collapse All, Refresh, Select Opened File, view options (size, date, permissions, symlinks, mappings), mapped folders green | ✓ |
| Remote Host menu | Upload Here, Download from Here, New File/Folder, Change Permissions, Rename, Delete, Cut/Copy/Paste, Edit Local/Remote File, Sync/Compare with Local, Copy Path, Exclude, Start SSH Session | ✓ |
| Drag and drop | project → server, within server, Finder → server | ✓ |
| Sync | folder diff with →, ←, ×, =, ≠, filters, Synchronize Selected / All (⌘Enter), Space cycles | ✓ (more compare modes than PhpStorm) |
| Transfers | bottom panel, log level, Retry failed | ✓ |
| Status bar | default server widget with picker | ✓ |
| Remote editing | temporary copy, Upload, Compare, Refresh | ≈ VEGA uploads on save; PhpStorm only on explicit Upload |

## Gaps and what was done (2026-12-27)

| # | Gap | Status |
|---|---|---|
| 1 | "On explicit save" uploaded on autosave too | Fixed: `workspace::vega_autosave` marks autosaved paths; server copies also upload only on explicit saves |
| 2 | Local renames weren't mirrored | Fixed: a rename (same entry id removed + added) is one event; with "Delete remote files when local are deleted" the server copy is renamed, otherwise only the new file goes up (PhpStorm: delete + create) |
| 3 | Actions used one path | Fixed: every selected project panel entry (`ProjectPanel::vega_selected_paths`) |
| 4 | Upload All Open Files | Added `deployment::UploadAllOpenFilesToDefaultServer` / `UploadAllOpenFilesTo` (command palette, like PhpStorm's unlisted actions) |
| 5, 14 | Hidden files, Passive mode | "Show and process hidden files" per server (FTP and SFTP Advanced); Passive mode is a real checkbox (off = active FTP). FTP keep-alive seconds not added: idle connections are closed by the pool |
| 6 | Upload Current Remote File | `deployment::UploadCurrentRemoteFile` (⌥⇧Q in the JetBrains keymap) saves and uploads; the bar says "identical to the server copy" or "the file has been modified" |
| 7, 15 | Remote Host keys | ⌘R Refresh, F4 / ⌘↓ Edit Local File, ⌘− Collapse All (new `remote_host::CollapseAll`) |
| 8 | Upload after commit | Deployment › Options › "After commit, upload changed files to:" (server or group); git panel calls `zed_actions::deployment::after_commit` |
| 9 | Sync: several rows | ⌘-click / ⇧-click; Synchronize Selected and Space act on all. Hide excluded: excluded paths are already left out |
| 10 | Retry for paste tasks | Not changed: pastes keep their own Retry Failed on the progress card |
| 11 | Menu labels name the server | Context submenu: "Upload to RT - radiustheme.net" etc. (`DefaultServerName` global); Tools menu uses PhpStorm's labels without a server ("Upload To…", "Compare Local File with Deployed Version", "Sync Local Subtree with Deployed") |
| 12 | Status bar list | Only servers mapped in this project, plus "<no default server>"; shows "<no default server>" when none |
| 13 | Server list | Speed search (type to jump, red when nothing matches); ⌃D Duplicate, ⇧F6 Rename, ⌘⌫ Delete |
| 16 | Owner's PhpStorm keys | Added to `~/.config/vega/keymap.json`: ⌃S Upload to Default Server (Upload Here in Remote Host), ⇧⌃S Upload Current Remote File, ⌘3 Remote Host |
| 17 | Help lines, empty state | Were already there |
| 18 | Import from PhpStorm | Servers dialog › + › "Import from PhpStorm…" reads `webServers.xml`, `sshConfigs.xml`, `.idea/webServers.xml` and `.idea/deployment.xml` (mappings, excluded paths, default server, automatic upload). No passwords; FTP user names aren't in PhpStorm's files either (they live with the password), so FTP servers need the user name typed once |

## Look (2026-12-27, second pass)

The owner asked for the same UI as PhpStorm. Changed in `servers_modal.rs`:

- Deployment dialog: title after the traffic lights; server list without the "SERVERS" heading, + − ✓ at its top left, no Options row; no big header above the tabs; tabs are PhpStorm's filled boxes; no section headings (General, Connection, Paths); labels in the normal text color; "Advanced" expanded by default; footer is ? · Cancel · OK (Apply removed).
- No Name field: like PhpStorm, the name is edited in the list (Rename ⇧F6, or right after + adds a server); Enter keeps it, Escape cancels.
- Tools › Deployment › Options… opens a separate "Options" window without the server list, with PhpStorm's rows in PhpStorm's order and wording, sub-options indented, Preserve original file permissions as No / Yes radio buttons, "Override default permissions on files/folders:" with "(none)" while off. VEGA's extra rows (after commit, parallel transfers) come last.
- Remote Host, compared side by side on `~/dev/sandbox.radiustheme.net` (mapped to the shared RadiusTheme.net server in `.vega/deployment.json`): plain folder icons for every server folder, root row "Name (host)", size and date right after the name instead of right-aligned, smaller title. The dev profile's saved view options were set to PhpStorm's (size, date; no permissions).

Not compared on screen after the change (the owner was using the Mac); owner to look.

## Not planned now

Rsync, HTTP/SOCKS proxy (VEGA has a jump host), sudo SFTP, FTPS session reuse, hash known_hosts,
Before-launch "Upload files" run step, New Project from Existing Files wizard, the "Deployment"
quick list, Settings › Actions on Save entry, three-way merge on upload conflicts.
