# Markdown: PhpStorm parity (2026-12-27)

PhpStorm 2026.2.3's bundled Markdown plugin (read from its jars: plugin.xml, MarkdownBundle,
settings classes) and the 2026.3 docs, against VEGA today (upstream Zed's Markdown support plus
VEGA's `markdown_layout` and `markdown_editing`). ✓ same, ≈ close, ✗ missing. Priority: P1 build
first, P2 next, P3 later or skip.

## Already the same or close

| Area | PhpStorm | VEGA |
|---|---|---|
| Layouts | Editor / Editor and Preview / Preview buttons, top right | ✓ (M1; never checked in the app) |
| Sync scroll | "Sync Scroll", both ways | ✓ (M3; not checked) |
| Bold / Italic / Strikethrough / Code / Create Link | ⌘B ⌘I ⇧⌘S ⇧⌘C ⇧⌘U | ✓ in the JetBrains keymap (M4); default keymap only ⌘B ⌘I |
| URL pasted over a selection | `[text](url)` | ✓ (upstream and VEGA both; one is redundant) |
| Tables: Tab / ⇧Tab / ⇧Enter | Smart keys | ✓ (M4) |
| List continuation on Enter, task lists | Smart Enter | ✓ upstream |
| Paste an image | saves file, inserts `![](path)` | ✓ upstream |
| Code fences | highlighting in editor and preview, copy button | ✓ upstream |
| Mermaid | bundled plugin renders fences | ✓ upstream (native renderer, zoom, copy) |
| GitHub alerts, footnotes, front matter, task-list checkboxes | ✓ | ✓ upstream |
| Preview search, font zoom | ⌘F, ⌘= / ⌘- | ✓ upstream |
| Structure / outline from headers | ⌘7 / ⌘F12 | ✓ upstream (outline, breadcrumbs off by default) |

## Gaps

| # | PhpStorm | Priority |
|---|---|---|
| 1 | Default layout is **Editor and Preview** (VEGA: editor only) | P1 — Built 2026-12-27: Editor and Preview is the default. |
| 2 | **Floating toolbar** on selection: Set Header Style (Normal, Title, Subtitle, H1–H6), Bold, Italic, Strikethrough, Code, Create Link / Remove Link, Create Or Change List (Unordered, Ordered, Checkmark) | P1 — Built 2026-12-27 as a fixed strip above the editor (owner chose option a), not a floating toolbar. |
| 3 | **Insert…** popup ⌘N: Link, Table (rows × columns picker), Image, Table Of Contents | P1 — Built 2026-12-27: Insert… ⌘N (Link, Table › sizes, Image…, Table Of Contents). Table size grid built 2026-12-28. |
| 4 | **Generate / Update Table Of Contents** (`<!-- TOC -->` block) + "Outdated table of contents" check | P1 — Built: Generate/Update TOC. Outdated-TOC warning and fix built 2026-12-28. |
| 5 | **Folding** by header section, lists, block quotes, tables, code fences, front matter, TOC, link URLs (defaults: links, front matter, TOC collapsed) | P1 — Built: sections, code fences, front matter, TOC (no auto-collapse on open yet; lists, quotes, tables not folded). |
| 6 | **Smart Backspace** in lists (removes the marker, then the indent); Tab/⇧Tab nest whole items | P1 — Built: Backspace after a marker. Tab / ⇧Tab move whole items, built 2026-12-28. |
| 7 | **Increase / Decrease Header Level** | P1 — Built. |
| 8 | **Table editing**: insert/move/remove column and row, column alignment, reformat table, keep table aligned while typing | P2 — Built 2026-12-27: rows, columns, alignment, reformat (Table button in the strip). Aligning while typing built 2026-12-28. |
| 9 | **Link & anchor completion**: project file paths, `#header` anchors; ⌘-click to a header | P2 — Built 2026-12-27: files and folders one level at a time, `#header` and `file.md#header`, ⌘-click / Go to Definition on a header link. Reference labels built 2026-12-28. |
| 10 | **Inspections**: unresolved file / header links, links with spaces, incorrectly numbered list items, table borders, unescaped `\|` in code spans | P2 — Built 2026-12-28: broken file and header links, link addresses with spaces, wrong list numbers, tables without side borders, rows with too many cells, unescaped `\|` in code in a table. Quick fixes on the light bulb for all but broken links and extra cells; tables that are only not lined up are not reported (Reformat Table does that). |
| 11 | **Insert Image** dialog ⌘U (path, width, height, convert to HTML, alt/title); drag-and-drop files/images as links | P2 — Built 2026-12-28: dialog and drag-and-drop. |
| 12 | **Rename header** updates its anchors; renaming/moving files updates links | P2 — Built 2026-12-28: renaming a header (F2, ⇧F6 in the JetBrains keymap) updates links to it across the project and the table of contents. Renaming or moving a file or folder in VEGA updates the links to it, and the relative links inside moved Markdown files. |
| 13 | **Toggle comment** writes `[//]: # (text)` | Skip: ⌘/ writes `<!-- text -->`, which hides text anywhere; PhpStorm's form shows up as text when it directly follows a paragraph line. |
| 14 | **Run commands** from shell fences (gutter Run, preview run icons with confirmation) | P2 — Built 2026-12-28: Run button in the preview; the editor's Run arrow ran the whole file and now runs the block. |
| 15 | **Math** `$…$` / `$$…$$` (MathJax) | P3 (needs a renderer; M6 "wait for upstream") |
| 16 | **Export** to HTML / PDF / Word, Import Word (Pandoc) | P3 — Export built 2026-12-28 (PDF through an installed browser, Word through Pandoc), Import Word too. |
| 17 | **Code style / Reformat** for Markdown (blank lines, spaces, wrap, format tables) | Already there: Format uses Prettier |
| 18 | Preview: horizontal split, custom CSS (file or rules), preview font size setting, horizontal/vertical layout | P3 — Preview right or below and font size built 2026-12-28; custom CSS only for exports |
| 19 | PlantUML, definition lists, Convert to Reference link, Mermaid theme setting | P3 — Definition lists and Convert to Reference Link built 2026-12-28; PlantUML skipped (owner); Mermaid theme setting not built |
| 20 | Settings page with PhpStorm's labels (Default layout, Preview layout, Preview font size, Sync scroll, Inject languages in code fences, Show problems in code fences, Detect commands, Custom CSS) | P2 — Built 2026-12-28: Settings › Markdown. Custom CSS applies to exports only. |

VEGA-only, keep: two-way sync both directions as separate switches, mermaid zoom, `default_layout`
applied once per file.

## Not yet checked in the running app

Seen working on 2026-12-27 and 28: split layout, folding, the formatting strip, export to PDF. What is still to click is in `HANDOFF.md`.
