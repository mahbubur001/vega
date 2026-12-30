use std::{cell::RefCell, ops::Range, rc::Rc, time::Duration};

use anyhow::Result;
use editor::{CompletionContext, CompletionProvider, Editor};
use futures::{FutureExt as _, select_biased};
use gpui::{App, AppContext as _, Context, Entity, Task, WeakEntity, Window};
use language::{Anchor, Buffer};
use lsp::CompletionItemKind;
use project::{Completion, CompletionResponse, Project};

use crate::{
    php,
    store::FunctionStore,
    templates::{self, TemplateStore},
};

/// A language server that takes longer isn't waited for: its entries come
/// with the next letter.
const PATIENCE: Duration = Duration::from_millis(400);

pub fn install(editor: &mut Editor) {
    if let Some(project) = editor.project().map(|project| project.downgrade())
        && let Some(inner) = editor.completion_provider()
    {
        editor.set_completion_provider(Some(Rc::new(Completions { inner, project })));
    }
}

/// Starts reading the functions, so that they are there for the first letter.
pub fn prepare(editor: &Editor, cx: &mut App) {
    let is_php = editor
        .buffer()
        .read(cx)
        .as_singleton()
        .and_then(|buffer| Some(buffer.read(cx).file()?.path().extension()? == "php"));
    if is_php == Some(true)
        && let Some(project) = editor.project().cloned()
    {
        // Not while the editor is being made.
        cx.defer(move |cx| {
            let config = php_settings::config_for_project(&project, cx);
            FunctionStore::global(cx).update(cx, |store, cx| {
                store.functions(&project, &config, cx);
            });
        });
    }
}

struct Completions {
    inner: Rc<dyn CompletionProvider>,
    project: WeakEntity<Project>,
}

pub(crate) fn is_php(buffer: &Entity<Buffer>, position: Anchor, cx: &App) -> bool {
    buffer
        .read(cx)
        .language_at(position)
        .is_some_and(|language| language.name().as_ref() == "PHP")
}

fn response(completions: Vec<Completion>, is_incomplete: bool) -> CompletionResponse {
    CompletionResponse {
        completions,
        display_options: Default::default(),
        is_incomplete,
    }
}

impl CompletionProvider for Completions {
    fn completions(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        trigger: CompletionContext,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) -> Task<Result<Vec<CompletionResponse>>> {
        let inner = self
            .inner
            .completions(buffer, position, trigger, window, cx);
        let Some(project) = self.project.upgrade() else {
            return inner;
        };
        let templates = TemplateStore::global(cx).read(cx).templates();
        if !is_php(buffer, position, cx) {
            let snapshot = buffer.read(cx).snapshot();
            return cx.background_spawn(async move {
                let ours = templates::completions(&templates, &snapshot, position);
                let mut responses = inner.await?;
                if !ours.is_empty() {
                    responses.push(response(ours, false));
                }
                Ok(responses)
            });
        }
        let config = php_settings::config_for_project(&project, cx);
        let (functions, is_loading) = FunctionStore::global(cx).update(cx, |store, cx| {
            let functions = store.functions(&project, &config, cx);
            (functions, store.is_loading())
        });
        let snapshot = buffer.read(cx).snapshot();
        let executor = cx.background_executor().clone();
        cx.background_spawn(async move {
            let mut ours = php::suggestions(&snapshot, position, &functions);
            ours.completions
                .extend(templates::completions(&templates, &snapshot, position));
            // `$a.isset` is the template rather than the keyword.
            let postfix = php::postfix_completions(&snapshot, position);
            ours.completions.retain(|completion| {
                !postfix
                    .iter()
                    .any(|postfix| postfix.label.text == completion.label.text)
            });
            ours.completions.extend(postfix);
            if ours.completions.is_empty() {
                return inner.await;
            }
            let mut timeout = executor.timer(PATIENCE).fuse();
            let mut is_incomplete = ours.is_incomplete || is_loading;
            let mut responses = select_biased! {
                responses = inner.fuse() => responses.unwrap_or_default(),
                _ = timeout => {
                    is_incomplete = true;
                    Vec::new()
                }
            };
            for response in &mut responses {
                response.completions.retain(|completion| {
                    let Some(item) = completion.source.lsp_completion(false) else {
                        return true;
                    };
                    let name = item.label.trim();
                    match item.kind {
                        Some(CompletionItemKind::FUNCTION) => {
                            !functions.iter().any(|functions| functions.contains(name))
                        }
                        Some(CompletionItemKind::KEYWORD) => !ours.known.contains(name),
                        _ => true,
                    }
                });
            }
            responses.push(response(ours.completions, is_incomplete));
            Ok(responses)
        })
    }

    fn resolve_completions(
        &self,
        buffer: Entity<Buffer>,
        completion_indices: Vec<usize>,
        completions: Rc<RefCell<Box<[Completion]>>>,
        cx: &mut Context<Editor>,
    ) -> Task<Result<bool>> {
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
    ) -> Task<Result<Option<language::Transaction>>> {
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
