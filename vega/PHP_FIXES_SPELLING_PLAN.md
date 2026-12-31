# Plan: spelling, Alt+Enter fixes and PHP inspections (PhpStorm parity)

Status: **approved by the owner on 2026-12-30**, with these choices: `ABSPATH` isn't a typo, words are saved to the project by default, Intelephense stays off (measured: 324 MB, against 82 MB for phpactor). All phases are built (see `HISTORY.md`), except extra Hunspell dictionaries. Published in 1.36.5 (2026-12-30); "add argument name" and spelling in Markdown and commit messages came after it. The owner's click-through is left. The "VEGA today" column below is from before the work. Preview: `mockups/php-fixes-spelling.html`.

## What was checked

- **PhpStorm 2026.3.2 on this Mac:** the resources inside the installed app (labels, lists of intentions and inspections), JetBrains' help pages, and the owner's three screenshots. The app itself was not clicked through for this plan.
- **VEGA:** editor menu, Markdown quick fixes, PHP settings, and phpactor 2026.11.22.0 driven directly over LSP.
- **Your code:** 766,857 words of four letters or more from `classified-listing`'s PHP files.

| | PhpStorm | VEGA today |
|---|---|---|
| Spelling | Names, strings, comments, Markdown, commit messages | None |
| Alt+Enter (JetBrains keymap) | Grouped menu, icons, preview with F1 | Flat list from the language server, no groups or preview |
| PHP actions (intentions) | 74 | phpactor's own (import, extract, implement, generate …) |
| PHP inspections | 391 registered, 352 on by default | 11 kinds documented by phpactor |
| Parameter names in calls | On | phpactor can do it; two settings are off |

## Test results that shape the plan

- **Spell checker:** the Rust crate `spellbook` 0.4.2 (MPL-2.0, already an accepted licence here) with the SCOWL en_US dictionary (550 KB) loads in 14 ms and checked all 766,857 words in 0.17 s. The whole test program used 22 MB, including the word list. For `ABSPATH` it suggests `ABS PATH` and `ABS-PATH`, the same as PhpStorm. Suggestions take 10–15 ms, so work them out only when the menu opens.
- **Noise is the real problem.** An English dictionary alone reports about 149,000 words in this plugin, mostly from strings, many of them translations; `rtcl` alone is 12,326. Hence the rules in phase 1.
- **Parameter hints:** with its option on, phpactor returns `constant_name:` for `defined( 'ABSPATH' )`, the same as the screenshot.
- **Menu:** `editor::CodeActionProvider` already takes extra providers, and `markdown_editing/src/inspections.rs` shows the whole pattern (own diagnostics plus fixes). No language server is needed for spelling.

## Phase 1: Spelling (new crate `spelling`)

1. Check comments, strings and the names you declare; not names you only use, so WordPress functions stay quiet. Split `camelCase`, `snake_case` and `UPPER_CASE`; skip words under 4 letters, URLs, e-mail addresses, hashes, escapes and format codes.
2. Built-in word lists for PHP, WordPress and web terms, written by us. Never copy JetBrains' dictionaries. Accept the project's own name and prefix (`rtcl`) by itself.
3. Skip words outside the Latin alphabet, `vendor`, `node_modules`, minified files and very large files. In a file where most words are unknown (a translation), show nothing.
4. Green wavy underline, separate from errors and warnings, and not counted as a problem in the status bar.
5. Fixes: up to 3 suggestions keeping the upper or lower case, "Save to dictionary", and Rename for declared names.
6. Dictionaries: project (`.vega/dictionary.txt`, can be committed) and personal (config folder). Undo from the notification.
7. Settings › Spelling: on/off, names / strings / comments, where to save, accepted words, extra Hunspell dictionaries.
8. Only the visible part is checked first, in the background, after a short pause in typing.

Markdown text and commit messages: built on 2026-12-31. Grammar checking is not planned.

## Phase 2: Alt+Enter menu like PhpStorm

0. A click only places the cursor and shows the light bulb. The menu opens from the bulb or ⌥Enter, never from the click (owner's screenshot and JetBrains' help).
1. Groups with separators: *Fix typo*, *Fix problem*, *Change code*, *Add to agent context*.
2. Icons, a light bulb beside the line (yellow, red for an error) in place of the bolt, and an F1 preview of the change.
3. Parameter hints: turn on phpactor's two options and VEGA's inlay hints for PHP, with a switch in Settings › PHP.

This touches upstream files (`editor/src/code_context_menus.rs`, `code_actions.rs`). Keep it to a small seam, or every upstream merge gets harder.

## Phase 3: PHP actions (new crate `php_actions`, syntax tree only)

- **Batch A:** replace quotes, flip `||` / `&&` / comparison, swap `||` and `&&`, string to nowdoc/heredoc and back, split a string, concatenation to interpolation and back, add an argument name.
- **Batch B:** invert if, merge/split nested if and elseif, if to ternary and back, if to switch and back, short array syntax, arrow function to closure, change visibility, generate a doc comment.
- **Batch C:** getters/setters, constructor parameters, `isset` / `!empty` around an expression, and the rest by how often they are missed.

Actions that can change what the code does say so in their label, as PhpStorm does. Not planned: *Inject language* and *Accept all writing suggestions*.

## Phase 4: Inspections

1. phpactor for navigation and refactoring, plus free Intelephense for problems, with duplicates removed. On the test file phpactor found 7 of 14 mistakes and Intelephense 12. **Measure RAM first**; low RAM is VEGA's main advantage.
2. PHPStan and PHP_CodeSniffer switches in Settings › PHP (phpactor supports both; off by default), with WordPress coding standards when the project has them.
3. Our own checks for cheap, common ones that need only the syntax tree.
4. *Inspect Project*: one list, grouped by kind, with fixes.

Copying all 391 inspections is not a goal: many need PhpStorm's full type analysis.

## Phase 5: Big refactorings

Move class (phpactor's file move failed in our test), then safe delete, inline variable/method/constant, change signature, move members. Each one shows a preview of every changed file before it applies.

## Order and checks

Phases 1 → 2 → 3A → 4 → 3B → 5 → 3C. One release per phase. Each phase: unit tests, the plugin above as a real-world run, RAM before and after, then the owner's click-through.

## Decisions for the owner

1. **`ABSPATH`:** PhpStorm marks it as a typo. Recommended: VEGA knows WordPress words and does *not* mark it.
2. **Where "Save to dictionary" saves by default:** recommended: the project, so the team shares it. PhpStorm uses the personal one.
3. **Intelephense beside phpactor:** recommended: a switch, off until its RAM is measured.
