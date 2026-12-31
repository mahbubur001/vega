# VEGA: next tasks

_Rewritten 2026-12-31. The plan of 2026-11-19 is mostly done (public repository, releases and updates from GitHub, "Zed" wording, upstream workflows off); it is in Git. Status of every feature: `ROADMAP.md`. The owner's click list: `HANDOFF.md`._

## In order

| # | Task | Size | Who |
|---|---|---|---|
| 1 | **Click through 1.36.5** (list in `HANDOFF.md`): first the refactorings, which change many files, then suggestions, templates, spelling and Inspect Project. Fix what turns up, then 1.36.6 | M | owner, then agent |
| 2 | **Upstream merge**, about 2027-01-05 (P14); nothing new on 2026-12-31 | S–M | agent |
| 3 | **Leftovers of the PHP and spelling plan:** PHPStan on a whole project once PHP is newer than 8.5.7 (the rest is done) | S | agent |
| 4 | **SSH projects in releases:** tick `linux_server` for a release again, so projects on Linux servers work | S | owner decides |
| 5 | **README screenshot of VEGA** (the old one showed Zed and was taken out of the README). The agent needs macOS's Accessibility permission for the Claude app first; a debug copy of the app only starts from inside `target/debug`. Use an invented project | S | owner allows it or sends one, then agent |
| 6 | **Usage and cost meter** (first VEGA-specific AI feature, P09): preview in `mockups/usage-cost.html` (2026-12-31), no code before the owner approves it | M–L | owner approves, then agent |

Later: JavaScript › Libraries page, include paths and stubs in the file finder, Deployment extras (D5), user docs with VEGA's name on GitHub Pages, a one-page site, encryption for Settings Sync if asked for, the GPL in place of Zed's terms in `script/terms/` (before the first Windows installer).

## Decisions for the owner

| Decision | Recommendation |
|---|---|
| First AI feature (P09) | A local usage and cost meter for your own keys: small, and useful with every provider |
| Linux server files in the next release | Yes, if you or your users open projects over SSH; it only costs build time |
