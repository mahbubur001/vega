//! What a link's address points to: completing files, folders and `#headers`
//! while it is typed, and going to the header with cmd-click or Go to
//! Definition. Renaming a header goes through here too. Everything else is left to the providers the editor came with.

use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc};

use collections::{HashMap, HashSet};
use editor::{
    CompletionContext, CompletionProvider, Editor, GotoDefinitionKind, RenameTarget,
    SemanticsProvider,
};
use gpui::{App, AppContext as _, Context, Entity, Task, WeakEntity, Window};
use language::{Anchor, Buffer, BufferRow, BufferSnapshot, CodeLabel, ToOffset as _, ToPoint as _};
use project::{
    Completion, CompletionResponse, CompletionSource, DocumentHighlight, InlayHint,
    InvalidationStrategy, Location, LocationLink, Project, ProjectPath, ProjectTransaction,
    lsp_store::{BufferSemanticTokens, CacheInlayHints},
};
use pulldown_cmark::Parser;
use text::{BufferId, Point};
use ui::IconName;
use util::rel_path::RelPath;

use crate::{
    inspections::PARSE_OPTIONS,
    rename_header,
    structure_edits::{Heading, headings},
};

/// The address the cursor is in, relative to `line`: the part in parentheses
/// of `[text](address)`, or what follows `[label]: `.
fn address_at(line: &str, column: usize) -> Option<Range<usize>> {
    let before = line.get(..column)?;
    if before.matches('`').count() % 2 == 1 {
        return None;
    }
    let inline = before.rfind("](").map(|index| index + 2);
    let definition = || {
        let trimmed = before.trim_start();
        let label_end = trimmed.starts_with('[').then(|| trimmed.find("]: "))??;
        Some(before.len() - trimmed.len() + label_end + 3)
    };
    let mut start = inline.or_else(definition)?;
    let bracketed = line[start..].starts_with('<') && start < column;
    if bracketed {
        start += 1;
    }
    let is_end = |c: char| {
        if bracketed {
            c == '>'
        } else {
            c == ')' || c.is_whitespace()
        }
    };
    if before[start..].contains(is_end) {
        return None;
    }
    let end = line[column..]
        .find(is_end)
        .map_or(line.len(), |index| column + index);
    Some(start..end)
}

/// The label the cursor is in, relative to `line`: the second pair of brackets
/// of `[text][label]`.
fn label_at(line: &str, column: usize) -> Option<Range<usize>> {
    let before = line.get(..column)?;
    if before.matches('`').count() % 2 == 1 {
        return None;
    }
    let start = before.rfind("][")? + 2;
    if before[start..].contains(['[', ']']) || !before[..start - 2].contains('[') {
        return None;
    }
    let end = line[column..]
        .find(['[', ']'])
        .filter(|end| line[column + end..].starts_with(']'))
        .map_or(column, |end| column + end);
    Some(start..end)
}

fn label_in_buffer(snapshot: &BufferSnapshot, position: Anchor) -> Option<Range<Anchor>> {
    let cursor = position.to_offset(snapshot);
    let row = position.to_point(snapshot).row;
    let line_start = snapshot.point_to_offset(Point::new(row, 0));
    let line_end = snapshot.point_to_offset(Point::new(row, snapshot.line_len(row)));
    let line: String = snapshot.text_for_range(line_start..line_end).collect();
    let label = label_at(&line, cursor - line_start)?;
    Some(
        snapshot.anchor_before(line_start + label.start)
            ..snapshot.anchor_after(line_start + label.end),
    )
}

/// The labels defined in the file with `[label]: address`.
fn complete_label(text: &str, replace_range: &Range<Anchor>) -> Vec<Completion> {
    let mut definitions: Vec<_> = Parser::new_ext(text, PARSE_OPTIONS)
        .reference_definitions()
        .iter()
        .map(|(label, definition)| {
            (
                definition.span.start,
                label.to_string(),
                definition.dest.to_string(),
            )
        })
        .collect();
    definitions.sort();
    definitions
        .into_iter()
        .map(|(_, label, address)| {
            let shown =
                CodeLabel::filtered(format!("{label}  {address}"), label.len(), None, Vec::new());
            suggestion(label, shown, IconName::Link, replace_range)
        })
        .collect()
}

/// The path `address` names from `directory`, both from the project folder's
/// root. `None` when it leads out of the project folder.
pub(crate) fn resolve(directory: &str, address: &str) -> Option<String> {
    let mut components: Vec<&str> = if address.starts_with('/') {
        Vec::new()
    } else {
        directory
            .split('/')
            .filter(|part| !part.is_empty())
            .collect()
    };
    for part in address.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            part => components.push(part),
        }
    }
    Some(components.join("/"))
}

fn is_external(address: &str) -> bool {
    address.contains("://") || address.starts_with("mailto:")
}

/// Escapes only what would end the address or change its meaning, so that
/// names in other scripts stay readable.
pub(crate) fn encode(name: &str) -> String {
    let mut encoded = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            ' ' | '(' | ')' | '<' | '>' | '#' | '?' | '%' => {
                encoded.push_str(&format!("%{:02X}", c as u32))
            }
            c => encoded.push(c),
        }
    }
    encoded
}

pub(crate) fn decode(address: &str) -> String {
    urlencoding::decode(address).map_or_else(|_| address.to_string(), |text| text.into_owned())
}

struct AddressInBuffer {
    text: String,
    /// Where `text` starts in the buffer.
    start: usize,
    cursor: usize,
}

fn address_in_buffer(snapshot: &BufferSnapshot, position: Anchor) -> Option<AddressInBuffer> {
    let cursor = position.to_offset(snapshot);
    let row = position.to_point(snapshot).row;
    let line_start = snapshot.point_to_offset(Point::new(row, 0));
    let line_end = snapshot.point_to_offset(Point::new(row, snapshot.line_len(row)));
    let line: String = snapshot.text_for_range(line_start..line_end).collect();
    let address = address_at(&line, cursor - line_start)?;
    Some(AddressInBuffer {
        text: line[address.clone()].to_string(),
        start: line_start + address.start,
        cursor,
    })
}

/// The file `path` names from the file in `buffer`.
pub(crate) fn linked_path(buffer: &Entity<Buffer>, path: &str, cx: &App) -> Option<ProjectPath> {
    let file = project::File::from_dyn(buffer.read(cx).file())?;
    let directory = file.path.parent().map_or("", |parent| parent.as_unix_str());
    let resolved = resolve(directory, &decode(path))?;
    Some(ProjectPath {
        worktree_id: file.worktree_id(cx),
        path: RelPath::from_unix_str(&resolved).ok()?.into(),
    })
}

/// The buffer a link's part before `#` names; this one when it is empty.
fn linked_buffer(
    project: &Entity<Project>,
    buffer: &Entity<Buffer>,
    path: &str,
    cx: &mut App,
) -> Option<Task<anyhow::Result<Entity<Buffer>>>> {
    if path.is_empty() {
        return Some(Task::ready(Ok(buffer.clone())));
    }
    let path = linked_path(buffer, path, cx)?;
    Some(project.update(cx, |project, cx| project.open_buffer(path, cx)))
}

fn suggestion(
    new_text: String,
    label: CodeLabel,
    icon: IconName,
    replace_range: &Range<Anchor>,
) -> Completion {
    Completion {
        replace_range: replace_range.clone(),
        new_text,
        label,
        documentation: None,
        source: CompletionSource::Custom,
        icon_path: Some(icon.path().into()),
        icon_color: None,
        match_start: Some(replace_range.start),
        snippet_deduplication_key: None,
        insert_text_mode: None,
        confirm: None,
        group: None,
    }
}

/// `None` when `position` isn't in a link's address or label.
fn complete(
    project: &Entity<Project>,
    buffer: &Entity<Buffer>,
    position: Anchor,
    cx: &mut App,
) -> Option<Task<anyhow::Result<Vec<Completion>>>> {
    let snapshot = buffer.read(cx).snapshot();
    if let Some(label) = label_in_buffer(&snapshot, position) {
        return Some(
            cx.background_spawn(async move { Ok(complete_label(&snapshot.text(), &label)) }),
        );
    }
    let address = address_in_buffer(&snapshot, position)?;
    if is_external(&address.text) {
        return Some(Task::ready(Ok(Vec::new())));
    }
    let typed = &address.text[..address.cursor - address.start];
    let replace = |from: usize, ends: &[char]| {
        let rest = &address.text[typed.len()..];
        let end = address.cursor + rest.find(ends).unwrap_or(rest.len());
        snapshot.anchor_before(address.start + from)..snapshot.anchor_after(end)
    };

    if let Some(hash) = typed.find('#') {
        let replace_range = replace(hash + 1, &[]);
        let Some(linked) = linked_buffer(project, buffer, &typed[..hash], cx) else {
            return Some(Task::ready(Ok(Vec::new())));
        };
        return Some(cx.spawn(async move |cx| {
            let linked = linked.await?;
            let text = linked.read_with(cx, |buffer, _| buffer.text());
            Ok(headings(&text)
                .into_iter()
                .map(
                    |Heading {
                         level,
                         title,
                         anchor,
                         ..
                     }| {
                        let label = CodeLabel::filtered(
                            format!("{anchor}  {} {title}", "#".repeat(level)),
                            anchor.len(),
                            None,
                            Vec::new(),
                        );
                        suggestion(anchor, label, IconName::Hash, &replace_range)
                    },
                )
                .collect())
        }));
    }

    let name_start = typed.rfind('/').map_or(0, |index| index + 1);
    let replace_range = replace(name_start, &['/', '#']);
    let has_slash = address.text[typed.len()..].starts_with('/');
    let show_hidden = typed[name_start..].starts_with('.');
    let entries = (|| {
        let directory = linked_path(buffer, &typed[..name_start], cx)?;
        let worktree = project
            .read(cx)
            .worktree_for_id(directory.worktree_id, cx)?;
        let own_path = buffer.read(cx).file().map(|file| file.path().clone());
        let entries: Vec<_> = worktree
            .read(cx)
            .child_entries(&directory.path)
            .filter(|entry| Some(&entry.path) != own_path.as_ref())
            .filter_map(|entry| Some((entry.path.file_name()?.to_string(), entry.is_dir())))
            .filter(|(name, _)| show_hidden || !name.starts_with('.'))
            .collect();
        Some(entries)
    })()
    .unwrap_or_default();
    let completions = entries
        .into_iter()
        .map(|(name, is_directory)| {
            let encoded = encode(&name);
            if !is_directory {
                let label = CodeLabel::plain(name, None);
                return suggestion(encoded, label, IconName::File, &replace_range);
            }
            let new_text = if has_slash {
                encoded
            } else {
                format!("{encoded}/")
            };
            let label = CodeLabel::plain(format!("{name}/"), None);
            let mut completion = suggestion(new_text, label, IconName::Folder, &replace_range);
            // Go on with what is in the folder.
            completion.confirm = Some(Arc::new(|_, _, _| true));
            completion
        })
        .collect();
    Some(Task::ready(Ok(completions)))
}

/// The header that the `#header` or `file.md#header` at `position` names.
fn header_definition(
    project: &Entity<Project>,
    buffer: &Entity<Buffer>,
    position: Anchor,
    cx: &mut App,
) -> Option<Task<anyhow::Result<Option<Vec<LocationLink>>>>> {
    let snapshot = buffer.read(cx).snapshot();
    let address = address_in_buffer(&snapshot, position)?;
    if is_external(&address.text) {
        return None;
    }
    let (path, header) = address.text.split_once('#')?;
    let header = decode(header).to_lowercase();
    let linked = linked_buffer(project, buffer, path, cx)?;
    let origin = Location {
        buffer: buffer.clone(),
        range: snapshot.anchor_before(address.start)
            ..snapshot.anchor_after(address.start + address.text.len()),
    };
    Some(cx.spawn(async move |cx| {
        let linked = linked.await?;
        let target = linked.read_with(cx, |buffer, _| {
            let heading = headings(&buffer.text())
                .into_iter()
                .find(|heading| heading.anchor == header)?;
            Some(buffer.anchor_before(heading.start)..buffer.anchor_before(heading.start))
        });
        Ok(target.map(|range| {
            vec![LocationLink {
                origin: Some(origin),
                target: Location {
                    buffer: linked,
                    range,
                },
            }]
        }))
    }))
}

pub(crate) fn is_markdown(buffer: &Entity<Buffer>, cx: &App) -> bool {
    buffer
        .read(cx)
        .language()
        .is_some_and(|language| language.name() == "Markdown")
}

/// Adds link targets to an editor that has a project. Such an editor starts
/// out with the project as its completion provider.
pub(crate) fn install(editor: &mut Editor) {
    let Some(project) = editor.project().cloned() else {
        return;
    };
    let weak_project = project.downgrade();
    editor.set_completion_provider(Some(Rc::new(LinkCompletions {
        inner: Rc::new(project),
        project: weak_project.clone(),
    })));
    if let Some(inner) = editor.semantics_provider() {
        editor.set_semantics_provider(Some(Rc::new(LinkDefinitions {
            inner,
            project: weak_project,
        })));
    }
}

struct LinkCompletions {
    inner: Rc<dyn CompletionProvider>,
    project: WeakEntity<Project>,
}

impl CompletionProvider for LinkCompletions {
    fn completions(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        trigger: CompletionContext,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) -> Task<anyhow::Result<Vec<CompletionResponse>>> {
        if is_markdown(buffer, cx)
            && let Some(project) = self.project.upgrade()
            && let Some(completions) = complete(&project, buffer, position, cx)
        {
            return cx.background_spawn(async move {
                Ok(vec![CompletionResponse {
                    completions: completions.await?,
                    display_options: Default::default(),
                    is_incomplete: false,
                }])
            });
        }
        self.inner
            .completions(buffer, position, trigger, window, cx)
    }

    fn resolve_completions(
        &self,
        buffer: Entity<Buffer>,
        completion_indices: Vec<usize>,
        completions: Rc<RefCell<Box<[Completion]>>>,
        cx: &mut Context<Editor>,
    ) -> Task<anyhow::Result<bool>> {
        self.inner
            .resolve_completions(buffer, completion_indices, completions, cx)
    }

    fn apply_additional_edits_for_completion(
        &self,
        buffer: Entity<Buffer>,
        completions: Rc<RefCell<Box<[Completion]>>>,
        completion_index: usize,
        push_to_history: bool,
        all_commit_ranges: Vec<Range<Anchor>>,
        cx: &mut Context<Editor>,
    ) -> Task<anyhow::Result<Option<language::Transaction>>> {
        self.inner.apply_additional_edits_for_completion(
            buffer,
            completions,
            completion_index,
            push_to_history,
            all_commit_ranges,
            cx,
        )
    }

    fn is_completion_trigger(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        text: &str,
        trigger_in_words: bool,
        cx: &mut Context<Editor>,
    ) -> bool {
        if is_markdown(buffer, cx) && text.chars().count() == 1 {
            let snapshot = buffer.read(cx).snapshot();
            if label_in_buffer(&snapshot, position).is_some()
                || address_in_buffer(&snapshot, position)
                    .is_some_and(|address| !is_external(&address.text))
            {
                return true;
            }
        }
        self.inner
            .is_completion_trigger(buffer, position, text, trigger_in_words, cx)
    }

    fn selection_changed(
        &self,
        selected: Option<&fuzzy::StringMatch>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.selection_changed(selected, window, cx)
    }

    fn sort_completions(&self) -> bool {
        self.inner.sort_completions()
    }

    fn filter_completions(&self) -> bool {
        self.inner.filter_completions()
    }

    fn show_snippets(&self) -> bool {
        self.inner.show_snippets()
    }
}

struct LinkDefinitions {
    inner: Rc<dyn SemanticsProvider>,
    project: WeakEntity<Project>,
}

impl SemanticsProvider for LinkDefinitions {
    fn definitions(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        kind: GotoDefinitionKind,
        cx: &mut App,
    ) -> Option<Task<anyhow::Result<Option<Vec<LocationLink>>>>> {
        if is_markdown(buffer, cx)
            && let Some(project) = self.project.upgrade()
            && let Some(definition) = header_definition(&project, buffer, position, cx)
        {
            return Some(definition);
        }
        self.inner.definitions(buffer, position, kind, cx)
    }

    fn hover(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        cx: &mut App,
    ) -> Option<Task<Option<Vec<project::Hover>>>> {
        self.inner.hover(buffer, position, cx)
    }

    fn debugger_hover(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        cx: &mut App,
    ) -> Option<Task<Option<project::DebuggerHover>>> {
        self.inner.debugger_hover(buffer, position, cx)
    }

    fn inline_values(
        &self,
        buffer: Entity<Buffer>,
        range: Range<Anchor>,
        cx: &mut App,
    ) -> Option<Task<anyhow::Result<Vec<InlayHint>>>> {
        self.inner.inline_values(buffer, range, cx)
    }

    fn applicable_inlay_chunks(
        &self,
        buffer: &Entity<Buffer>,
        ranges: &[Range<Anchor>],
        cx: &mut App,
    ) -> Vec<Range<BufferRow>> {
        self.inner.applicable_inlay_chunks(buffer, ranges, cx)
    }

    fn invalidate_inlay_hints(&self, for_buffers: &HashSet<BufferId>, cx: &mut App) {
        self.inner.invalidate_inlay_hints(for_buffers, cx)
    }

    fn inlay_hints(
        &self,
        invalidate: InvalidationStrategy,
        buffer: Entity<Buffer>,
        ranges: Vec<Range<Anchor>>,
        known_chunks: Option<(clock::Global, HashSet<Range<BufferRow>>)>,
        cx: &mut App,
    ) -> Option<HashMap<Range<BufferRow>, Task<anyhow::Result<CacheInlayHints>>>> {
        self.inner
            .inlay_hints(invalidate, buffer, ranges, known_chunks, cx)
    }

    fn semantic_tokens(
        &self,
        buffer: Entity<Buffer>,
        cx: &mut App,
    ) -> Option<futures::future::Shared<Task<Result<BufferSemanticTokens, Arc<anyhow::Error>>>>>
    {
        self.inner.semantic_tokens(buffer, cx)
    }

    fn supports_inlay_hints(&self, buffer: &Entity<Buffer>, cx: &mut App) -> bool {
        self.inner.supports_inlay_hints(buffer, cx)
    }

    fn supports_semantic_tokens(&self, buffer: &Entity<Buffer>, cx: &mut App) -> bool {
        self.inner.supports_semantic_tokens(buffer, cx)
    }

    fn document_highlights(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        cx: &mut App,
    ) -> Option<Task<anyhow::Result<Vec<DocumentHighlight>>>> {
        self.inner.document_highlights(buffer, position, cx)
    }

    fn range_for_rename(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<RenameTarget>>> {
        if is_markdown(buffer, cx)
            && let Some(title) = rename_header::title_range(buffer.read(cx), position)
        {
            return Task::ready(Ok(Some(RenameTarget::without_language_server(title))));
        }
        self.inner.range_for_rename(buffer, position, cx)
    }

    fn perform_rename(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        new_name: String,
        language_server_id: Option<lsp::LanguageServerId>,
        cx: &mut App,
    ) -> Option<Task<anyhow::Result<ProjectTransaction>>> {
        if is_markdown(buffer, cx)
            && let Some(project) = self.project.upgrade()
            && let Some(rename) =
                rename_header::rename(&project, buffer, position, new_name.clone(), cx)
        {
            return Some(rename);
        }
        self.inner
            .perform_rename(buffer, position, new_name, language_server_id, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use serde_json::json;
    use util::path;

    fn address(marked: &str) -> Option<String> {
        let column = marked.find('^').unwrap();
        let line = marked.replace('^', "");
        address_at(&line, column).map(|range| line[range].to_string())
    }

    #[test]
    fn finds_the_address_under_the_cursor() {
        assert_eq!(
            address("see [a](do^cs/b.md) c").as_deref(),
            Some("docs/b.md")
        );
        assert_eq!(address("[a](^)").as_deref(), Some(""));
        assert_eq!(address("[a](^").as_deref(), Some(""));
        assert_eq!(address("![a](x^.png \"title\")").as_deref(), Some("x.png"));
        assert_eq!(address("[a](<my f^ile.md>)").as_deref(), Some("my file.md"));
        assert_eq!(address("[ref]: docs/^b.md").as_deref(), Some("docs/b.md"));
        assert_eq!(address("[a](b) ^c"), None);
        assert_eq!(address("[a^](b)"), None);
        assert_eq!(address("`[a](b^)`"), None);
        assert_eq!(address("plain (te^xt)"), None);
    }

    #[test]
    fn resolves_addresses_inside_the_project() {
        assert_eq!(resolve("docs", "b.md").as_deref(), Some("docs/b.md"));
        assert_eq!(resolve("docs/x", "../b.md").as_deref(), Some("docs/b.md"));
        assert_eq!(resolve("docs", "/b.md").as_deref(), Some("b.md"));
        assert_eq!(resolve("", "./a/").as_deref(), Some("a"));
        assert_eq!(resolve("docs", "../../b.md"), None);
        assert_eq!(decode(&encode("my (50%) ফাইল #1.md")), "my (50%) ফাইল #1.md");
        assert_eq!(encode("ফাইল.md"), "ফাইল.md");
    }

    async fn project(cx: &mut TestAppContext) -> Entity<Project> {
        cx.update(|cx| {
            let store = settings::SettingsStore::test(cx);
            cx.set_global(store);
        });
        let fs = fs::FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/project"),
            json!({
                ".hidden": "",
                "readme.md": "",
                "docs": {
                    "guide.md": "# Guide\n\n## Set up\n\ntext\n\n## Set up\n",
                    "my file.md": "",
                    "images": { "a.png": "" }
                }
            }),
        )
        .await;
        Project::test(fs, [path!("/project").as_ref()], cx).await
    }

    /// Opens `path`, writes `marked` into it, and returns it with the cursor.
    async fn open(
        project: &Entity<Project>,
        path: &str,
        marked: &str,
        cx: &mut TestAppContext,
    ) -> (Entity<Buffer>, Anchor) {
        let buffer = project
            .update(cx, |project, cx| project.open_local_buffer(path, cx))
            .await
            .unwrap();
        let position = buffer.update(cx, |buffer, cx| {
            buffer.set_text(marked.replace('^', ""), cx);
            buffer.anchor_after(marked.find('^').unwrap())
        });
        (buffer, position)
    }

    async fn completed(
        project: &Entity<Project>,
        path: &str,
        marked: &str,
        cx: &mut TestAppContext,
    ) -> Vec<String> {
        let (buffer, position) = open(project, path, marked, cx).await;
        let completions = cx
            .update(|cx| complete(project, &buffer, position, cx))
            .unwrap()
            .await
            .unwrap();
        completions
            .into_iter()
            .map(|completion| completion.new_text)
            .collect()
    }

    #[gpui::test]
    async fn completes_files_folders_and_headers(cx: &mut TestAppContext) {
        let project = project(cx).await;
        let readme = path!("/project/readme.md");
        assert_eq!(completed(&project, readme, "[a](^)", cx).await, ["docs/"]);
        assert_eq!(
            completed(&project, readme, "[a](.^)", cx).await,
            [".hidden", "docs/"]
        );
        let mut in_docs = completed(&project, readme, "[a](docs/^)", cx).await;
        in_docs.sort();
        assert_eq!(in_docs, ["guide.md", "images/", "my%20file.md"]);
        assert_eq!(
            completed(&project, readme, "[a](docs/guide.md#^)", cx).await,
            ["guide", "set-up", "set-up-1"]
        );
        assert_eq!(
            completed(&project, readme, "# One\n[a](#^)", cx).await,
            ["one"]
        );
        assert!(
            completed(&project, readme, "[a](https://a^)", cx)
                .await
                .is_empty()
        );
        assert!(
            completed(&project, readme, "[a](../^)", cx)
                .await
                .is_empty()
        );
    }

    #[gpui::test]
    async fn completes_reference_labels(cx: &mut TestAppContext) {
        let project = project(cx).await;
        let readme = path!("/project/readme.md");
        for link in ["[a][^]", "[a][^", "![a][z^e]"] {
            let text = format!("{link}\n\n[Zed]: b.md\n[a b]: <c d.md> \"t\"\n");
            assert_eq!(completed(&project, readme, &text, cx).await, ["Zed", "a b"]);
        }
        for other in ["a][^b", "`[a][^b]`", "[a][b]^", "[a^][b]", "[^a]"] {
            let column = other.find('^').unwrap();
            assert_eq!(label_at(&other.replace('^', ""), column), None, "{other}");
        }
    }

    #[gpui::test]
    async fn goes_to_the_linked_header(cx: &mut TestAppContext) {
        let project = project(cx).await;
        let readme = path!("/project/readme.md");
        let (buffer, position) = open(&project, readme, "[a](docs/guide.md#set^-up-1)", cx).await;
        let links = cx
            .update(|cx| header_definition(&project, &buffer, position, cx))
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        links[0].target.buffer.read_with(cx, |buffer, _| {
            assert_eq!(
                links[0].target.range.start.to_point(buffer),
                Point::new(6, 0)
            );
        });

        let (buffer, position) = open(&project, readme, "[a](#miss^ing)", cx).await;
        let missing = cx
            .update(|cx| header_definition(&project, &buffer, position, cx))
            .unwrap()
            .await
            .unwrap();
        assert!(missing.is_none());
    }
}
