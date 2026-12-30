//! VEGA's own checks on the PHP files that are open. They are reported the way
//! a language server's are, so the editor and the problem counts have them.

use std::{borrow::Cow, cell::RefCell, rc::Rc, time::Duration};

use editor::{Editor, EditorEvent};
use gpui::{App, AppContext as _, Context, Entity, Task};
use language::{Buffer, BufferSnapshot, DiagnosticSourceKind, ToPointUtf16 as _};
use lsp::LanguageServerId;
use php_actions::checks::{Kind, Problem, problems};
use php_settings::{PhpSettingsStore, config_for_project};
use project::{Project, lsp_store::DocumentDiagnosticsUpdate};
use util::ResultExt as _;

/// No language server gets this id.
const OWN_CHECKS: LanguageServerId = LanguageServerId(usize::MAX - 4);
const DELAY: Duration = Duration::from_millis(400);
const MAX_FILE_LEN: usize = 2 * 1024 * 1024;

pub(crate) fn init(cx: &mut App) {
    cx.observe_new(|editor: &mut Editor, window, cx| {
        if window.is_none() || !editor.mode().is_full() || !editor.buffer().read(cx).is_singleton()
        {
            return;
        }
        let Some(project) = editor.project().cloned() else {
            return;
        };
        if !project.read(cx).is_local() {
            return;
        }
        // A newer check replaces the one that is waiting.
        let running = Rc::new(RefCell::new(check(editor, &project, cx)));
        let store = PhpSettingsStore::global(cx);
        cx.observe(&store, {
            let (project, running) = (project.clone(), running.clone());
            move |editor, _, cx| {
                *running.borrow_mut() = check(editor, &project, cx);
            }
        })
        .detach();
        cx.subscribe_self(move |editor, event: &EditorEvent, cx| {
            if matches!(event, EditorEvent::Reparsed(_)) {
                *running.borrow_mut() = check(editor, &project, cx);
            }
        })
        .detach();
    })
    .detach();
}

fn check(editor: &Editor, project: &Entity<Project>, cx: &mut Context<Editor>) -> Task<()> {
    let Some(buffer) = editor.buffer().read(cx).as_singleton() else {
        return Task::ready(());
    };
    let project = project.clone();
    cx.spawn(async move |_, cx| {
        cx.background_executor().timer(DELAY).await;
        let (snapshot, is_wanted, has_intelephense) = cx.update(|cx| {
            let config = config_for_project(&project, cx);
            (
                buffer.read(cx).snapshot(),
                config.own_checks && is_project_php(&buffer, &project, cx),
                config.intelephense,
            )
        });
        let had_problems = buffer.read_with(cx, |buffer, _| {
            !buffer.buffer_diagnostics(Some(OWN_CHECKS)).is_empty()
        });
        if !is_wanted && !had_problems {
            return;
        }
        let version = snapshot.version().clone();
        let found = if is_wanted {
            let snapshot = snapshot.clone();
            cx.background_spawn(async move { own_problems(&snapshot, has_intelephense) })
                .await
        } else {
            Vec::new()
        };
        if found.is_empty() && !had_problems {
            return;
        }
        let path = buffer.read_with(cx, |buffer, cx| {
            // Positions are those of the text that was checked.
            (buffer.version() == version)
                .then(|| Some(buffer.file()?.as_local()?.abs_path(cx)))
                .flatten()
        });
        let Some(uri) = path.and_then(|path| lsp::Uri::from_file_path(path).ok()) else {
            return;
        };
        let diagnostics = found
            .into_iter()
            .map(|problem| diagnostic(problem, &snapshot))
            .collect();
        let lsp_store = project.read_with(cx, |project, _| project.lsp_store());
        lsp_store
            .update(cx, |lsp_store, cx| {
                lsp_store.merge_lsp_diagnostics(
                    DiagnosticSourceKind::Other,
                    vec![DocumentDiagnosticsUpdate {
                        diagnostics: lsp::PublishDiagnosticsParams {
                            uri,
                            diagnostics,
                            version: None,
                        },
                        result_id: None,
                        registration_id: None,
                        server_id: OWN_CHECKS,
                        disk_based_sources: Cow::Borrowed(&[]),
                    }],
                    |_, _, _| false,
                    cx,
                )
            })
            .log_err();
    })
}

fn diagnostic(problem: Problem, snapshot: &BufferSnapshot) -> lsp::Diagnostic {
    let position = |offset: usize| {
        let point = offset.to_point_utf16(snapshot);
        lsp::Position::new(point.row, point.column)
    };
    let is_unnecessary = matches!(problem.kind, Kind::UnusedVariable | Kind::Unreachable);
    lsp::Diagnostic {
        range: lsp::Range::new(position(problem.range.start), position(problem.range.end)),
        severity: Some(lsp::DiagnosticSeverity::WARNING),
        code: Some(lsp::NumberOrString::String(problem.kind.code().into())),
        source: Some("VEGA".into()),
        message: lsp::DiagnosticMessage::from(problem.message.as_str()),
        tags: is_unnecessary.then(|| vec![lsp::DiagnosticTag::UNNECESSARY]),
        ..Default::default()
    }
}

/// What the checks find, without what Intelephense reports itself.
pub(crate) fn own_problems(snapshot: &BufferSnapshot, has_intelephense: bool) -> Vec<Problem> {
    let text = snapshot.text();
    snapshot
        .syntax_layers()
        .find(|layer| layer.language.name().as_ref() == "PHP")
        .map(|layer| problems(layer.node(), &text))
        .unwrap_or_default()
        .into_iter()
        .filter(|problem| !(has_intelephense && problem.kind.is_in_intelephense()))
        .collect()
}

/// PHP code of the project itself, not of a library.
pub(crate) fn is_project_php(buffer: &Entity<Buffer>, project: &Entity<Project>, cx: &App) -> bool {
    let buffer = buffer.read(cx);
    let Some(file) = buffer.file() else {
        return false;
    };
    buffer.len() <= MAX_FILE_LEN
        && buffer
            .language()
            .is_some_and(|language| language.name().as_ref() == "PHP")
        && project
            .read(cx)
            .worktree_for_id(file.worktree_id(cx), cx)
            .is_some_and(|worktree| worktree.read(cx).is_visible())
        && !is_library(file.path())
}

pub(crate) fn is_library(path: &util::rel_path::RelPath) -> bool {
    path.components()
        .any(|folder| matches!(folder, "vendor" | "node_modules"))
}
