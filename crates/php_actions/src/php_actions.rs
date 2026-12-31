//! Changes to PHP code that need no language server, only the syntax tree:
//! entries of the code action menu like PhpStorm's intentions.

mod actions;
pub mod checks;
mod hover;
mod literal;
mod members;
mod statements;

use std::{ops::Range, rc::Rc, sync::Arc};

use anyhow::Result;
use editor::{CodeActionPreview, CodeActionProvider, Editor};
use gpui::{App, AppContext as _, Entity, Task, Window};
use language::{Buffer, ToOffset as _};
use lsp::LanguageServerId;
use project::{CodeAction, LspAction, ProjectTransaction};

/// No language server gets this id.
const PHP_ACTIONS: LanguageServerId = LanguageServerId(usize::MAX - 3);
/// A copy of the text is made for every menu.
const MAX_FILE_LEN: usize = 4 * 1024 * 1024;

pub fn init(cx: &mut App) {
    editor::set_hover_documentation(Rc::new(hover::PhpDocumentation), cx);
    cx.observe_new(|editor: &mut Editor, window, _| {
        if window.is_some() && editor.mode().is_full() {
            editor.add_code_action_provider(Rc::new(PhpActions));
        }
    })
    .detach();
}

struct PhpActions;

impl CodeActionProvider for PhpActions {
    fn id(&self) -> Arc<str> {
        "php_actions".into()
    }

    fn preview(
        &self,
        _: &Entity<Buffer>,
        action: &CodeAction,
        _: &App,
    ) -> Option<CodeActionPreview> {
        let (_, new) = old_and_new(action)?;
        Some(CodeActionPreview {
            edits: vec![(action.range.clone(), new)],
            note: None,
        })
    }

    fn code_actions(
        &self,
        buffer: &Entity<Buffer>,
        range: Range<text::Anchor>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<CodeAction>>> {
        let buffer = buffer.read(cx);
        let is_php = buffer
            .language()
            .is_some_and(|language| language.name().as_ref() == "PHP");
        if !is_php || buffer.len() > MAX_FILE_LEN {
            return Task::ready(Ok(Vec::new()));
        }
        let snapshot = buffer.snapshot();
        cx.background_spawn(async move {
            let start = range.start.to_offset(&snapshot);
            // These act on what the cursor is in, not on a selection.
            if start != range.end.to_offset(&snapshot) {
                return Ok(Vec::new());
            }
            let text = snapshot.text();
            let Some(layer) = snapshot
                .syntax_layers()
                .find(|layer| layer.language.name().as_ref() == "PHP")
            else {
                return Ok(Vec::new());
            };
            let fixes = checks::fixes(layer.node(), &text, start)
                .into_iter()
                .map(|fix| (fix, lsp::CodeActionKind::QUICKFIX));
            let rewrites = actions::rewrites(layer.node(), &text, start)
                .into_iter()
                .map(|rewrite| (rewrite, lsp::CodeActionKind::REFACTOR_REWRITE));
            Ok(fixes
                .chain(rewrites)
                .map(|(rewrite, kind)| CodeAction {
                    server_id: PHP_ACTIONS,
                    range: snapshot.anchor_after(rewrite.range.start)
                        ..snapshot.anchor_before(rewrite.range.end),
                    lsp_action: LspAction::Action(Box::new(lsp::CodeAction {
                        title: rewrite.title,
                        kind: Some(kind),
                        data: Some(serde_json::json!({
                            "old": text[rewrite.range],
                            "new": rewrite.new,
                        })),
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
    ) -> Task<Result<ProjectTransaction>> {
        let mut transaction = ProjectTransaction::default();
        let applied = buffer.update(cx, |buffer, cx| {
            let (old, new) = old_and_new(&action)?;
            // The code may have changed while the menu was open.
            let current: String = buffer.text_for_range(action.range.clone()).collect();
            if current != old {
                return None;
            }
            buffer.finalize_last_transaction();
            buffer.start_transaction();
            buffer.edit([(action.range.clone(), new)], None, cx);
            buffer.end_transaction(cx);
            buffer.finalize_last_transaction().cloned()
        });
        if let Some(applied) = applied {
            transaction.0.insert(buffer, applied);
        }
        Task::ready(Ok(transaction))
    }
}

fn old_and_new(action: &CodeAction) -> Option<(String, String)> {
    let LspAction::Action(action) = &action.lsp_action else {
        return None;
    };
    let data = action.data.as_ref()?;
    let text = |key: &str| Some(data[key].as_str()?.to_string());
    Some((text("old")?, text("new")?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor::{MultiBufferOffset, code_context_menus::CodeContextMenu};
    use gpui::{TestAppContext, VisualTestContext};
    use language::{Language, LanguageConfig};
    use project::Project;
    use std::time::Duration;
    use util::path;
    use workspace::Workspace;

    fn settle(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }

    #[gpui::test]
    async fn changes_quotes_from_the_menu(cx: &mut TestAppContext) {
        let fs = fs::FakeFs::new(cx.executor());
        cx.update(|cx| {
            let settings = settings::SettingsStore::test(cx);
            cx.set_global(settings);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
            init(cx);
        });
        let before = "<?php\n$a = 'one';\n";
        fs.insert_tree(path!("/shop"), serde_json::json!({ "a.php": before }))
            .await;
        let project = Project::test(fs, [path!("/shop").as_ref()], cx).await;
        let buffer = project
            .update(cx, |project, cx| {
                project.open_local_buffer(path!("/shop/a.php"), cx)
            })
            .await
            .unwrap();
        let php = Arc::new(Language::new(
            LanguageConfig {
                name: "PHP".into(),
                ..LanguageConfig::default()
            },
            Some(tree_sitter_php::LANGUAGE_PHP.into()),
        ));
        buffer.update(cx, |buffer, cx| buffer.set_language(Some(php), cx));
        let window = cx.add_window({
            let project = project.clone();
            move |window, cx| Workspace::test_new(project, window, cx)
        });
        let workspace = window.root(cx).unwrap();
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        let editor = workspace.update_in(cx, |workspace, window, cx| {
            let editor = cx.new(|cx| Editor::for_buffer(buffer, Some(project), window, cx));
            workspace.add_item_to_active_pane(Box::new(editor.clone()), None, true, window, cx);
            editor
        });
        settle(cx);
        editor.update_in(cx, |editor, window, cx| {
            let at = MultiBufferOffset(before.find("ne").unwrap());
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([at..at])
            });
        });
        settle(cx);
        editor.update_in(cx, |editor, window, cx| {
            let toggle = editor::actions::ToggleCodeActions {
                deployed_from: None,
                quick_launch: false,
            };
            editor.toggle_code_actions(&toggle, window, cx);
        });
        settle(cx);
        editor.update(cx, |editor, _| {
            let menu = editor.context_menu().borrow();
            let Some(CodeContextMenu::CodeActions(menu)) = menu.as_ref() else {
                panic!("no menu");
            };
            let labels: Vec<_> = (0..)
                .map_while(|ix| menu.actions.get(ix))
                .map(|item| item.label())
                .collect();
            assert_eq!(
                labels,
                [
                    "Replace quotes with double quotes",
                    "Split the string here",
                    "Replace with a nowdoc",
                    "Add to Agent Context",
                ]
            );
        });
        let applied = editor.update_in(cx, |editor, window, cx| {
            let confirm = editor::actions::ConfirmCodeAction { item_ix: Some(0) };
            editor.confirm_code_action(&confirm, window, cx)
        });
        applied.unwrap().await.unwrap();
        let text = |cx: &mut VisualTestContext| editor.read_with(cx, |editor, cx| editor.text(cx));
        assert_eq!(text(cx), "<?php\n$a = \"one\";\n");
        editor.update_in(cx, |editor, window, cx| {
            editor.undo(&Default::default(), window, cx)
        });
        assert_eq!(text(cx), before);
    }
}
