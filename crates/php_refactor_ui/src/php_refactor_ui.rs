//! PHP refactorings of many files: their entries in the code action menu and
//! the dialog that shows every change before it is made.

mod dialog;
mod files;
mod kinds;
#[cfg(test)]
mod tests;

use std::{ops::Range, rc::Rc, sync::Arc};

use anyhow::Result;
use editor::{CodeActionPreview, CodeActionProvider, Editor};
use gpui::{App, AppContext as _, Entity, Task, Window};
use language::{Buffer, ToOffset as _};
use lsp::LanguageServerId;
use project::{CodeAction, LspAction, Project, ProjectTransaction};
use workspace::Workspace;

use crate::{dialog::RefactorDialog, files::project_path};

/// No language server gets this id.
const PHP_REFACTORINGS: LanguageServerId = LanguageServerId(usize::MAX - 5);
const MAX_FILE_LEN: usize = 4 * 1024 * 1024;

pub fn init(cx: &mut App) {
    cx.observe_new(|editor: &mut Editor, window, _| {
        if window.is_some()
            && editor.mode().is_full()
            && let Some(project) = editor.project().cloned()
        {
            editor.add_code_action_provider(Rc::new(PhpRefactorings { project }));
        }
    })
    .detach();
}

struct PhpRefactorings {
    project: Entity<Project>,
}

impl CodeActionProvider for PhpRefactorings {
    fn id(&self) -> Arc<str> {
        "php_refactorings".into()
    }

    fn preview(&self, _: &Entity<Buffer>, _: &CodeAction, _: &App) -> Option<CodeActionPreview> {
        // The dialog shows it.
        None
    }

    fn code_actions(
        &self,
        buffer: &Entity<Buffer>,
        range: Range<text::Anchor>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<CodeAction>>> {
        let is_php = buffer
            .read(cx)
            .language()
            .is_some_and(|language| language.name().as_ref() == "PHP");
        let is_usable = is_php
            && buffer.read(cx).len() <= MAX_FILE_LEN
            && self.project.read(cx).is_local()
            && project_path(buffer, &self.project, cx).is_some();
        if !is_usable {
            return Task::ready(Ok(Vec::new()));
        }
        let snapshot = buffer.read(cx).snapshot();
        cx.background_spawn(async move {
            let offset = range.start.to_offset(&snapshot);
            if offset != range.end.to_offset(&snapshot) {
                return Ok(Vec::new());
            }
            let text = snapshot.text();
            Ok(kinds::offers(&text, offset)
                .into_iter()
                .map(|(id, title)| CodeAction {
                    server_id: PHP_REFACTORINGS,
                    range: range.clone(),
                    lsp_action: LspAction::Action(Box::new(lsp::CodeAction {
                        title,
                        kind: Some(lsp::CodeActionKind::REFACTOR),
                        data: Some(serde_json::json!({ "refactoring": id })),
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
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<ProjectTransaction>> {
        let id = match &action.lsp_action {
            LspAction::Action(action) => action
                .data
                .as_ref()
                .and_then(|data| Some(data["refactoring"].as_str()?.to_string())),
            _ => None,
        };
        let snapshot = buffer.read(cx).snapshot();
        let offset = action.range.start.to_offset(&snapshot);
        let project = self.project.clone();
        if let Some(id) = id
            && let Some((worktree, path)) = project_path(&buffer, &project, cx)
            && let Some(refactoring) = kinds::create(&id, &snapshot.text(), &path, offset)
            && let Some(workspace) = Workspace::for_window(window, cx)
        {
            // The menu gives the focus back to the editor first.
            window.defer(cx, move |window, cx| {
                workspace.update(cx, |workspace, cx| {
                    let handle = workspace.weak_handle();
                    workspace.toggle_modal(window, cx, |window, cx| {
                        RefactorDialog::new(refactoring, project, worktree, handle, window, cx)
                    })
                })
            });
        }
        Task::ready(Ok(ProjectTransaction::default()))
    }
}
