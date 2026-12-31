# VEGA: next tasks

_Rewritten 2026-12-31. The plan of 2026-11-19 is mostly done (public repository, releases and updates from GitHub, "Zed" wording, upstream workflows off); it is in Git. Status of every feature: `ROADMAP.md`. The owner's click list: `HANDOFF.md`._

## In order

| # | Task | Size | Who |
|---|---|---|---|
| 1 | **Click through 1.36.5** (list in `HANDOFF.md`): first the refactorings, which change many files, then suggestions, templates, spelling and Inspect Project. Fix what turns up, then 1.36.6 | M | owner, then agent |
| 2 | **`script/vega-upstream-check`**: fails on new `.zed` project paths, new zed.dev calls, changed VEGA guards and upstream workflows that became active. Run it after each upstream merge and in CI. Best before the next merge | S | agent |
| 3 | **Upstream merge**, about 2027-01-05 (P14) | S–M | agent |
| 4 | **Leftovers of the PHP and spelling plan:** fix from the Inspect Project list, PHPStan and PHP_CodeSniffer with the real tools, spelling in commit messages and Markdown, "add an argument name" | M | agent |
| 5 | **SSH projects in releases:** tick `linux_server` for a release again, so projects on Linux servers work | S | owner decides |
| 6 | **README screenshot of VEGA** (the old one showed Zed and was taken out of the README) | S | owner sends one, or agent takes one |
| 7 | **First VEGA-specific AI feature** (P09) | M–L | owner decides |

Later: JavaScript › Libraries page, include paths and stubs in the file finder, a settings entry for `claude_code.ide_integration`, Deployment extras (D5), user docs with VEGA's name on GitHub Pages, a one-page site, encryption for Settings Sync if asked for, the GPL in place of Zed's terms in `script/terms/` (before the first Windows installer).

## Decisions for the owner

| Decision | Recommendation |
|---|---|
| First AI feature (P09) | A local usage and cost meter for your own keys: small, and useful with every provider |
| Linux server files in the next release | Yes, if you or your users open projects over SSH; it only costs build time |
