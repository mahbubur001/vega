use std::{sync::Arc, time::Duration};

use editor::{Editor, code_context_menus::CodeContextMenu};
use fs::{FakeFs, Fs};
use futures::StreamExt as _;
use gpui::{AppContext as _, Entity, TestAppContext, VisualContext as _, VisualTestContext};
use language::{FakeLspAdapter, Language, LanguageConfig, LanguageMatcher};
use project::Project;
use serde_json::json;
use settings::SettingsStore;
use util::path;
use workspace::{MultiWorkspace, Workspace};

use crate::{FixProblem, InspectProject, inspect::Group, view::InspectionsView};

async fn open(
    files: serde_json::Value,
    cx: &mut TestAppContext,
) -> (Entity<Workspace>, VisualTestContext) {
    let fs = FakeFs::new(cx.executor());
    cx.update(|cx| {
        let settings = SettingsStore::test(cx);
        cx.set_global(settings);
        theme_settings::init(theme::LoadThemes::JustBase, cx);
        <dyn Fs>::set_global(fs.clone(), cx);
        editor::init(cx);
        spelling::init(cx);
        php_actions::init(cx);
        crate::init(cx);
    });
    fs.insert_tree(path!("/shop"), files).await;
    let project = Project::test(fs, [path!("/shop").as_ref()], cx).await;
    project.read_with(cx, |project, _| {
        project.languages().add(Arc::new(Language::new(
            LanguageConfig {
                name: "PHP".into(),
                matcher: Arc::new(LanguageMatcher {
                    path_suffixes: vec!["php".into()],
                    ..Default::default()
                }),
                ..Default::default()
            },
            Some(tree_sitter_php::LANGUAGE_PHP.into()),
        )))
    });
    let window = cx.add_window(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace = window
        .read_with(cx, |windows, _| windows.workspace().clone())
        .unwrap();
    (workspace, VisualTestContext::from_window(window.into(), cx))
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..40 {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    }
}

const PROBLEM: &str = "<?php\nfunction total() {\n\t$unused = 1;\n\treturn 2;\n}\n";

#[gpui::test]
async fn lists_the_problems_of_the_project(cx: &mut TestAppContext) {
    let (workspace, mut cx) = open(
        json!({
            "a.php": PROBLEM,
            "fine.php": "<?php\nreturn 1;\n",
            "vendor": { "library.php": PROBLEM },
        }),
        cx,
    )
    .await;
    let cx = &mut cx;
    settle(cx);
    workspace.update_in(cx, |workspace, window, cx| {
        let pane = workspace.active_pane().clone();
        window.focus(&gpui::Focusable::focus_handle(pane.read(cx), cx), cx);
    });
    settle(cx);
    cx.dispatch_action(InspectProject);
    settle(cx);
    let view = workspace
        .read_with(cx, |workspace, cx| {
            workspace.item_of_type::<InspectionsView>(cx)
        })
        .unwrap();
    view.read_with(cx, |view, _| {
        assert_eq!(view.progress, None);
        assert_eq!(view.failures, Vec::<gpui::SharedString>::new());
        let found: Vec<_> = view
            .items
            .iter()
            .map(|item| (item.path.path.as_unix_str(), item.point.row, item.group))
            .collect();
        assert_eq!(found, [("a.php", 2, Group::Warning)]);
    });

    // The first row is the group.
    cx.focus(&view);
    cx.dispatch_action(menu::SelectNext);
    cx.dispatch_action(menu::SelectNext);
    cx.dispatch_action(menu::Confirm);
    settle(cx);
    let editor = workspace
        .read_with(cx, |workspace, cx| workspace.active_item_as::<Editor>(cx))
        .unwrap();
    editor.update(cx, |editor, cx| {
        let snapshot = editor.display_snapshot(cx);
        let cursor = editor.selections.newest::<language::Point>(&snapshot);
        assert_eq!(cursor.start, language::Point::new(2, 1));
    });
}

#[gpui::test]
async fn fixes_a_problem_from_the_list(cx: &mut TestAppContext) {
    let two = "<?php\nfunction total() {\n\t$unused = 1;\n\t$other = 1;\n\treturn 2;\n}\n";
    let (workspace, mut cx) = open(json!({ "a.php": two, "b.php": PROBLEM }), cx).await;
    let cx = &mut cx;
    settle(cx);
    cx.dispatch_action(InspectProject);
    settle(cx);
    let view = workspace
        .read_with(cx, |workspace, cx| {
            workspace.item_of_type::<InspectionsView>(cx)
        })
        .unwrap();
    let places = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            let mut places: Vec<_> = view
                .items
                .iter()
                .map(|item| (item.path.path.as_unix_str().to_string(), item.point.row))
                .collect();
            places.sort();
            places
        })
    };
    let place = |file: &str, row| (file.to_string(), row);
    assert_eq!(
        places(cx),
        [place("a.php", 2), place("a.php", 3), place("b.php", 2)]
    );

    // The first row is the group.
    cx.focus(&view);
    cx.dispatch_action(menu::SelectNext);
    cx.dispatch_action(menu::SelectNext);
    cx.dispatch_action(FixProblem);
    settle(cx);
    let editor = workspace
        .read_with(cx, |workspace, cx| workspace.active_item_as::<Editor>(cx))
        .unwrap();
    editor.update(cx, |editor, _| {
        let menu = editor.context_menu().borrow();
        let Some(CodeContextMenu::CodeActions(menu)) = menu.as_ref() else {
            panic!("no menu");
        };
        assert_eq!(
            menu.actions.get(0).unwrap().label(),
            "Remove unused variable '$unused'"
        );
    });
    let applied = editor.update_in(cx, |editor, window, cx| {
        let confirm = editor::actions::ConfirmCodeAction { item_ix: Some(0) };
        editor.confirm_code_action(&confirm, window, cx)
    });
    applied.unwrap().await.unwrap();
    settle(cx);
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.text(cx)),
        two.replace("\t$unused = 1;\n", "")
    );
    // The other problem moved up a line, and the other file is untouched.
    assert_eq!(places(cx), [place("a.php", 2), place("b.php", 2)]);

    editor.update_in(cx, |editor, window, cx| {
        editor.undo(&Default::default(), window, cx)
    });
    settle(cx);
    assert_eq!(places(cx).len(), 3);
}

#[gpui::test]
async fn checks_open_files_while_typing(cx: &mut TestAppContext) {
    let (workspace, mut cx) = open(json!({ "a.php": PROBLEM }), cx).await;
    let cx = &mut cx;
    let project = workspace.read_with(cx, |workspace, _| workspace.project().clone());
    let buffer = project
        .update(cx, |project, cx| {
            project.open_local_buffer(path!("/shop/a.php"), cx)
        })
        .await
        .unwrap();
    workspace.update_in(cx, |workspace, window, cx| {
        let editor =
            cx.new(|cx| Editor::for_buffer(buffer.clone(), Some(project.clone()), window, cx));
        workspace.add_item_to_active_pane(Box::new(editor), None, true, window, cx);
    });
    settle(cx);
    let messages = |cx: &mut VisualTestContext| {
        buffer.read_with(cx, |buffer, _| {
            buffer
                .buffer_diagnostics(None)
                .iter()
                .map(|entry| entry.diagnostic.message.as_str().to_string())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(
        messages(cx),
        ["Unused variable '$unused'. Its value is never read."]
    );
    let warnings = |cx: &mut VisualTestContext| {
        project.read_with(cx, |project, cx| {
            project.diagnostic_summary(false, cx).warning_count
        })
    };
    assert_eq!(warnings(cx), 1);

    buffer.update(cx, |buffer, cx| {
        let at = buffer.text().find("2;").unwrap();
        buffer.edit([(at..at + 1, "$unused")], None, cx)
    });
    settle(cx);
    assert_eq!(messages(cx), Vec::<String>::new());
    assert_eq!(warnings(cx), 0);
}

#[gpui::test]
async fn asks_intelephense_about_every_file(cx: &mut TestAppContext) {
    let config = r#"{"intelephense": true, "own_checks": false}"#;
    let (workspace, mut cx) = open(
        json!({
            ".vega": { "php.json": config },
            "a.php": "<?php\nnope();\n",
            "b.php": "<?php\nreturn 1;\n",
        }),
        cx,
    )
    .await;
    let cx = &mut cx;
    let languages = workspace.read_with(cx, |workspace, cx| {
        workspace.project().read(cx).languages().clone()
    });
    let mut servers = languages.register_fake_lsp(
        "PHP",
        FakeLspAdapter {
            name: "intelephense",
            initializer: Some(Box::new(|server| {
                let client = server.server.clone();
                server.handle_notification::<lsp::notification::DidOpenTextDocument, _>(
                    move |opened, _| {
                        let document = opened.text_document;
                        let diagnostics = document
                            .text
                            .contains("nope")
                            .then(|| lsp::Diagnostic {
                                range: lsp::Range::new(
                                    lsp::Position::new(1, 0),
                                    lsp::Position::new(1, 4),
                                ),
                                severity: Some(lsp::DiagnosticSeverity::ERROR),
                                message: lsp::DiagnosticMessage::from("Undefined function"),
                                ..Default::default()
                            })
                            .into_iter()
                            .collect();
                        client
                            .notify::<lsp::notification::PublishDiagnostics>(
                                lsp::PublishDiagnosticsParams {
                                    uri: document.uri,
                                    diagnostics,
                                    version: None,
                                },
                            )
                            .unwrap();
                    },
                );
            })),
            ..Default::default()
        },
    );
    cx.dispatch_action(InspectProject);
    // Starting and reading the project take it 15 seconds.
    for _ in 0..8 {
        settle(cx);
    }
    assert!(servers.next().await.is_some());
    let view = workspace
        .read_with(cx, |workspace, cx| {
            workspace.item_of_type::<InspectionsView>(cx)
        })
        .unwrap();
    view.read_with(cx, |view, _| {
        assert_eq!(view.progress, None);
        assert_eq!(view.failures, Vec::<gpui::SharedString>::new());
        let found: Vec<_> = view
            .items
            .iter()
            .map(|item| {
                (
                    item.path.path.as_unix_str(),
                    item.message.as_ref(),
                    item.group,
                )
            })
            .collect();
        assert_eq!(found, [("a.php", "Undefined function", Group::Error)]);
    });
}

/// `PHP_REPORT=~/project cargo test -p vega_inspections real_linters -- --ignored --nocapture`,
/// with `PHPSTAN` and `PHPCS` as their paths.
#[gpui::test]
#[ignore = "needs PHPStan and PHP_CodeSniffer"]
async fn runs_the_real_linters(cx: &mut TestAppContext) {
    use crate::linters::{code_sniffer, phpstan};
    cx.executor().allow_parking();
    let root = std::path::PathBuf::from(std::env::var("PHP_REPORT").unwrap());
    let linters = php_settings::config::Linters {
        phpstan: std::env::var("PHPSTAN").ok().map(Into::into),
        code_sniffer: std::env::var("PHPCS").ok().map(Into::into),
    };
    let config = php_settings::PhpConfig::default();
    let fs = fs::RealFs::new(None, cx.executor());
    for name in ["PHPStan", "PHP_CodeSniffer"] {
        let started = std::time::Instant::now();
        let report = if name == "PHPStan" {
            phpstan(&root, &config, &linters, fs.as_ref()).await
        } else {
            code_sniffer(&root, &config, &linters, fs.as_ref()).await
        };
        match report {
            Ok(report) => println!(
                "{name}: {} problems, {:?}, {:?}, first {:?}",
                report.findings.len(),
                report.failures,
                started.elapsed(),
                report.findings.first()
            ),
            Err(error) => println!("{name}: {error}"),
        }
    }
}

#[gpui::test]
async fn copes_with_very_many_problems(cx: &mut TestAppContext) {
    let (workspace, mut cx) = open(json!({ "a.php": PROBLEM }), cx).await;
    let cx = &mut cx;
    cx.dispatch_action(InspectProject);
    settle(cx);
    let view = workspace
        .read_with(cx, |workspace, cx| {
            workspace.item_of_type::<InspectionsView>(cx)
        })
        .unwrap();
    view.update(cx, |view, cx| {
        let first = view.items[0].clone();
        // What PHP_CodeSniffer finds in a plugin of 600 files.
        let many = (0..210_000)
            .map(|ix| crate::inspect::Item {
                point: language::Point::new(ix, 0),
                message: "Tabs".into(),
                group: Group::Style,
                origin: crate::inspect::Origin::Linter,
                ..first.clone()
            })
            .collect();
        let started = std::time::Instant::now();
        view.add(many, cx);
        println!("adding: {:?}", started.elapsed());
        let started = std::time::Instant::now();
        view.replace(&first.path, Vec::new(), cx);
        println!("one file again: {:?}", started.elapsed());
        assert_eq!(view.items.len(), 210_000);
    });
}
