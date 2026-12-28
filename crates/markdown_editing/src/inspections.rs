//! Warnings in Markdown files. The ones for links that lead nowhere (a file
//! that doesn't exist, a `#header` the linked file doesn't have) are found here,
//! the ones that need only the text in `text_inspections`.

use std::{cell::RefCell, cmp::Reverse, ops::Range, path::Path, rc::Rc, sync::Arc, time::Duration};

use collections::{HashMap, HashSet};
use editor::{CodeActionProvider, Editor};
use gpui::{App, AppContext as _, AsyncApp, Context, Entity, Task, WeakEntity, Window};
use language::{
    Buffer, BufferEvent, BufferSnapshot, Diagnostic, DiagnosticEntry, DiagnosticSet, PointUtf16,
    ToOffset as _, ToPointUtf16 as _,
};
use lsp::LanguageServerId;
use project::{CodeAction, LspAction, PathChange, Project, ProjectPath, ProjectTransaction};
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use settings::{Settings as _, SettingsStore};

use crate::{
    MarkdownEditingSettings,
    link_targets::{decode, is_markdown, linked_path},
    reference_links::reference_link,
    rename_header,
    structure_edits::{heading_anchor, headings},
    text_inspections::{Fix, Problem, text_problems},
};

/// Diagnostics are stored per language server. No server gets this id, so
/// these stay separate from what a Markdown language server reports.
const INSPECTIONS: LanguageServerId = LanguageServerId(usize::MAX - 1);

pub(crate) const PARSE_OPTIONS: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_FOOTNOTES)
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_HEADING_ATTRIBUTES)
    .union(Options::ENABLE_DEFINITION_LIST)
    .union(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS)
    .union(Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS);

const DELAY: Duration = Duration::from_millis(500);

#[derive(Debug, PartialEq)]
pub(crate) struct Link {
    /// The address with its escapes resolved.
    pub address: String,
    /// The address as written.
    pub range: Range<usize>,
}

pub(crate) struct OutlineHeading {
    /// The title as written, without the `#`s.
    pub title: Range<usize>,
    /// The anchor GitHub makes from the title as shown.
    pub anchor: String,
}

#[derive(Default)]
pub(crate) struct Outline {
    pub links: Vec<Link>,
    pub headings: Vec<OutlineHeading>,
    /// Every anchor of the file.
    pub anchors: HashSet<String>,
    /// The ones written out, as in `{#id}` and `<a id="…">`.
    pub fixed_anchors: HashSet<String>,
}

/// The links of a file, and the anchors that links to it can name.
pub(crate) fn outline(text: &str) -> Outline {
    let parser = Parser::new_ext(text, PARSE_OPTIONS);
    let mut outline = Outline::default();
    // What completion offers must never be reported as missing.
    outline
        .anchors
        .extend(headings(text).into_iter().map(|heading| heading.anchor));

    for (_, definition) in parser.reference_definitions().iter() {
        let span = definition.span.clone();
        if let Some(label_end) = text[span.clone()].find("]:") {
            outline.links.push(Link {
                address: definition.dest.to_string(),
                range: written_address(text, span.start + label_end + 2),
            });
        }
    }

    // The links the parser is inside of, with where their text ends so far.
    let mut open_links: Vec<Option<(String, usize)>> = Vec::new();
    // The text of the heading the parser is inside of, and where it is.
    let mut heading: Option<(String, Option<Range<usize>>)> = None;
    let mut seen: HashMap<String, usize> = HashMap::default();
    for (event, range) in parser.into_offset_iter() {
        match event {
            Event::Start(
                Tag::Link {
                    link_type,
                    dest_url,
                    ..
                }
                | Tag::Image {
                    link_type,
                    dest_url,
                    ..
                },
            ) => {
                open_links.push(
                    (link_type == LinkType::Inline).then(|| (dest_url.to_string(), range.start)),
                );
                continue;
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                if let Some(Some((address, text_end))) = open_links.pop()
                    && let Some(offset) = text[text_end..range.end].find("](")
                {
                    outline.links.push(Link {
                        address,
                        range: written_address(text, text_end + offset + 2),
                    });
                }
            }
            Event::Start(Tag::Heading { id, .. }) => {
                outline.fixed_anchors.extend(id.map(|id| id.to_lowercase()));
                heading = Some((String::new(), None));
                continue;
            }
            Event::End(TagEnd::Heading(_)) => {
                let (title, title_range) = heading.take().unwrap_or_default();
                let anchor = heading_anchor(&title);
                let count = seen.entry(anchor.clone()).or_insert(0);
                let anchor = if *count == 0 {
                    anchor
                } else {
                    format!("{anchor}-{count}")
                };
                *count += 1;
                outline.anchors.insert(anchor.clone());
                outline
                    .headings
                    .extend(title_range.map(|title| OutlineHeading { title, anchor }));
            }
            Event::Text(content) | Event::Code(content) => {
                if let Some((heading, _)) = &mut heading {
                    heading.push_str(&content);
                }
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                outline.fixed_anchors.extend(html_anchors(&html));
            }
            _ => {}
        }
        if let Some((_, title)) = &mut heading {
            *title = Some(title.take().map_or(range.clone(), |title| {
                title.start.min(range.start)..title.end.max(range.end)
            }));
        }
        if let Some(Some((_, text_end))) = open_links.last_mut() {
            *text_end = range.end.max(*text_end);
        }
    }
    outline
        .anchors
        .extend(outline.fixed_anchors.iter().cloned());
    outline.links.sort_by_key(|link| link.range.start);
    outline
}

/// The address written after `from`, without the `<…>` around it.
fn written_address(text: &str, from: usize) -> Range<usize> {
    let rest = &text[from..];
    let mut start = from + (rest.len() - rest.trim_start().len());
    let bracketed = text[start..].starts_with('<');
    if bracketed {
        start += 1;
    }
    let mut depth = 0;
    let mut escaped = false;
    for (index, c) in text[start..].char_indices() {
        let ends = match c {
            _ if escaped => false,
            '>' => bracketed,
            '\n' => true,
            c if c.is_whitespace() => !bracketed,
            '(' => {
                depth += 1;
                false
            }
            ')' if !bracketed => {
                depth -= 1;
                depth < 0
            }
            _ => false,
        };
        if ends {
            return start..start + index;
        }
        escaped = c == '\\' && !escaped;
    }
    start..text.len()
}

/// The values of `id` and `name` attributes.
fn html_anchors(html: &str) -> Vec<String> {
    let mut anchors = Vec::new();
    for attribute in ["id=", "name="] {
        for (index, _) in html.match_indices(attribute) {
            if !html[..index].ends_with(char::is_whitespace) {
                continue;
            }
            let value = &html[index + attribute.len()..];
            let value = match value.chars().next() {
                Some(quote @ ('"' | '\'')) => value[1..].split(quote).next(),
                _ => value
                    .split(|c: char| c.is_whitespace() || c == '>' || c == '/')
                    .next(),
            };
            anchors.extend(value.map(str::to_lowercase));
        }
    }
    anchors
}

/// Whether an address can be looked up in the project: not a web address or
/// another scheme, and not filled in by a template.
pub(crate) fn is_local(address: &str) -> bool {
    let has_scheme = address.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    });
    !address.is_empty()
        && !has_scheme
        && !address.starts_with("//")
        && !["{{", "{%", "${", "<%"]
            .iter()
            .any(|template| address.contains(template))
}

/// Anchors that work without a header of that name.
fn is_built_in_anchor(anchor: &str) -> bool {
    let is_line = anchor
        .strip_prefix('l')
        .is_some_and(|line| line.starts_with(|c: char| c.is_ascii_digit()));
    anchor.is_empty() || anchor == "top" || is_line || anchor.starts_with(":~:")
}

pub(crate) fn is_markdown_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension == "md" || extension == "markdown")
}

enum Target {
    Missing,
    /// It exists; the anchors are known for Markdown files that could be read.
    Found(Option<HashSet<String>>),
}

/// Looks up the file `path` names from the one in `buffer`.
async fn find_target(
    project: &Entity<Project>,
    buffer: &Entity<Buffer>,
    path: &str,
    cx: &mut AsyncApp,
) -> Target {
    if let Some(entry_path) = cx.update(|cx| project_entry(project, buffer, path, cx)) {
        let anchors = if is_markdown_path(entry_path.path.as_unix_str()) {
            anchors_of(project, entry_path, cx).await
        } else {
            None
        };
        return Target::Found(anchors);
    }
    // Ignored and excluded folders aren't in the project's list of files, and
    // a link can lead out of the project folder.
    let on_disk = cx.update(|cx| {
        let absolute = absolute_path(buffer, path, cx)?;
        Some([
            project.read(cx).resolve_abs_path(&absolute, cx),
            project
                .read(cx)
                .resolve_abs_path(&format!("{absolute}.md"), cx),
        ])
    });
    let Some(on_disk) = on_disk else {
        return Target::Found(None);
    };
    for resolved in on_disk {
        if resolved.await.is_some() {
            return Target::Found(None);
        }
    }
    Target::Missing
}

fn project_entry(
    project: &Entity<Project>,
    buffer: &Entity<Buffer>,
    path: &str,
    cx: &App,
) -> Option<ProjectPath> {
    let path = linked_path(buffer, path, cx)?;
    let worktree = project.read(cx).worktree_for_id(path.worktree_id, cx)?;
    let worktree = worktree.read(cx);
    (!worktree.is_single_file() && worktree.entry_for_path(&path.path).is_some()).then_some(path)
}

/// `None` when there is nothing to resolve `path` against.
fn absolute_path(buffer: &Entity<Buffer>, path: &str, cx: &App) -> Option<String> {
    let file = project::File::from_dyn(buffer.read(cx).file())?;
    let worktree = file.worktree.read(cx);
    let path = decode(path);
    let directory = if path.starts_with('/') {
        if worktree.is_single_file() {
            return None;
        }
        worktree.abs_path().to_path_buf()
    } else {
        worktree.absolutize(&file.path).parent()?.to_path_buf()
    };
    Some(format!(
        "{}/{}",
        directory.to_str()?,
        path.trim_start_matches('/')
    ))
}

async fn anchors_of(
    project: &Entity<Project>,
    path: ProjectPath,
    cx: &mut AsyncApp,
) -> Option<HashSet<String>> {
    let open = cx.update(|cx| {
        let buffer = project.read(cx).get_open_buffer(&path, cx)?;
        Some(buffer.read(cx).text())
    });
    let text = match open {
        Some(text) => text,
        None => {
            let worktree =
                cx.update(|cx| project.read(cx).worktree_for_id(path.worktree_id, cx))?;
            let loaded = worktree.update(cx, |worktree, cx| worktree.load_file(&path.path, cx));
            loaded.await.ok()?.text.to_string()
        }
    };
    Some(
        cx.background_spawn(async move { outline(&text).anchors })
            .await,
    )
}

/// The ranges to warn about, with what is wrong.
async fn broken_links(
    project: &Entity<Project>,
    buffer: &Entity<Buffer>,
    text: String,
    cx: &mut AsyncApp,
) -> Vec<Problem> {
    let (text, outline) = cx
        .background_spawn(async move {
            let outline = outline(&text);
            (text, outline)
        })
        .await;
    let mut targets: HashMap<String, Target> = HashMap::default();
    let mut broken = Vec::new();
    for link in &outline.links {
        if !is_local(&link.address) {
            continue;
        }
        let (path, anchor) = link.address.split_once('#').unwrap_or((&link.address, ""));
        let path = path.split_once('?').map_or(path, |(path, _)| path);
        let anchor = decode(anchor).to_lowercase();
        let written = &text[link.range.clone()];
        let hash = link.range.start + written.find('#').unwrap_or(written.len());
        let anchor_range = hash..link.range.end;

        if path.is_empty() {
            if !is_built_in_anchor(&anchor) && !outline.anchors.contains(&anchor) {
                broken.push(Problem::warning(
                    anchor_range,
                    format!("Cannot find header '#{anchor}'"),
                ));
            }
            continue;
        }
        if !targets.contains_key(path) {
            let target = find_target(project, buffer, path, cx).await;
            targets.insert(path.to_string(), target);
        }
        match targets.get(path) {
            Some(Target::Missing) => broken.push(Problem::warning(
                link.range.start..hash,
                format!("Cannot find file '{}'", decode(path)),
            )),
            Some(Target::Found(Some(anchors)))
                if !is_built_in_anchor(&anchor) && !anchors.contains(&anchor) =>
            {
                broken.push(Problem::warning(
                    anchor_range,
                    format!("Cannot find header '#{anchor}' in '{}'", decode(path)),
                ))
            }
            _ => {}
        }
    }
    broken
}

fn show(
    buffer: &mut Buffer,
    snapshot: &BufferSnapshot,
    mut problems: Vec<Problem>,
    cx: &mut Context<Buffer>,
) {
    problems.sort_by_key(|problem| (problem.range.start, Reverse(problem.range.end)));
    let entries: Vec<DiagnosticEntry<PointUtf16>> = problems
        .into_iter()
        .enumerate()
        .map(|(group_id, problem)| {
            let Problem {
                range,
                severity,
                message,
                fix: _,
            } = problem;
            DiagnosticEntry::new(
                range.start.to_point_utf16(snapshot)..range.end.to_point_utf16(snapshot),
                Diagnostic {
                    source: Some("Markdown".into()),
                    severity,
                    message: language::DiagnosticMessage::plain(message),
                    group_id,
                    is_primary: true,
                    ..Default::default()
                },
            )
        })
        .collect();
    let shown = buffer.buffer_diagnostics(Some(INSPECTIONS));
    let unchanged = shown.len() == entries.len()
        && shown.iter().zip(&entries).all(|(shown, entry)| {
            shown.range.start.to_point_utf16(snapshot) == entry.range.start
                && shown.range.end.to_point_utf16(snapshot) == entry.range.end
                && shown.diagnostic.message == entry.diagnostic.message
        });
    if !unchanged {
        buffer.update_diagnostics(INSPECTIONS, DiagnosticSet::new(entries, snapshot), cx);
    }
}

async fn inspect(project: WeakEntity<Project>, buffer: WeakEntity<Buffer>, cx: &mut AsyncApp) {
    let (Some(project), Some(buffer)) = (project.upgrade(), buffer.upgrade()) else {
        return;
    };
    let snapshot = buffer.read_with(cx, |buffer, _| buffer.snapshot());
    // Without the project's disk at hand every file would look missing.
    let can_look_up = project.read_with(cx, |project, cx| {
        !project.is_via_collab() && !project.is_disconnected(cx)
    });
    let is_inspected = cx.update(|cx| {
        is_markdown(&buffer, cx) && MarkdownEditingSettings::get_global(cx).show_problems
    });
    let mut problems = Vec::new();
    if is_inspected {
        let text = snapshot.text();
        problems = cx
            .background_spawn({
                let text = text.clone();
                async move { text_problems(&text) }
            })
            .await;
        if can_look_up {
            problems.extend(broken_links(&project, &buffer, text, cx).await);
        }
    }
    buffer.update(cx, |buffer, cx| show(buffer, &snapshot, problems, cx));
}

/// Keeps the warnings of a Markdown editor up to date with its text and with
/// the files of the project.
pub(crate) fn watch(editor: &mut Editor, cx: &mut Context<Editor>) {
    let (Some(buffer), Some(project)) = (
        editor.buffer().read(cx).as_singleton(),
        editor.project().cloned(),
    ) else {
        return;
    };
    let pending: Rc<RefCell<Option<Task<()>>>> = Default::default();
    let refresh = {
        let project = project.downgrade();
        let buffer = buffer.downgrade();
        move |cx: &mut Context<Editor>| {
            let (project, buffer) = (project.clone(), buffer.clone());
            *pending.borrow_mut() = Some(cx.spawn(async move |_, cx| {
                cx.background_executor().timer(DELAY).await;
                inspect(project, buffer, cx).await;
            }));
        }
    };
    if is_markdown(&buffer, cx) {
        refresh(cx);
    }
    let mut shown = MarkdownEditingSettings::get_global(cx).show_problems;
    cx.observe_global::<SettingsStore>({
        let refresh = refresh.clone();
        move |_, cx| {
            let show = MarkdownEditingSettings::get_global(cx).show_problems;
            if std::mem::replace(&mut shown, show) != show {
                refresh(cx);
            }
        }
    })
    .detach();
    cx.subscribe(&buffer, {
        let refresh = refresh.clone();
        move |_, buffer, event, cx| {
            let is_relevant = match event {
                BufferEvent::LanguageChanged(_) => true,
                BufferEvent::Edited { .. }
                | BufferEvent::Reloaded
                | BufferEvent::FileHandleChanged => is_markdown(&buffer, cx),
                _ => false,
            };
            if is_relevant {
                refresh(cx);
            }
        }
    })
    .detach();
    cx.subscribe(&project, move |editor, _, event, cx| {
        let project::Event::WorktreeUpdatedEntries(_, changes) = event else {
            return;
        };
        let is_relevant = changes.iter().any(|(path, _, change)| {
            *change != PathChange::Updated || is_markdown_path(path.as_unix_str())
        });
        if is_relevant
            && editor
                .buffer()
                .read(cx)
                .as_singleton()
                .is_some_and(|buffer| is_markdown(&buffer, cx))
        {
            refresh(cx);
        }
    })
    .detach();
}

/// Offers the fixes of the problems at the cursor on the light bulb.
pub(crate) struct QuickFixes;

fn fixes_at(text: &str, selection: Range<usize>, show_problems: bool) -> Vec<(Range<usize>, Fix)> {
    let mut fixes: Vec<(Range<usize>, Fix)> = Vec::new();
    let problems = if show_problems {
        text_problems(text)
    } else {
        Vec::new()
    };
    for problem in problems {
        let is_here = problem.range.start <= selection.end && selection.start <= problem.range.end;
        if let Some(fix) = problem.fix
            && is_here
            && !fixes.iter().any(|(_, other)| other.title == fix.title)
        {
            fixes.push((problem.range, fix));
        }
    }
    fixes.extend(reference_link(text, &selection));
    fixes
}

impl CodeActionProvider for QuickFixes {
    fn id(&self) -> Arc<str> {
        "markdown-fixes".into()
    }

    fn code_actions(
        &self,
        buffer: &Entity<Buffer>,
        range: Range<text::Anchor>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<CodeAction>>> {
        if !is_markdown(buffer, cx) {
            return Task::ready(Ok(Vec::new()));
        }
        let show_problems = MarkdownEditingSettings::get_global(cx).show_problems;
        let snapshot = buffer.read(cx).snapshot();
        cx.background_spawn(async move {
            let selection = range.start.to_offset(&snapshot)..range.end.to_offset(&snapshot);
            Ok(fixes_at(&snapshot.text(), selection, show_problems)
                .into_iter()
                .map(|(range, fix)| CodeAction {
                    server_id: INSPECTIONS,
                    range: snapshot.anchor_before(range.start)..snapshot.anchor_after(range.end),
                    lsp_action: LspAction::Action(Box::new(lsp::CodeAction {
                        title: fix.title,
                        kind: Some(lsp::CodeActionKind::QUICKFIX),
                        ..Default::default()
                    })),
                    resolved: true,
                })
                .collect())
        })
    }

    fn apply_code_action(
        &self,
        buffer: Entity<Buffer>,
        action: CodeAction,
        _push_to_history: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<ProjectTransaction>> {
        // Worked out again, as the text may have changed since it was offered.
        let snapshot = buffer.read(cx).snapshot();
        let selection =
            action.range.start.to_offset(&snapshot)..action.range.end.to_offset(&snapshot);
        let fix = fixes_at(&snapshot.text(), selection, true)
            .into_iter()
            .map(|(_, fix)| fix)
            .find(|fix| fix.title == action.lsp_action.title());
        cx.spawn(async move |cx| {
            let mut transaction = ProjectTransaction::default();
            if let Some(fix) = fix
                && let Some(applied) = rename_header::apply(&buffer, fix.edits, cx)
            {
                transaction.0.insert(buffer, applied);
            }
            Ok(transaction)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use serde_json::json;
    use util::path;

    fn addresses(text: &str) -> Vec<(String, &str)> {
        outline(text)
            .links
            .into_iter()
            .map(|link| (link.address, &text[link.range]))
            .collect()
    }

    #[test]
    fn finds_links_but_not_in_code() {
        let text = "[a](b.md) ![i]( <my i.png> \"t\") [`c](d)`](e(1).md 'x](y')\n\n\
            `[no](no.md)`\n\n```\n[no](no.md)\n```\n\n[r] [![in](in.png)](out.md)\n\n[r]: ref.md\n";
        assert_eq!(
            addresses(text),
            [
                ("b.md".to_string(), "b.md"),
                ("my i.png".to_string(), "my i.png"),
                ("e(1).md".to_string(), "e(1).md"),
                ("in.png".to_string(), "in.png"),
                ("out.md".to_string(), "out.md"),
                ("ref.md".to_string(), "ref.md"),
            ]
        );
        assert_eq!(addresses("[a](b\\_c.md)"), [("b_c.md".into(), "b\\_c.md")]);
        assert_eq!(addresses("---\na: \"[x](y)\"\n---\n"), []);
    }

    #[test]
    fn finds_every_kind_of_anchor() {
        let anchors = outline(
            "Under\nlined\n===\n\n## A `code` [link](x) {#own}\n\n## Two\n\n## Two\n\n\
             <a name=\"Old\"></a>\n\n<h2 class='x' id='html'>T</h2>\n",
        )
        .anchors;
        for anchor in ["a-code-link", "own", "two", "two-1", "old", "html"] {
            assert!(anchors.contains(anchor), "{anchor} in {anchors:?}");
        }
    }

    #[test]
    fn skips_what_is_not_a_project_path() {
        for address in [
            "https://a.b",
            "mailto:a@b.c",
            "tel:1",
            "//cdn.x/y",
            "{{ url }}/a",
            "",
        ] {
            assert!(!is_local(address), "{address}");
        }
        for address in ["a.md", "../a b.md", "#x", "/a", "a.md#x:y"] {
            assert!(is_local(address), "{address}");
        }
    }

    async fn project(cx: &mut TestAppContext) -> Entity<Project> {
        cx.update(|cx| {
            let store = settings::SettingsStore::test(cx);
            cx.set_global(store);
        });
        let fs = fs::FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/root"),
            json!({
                "outside.md": "",
                "project": {
                    ".gitignore": "ignored",
                    "ignored": { "deep": { "file.txt": "" } },
                    "readme.md": "",
                    "code.rs": "",
                    "docs": { "guide.md": "# Guide\n\n## Set up\n", "my file.md": "" }
                }
            }),
        )
        .await;
        Project::test(fs, [path!("/root/project").as_ref()], cx).await
    }

    async fn messages(
        project: &Entity<Project>,
        path: &str,
        text: &str,
        cx: &mut TestAppContext,
    ) -> Vec<(String, String)> {
        let buffer = project
            .update(cx, |project, cx| project.open_local_buffer(path, cx))
            .await
            .unwrap();
        let mut async_cx = cx.to_async();
        broken_links(project, &buffer, text.to_string(), &mut async_cx)
            .await
            .into_iter()
            .map(|problem| (text[problem.range].to_string(), problem.message))
            .collect()
    }

    #[gpui::test]
    async fn reports_only_links_that_lead_nowhere(cx: &mut TestAppContext) {
        let project = project(cx).await;
        let readme = path!("/root/project/readme.md");
        let working = "# Top\n\n[a](docs/guide.md) [b](docs/guide.md#set-up) [c](#top) [d](docs/) \
            [e](/docs/my%20file.md) [f](<docs/my file.md>) [g](../outside.md) \
            [h](ignored/deep/file.txt) [i](code.rs#L3) [j](docs/guide) [k](https://x.y/z#q) \
            [l](docs/guide.md?plain=1#guide) `[m](nope.md)`";
        assert_eq!(messages(&project, readme, working, cx).await, []);

        let broken = "[a](nope.md#x) [b](docs/guide.md#nope) [c](#Nope) [d](../nope.md)";
        let expected = [
            ("nope.md", "Cannot find file 'nope.md'"),
            ("#nope", "Cannot find header '#nope' in 'docs/guide.md'"),
            ("#Nope", "Cannot find header '#nope'"),
            ("../nope.md", "Cannot find file '../nope.md'"),
        ]
        .map(|(range, message)| (range.to_string(), message.to_string()));
        assert_eq!(messages(&project, readme, broken, cx).await, expected);
    }

    #[gpui::test]
    async fn applies_the_fix_at_the_cursor(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let store = settings::SettingsStore::test(cx);
            cx.set_global(store);
        });
        let language = language::Language::new(
            language::LanguageConfig {
                name: "Markdown".into(),
                ..Default::default()
            },
            None,
        );
        let buffer = cx.new(|cx| {
            Buffer::local("[a](b c.md)\n\n1. x\n3. y\n", cx).with_language(Arc::new(language), cx)
        });
        let cx = cx.add_empty_window();
        let offered = |offset: usize, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                let position = buffer.read(cx).anchor_before(offset);
                QuickFixes.code_actions(&buffer, position..position, window, cx)
            })
        };
        assert_eq!(offered(12, cx).await.unwrap(), []);
        let action = offered(18, cx).await.unwrap().remove(0);
        assert_eq!(action.lsp_action.title(), "Correct the numbers of the list");
        let transaction = cx
            .update(|window, cx| {
                QuickFixes.apply_code_action(buffer.clone(), action, true, window, cx)
            })
            .await
            .unwrap();
        assert_eq!(transaction.0.len(), 1);
        assert_eq!(
            buffer.read_with(cx, |buffer, _| buffer.text()),
            "[a](b c.md)\n\n1. x\n2. y\n"
        );
        buffer.update(cx, |buffer, cx| buffer.undo(cx));
        assert!(buffer.read_with(cx, |buffer, _| buffer.text().contains("3. y")));
    }

    #[gpui::test]
    async fn shows_warnings_and_clears_them(cx: &mut TestAppContext) {
        let project = project(cx).await;
        let buffer = project
            .update(cx, |project, cx| {
                project.open_local_buffer(path!("/root/project/readme.md"), cx)
            })
            .await
            .unwrap();
        let shown = |cx: &mut TestAppContext| {
            buffer.read_with(cx, |buffer, _| {
                buffer.buffer_diagnostics(Some(INSPECTIONS)).len()
            })
        };
        buffer.update(cx, |buffer, cx| {
            buffer.set_text("é [a](nope.md)", cx);
            let snapshot = buffer.snapshot();
            show(buffer, &snapshot, vec![Problem::warning(7..14, "x")], cx);
            let range = buffer.buffer_diagnostics(Some(INSPECTIONS))[0]
                .range
                .clone();
            assert_eq!(buffer.text_for_range(range).collect::<String>(), "nope.md");
        });
        assert_eq!(shown(cx), 1);
        buffer.update(cx, |buffer, cx| {
            let snapshot = buffer.snapshot();
            show(buffer, &snapshot, Vec::new(), cx);
        });
        assert_eq!(shown(cx), 0);
    }
}
