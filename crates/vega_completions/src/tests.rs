use std::{sync::Arc, time::Duration};

use editor::{Editor, actions::ConfirmCompletion};
use fs::{FakeFs, Fs};
use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use language::{Language, LanguageConfig, LanguageMatcher};
use project::Project;
use serde_json::json;
use settings::SettingsStore;
use util::path;
use workspace::{MultiWorkspace, Workspace};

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
        release_channel::init("0.0.0".parse().unwrap(), cx);
        editor::init(cx);
        crate::init(cx);
    });
    fs.insert_tree(path!("/shop"), files).await;
    fs.insert_tree(
        php_settings::stubs::stubs_dir(),
        json!({ "standard": { "a.php": "<?php\n/** Replaces. */\nfunction str_replace(string $search, &$count = null): string {}\nfunction time(): int {}" } }),
    )
    .await;
    fs.insert_tree(
        path!("/wordpress"),
        json!({ "wp-includes": { "f.php": "<?php\n/**\n * @param string $text\n * @return string\n */\nfunction force_balance_tags( $text ) {}" } }),
    )
    .await;
    let project = Project::test(fs.clone(), [path!("/shop").as_ref()], cx).await;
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
    let window = cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = window
        .read_with(cx, |windows, _| windows.workspace().clone())
        .unwrap();
    (workspace, VisualTestContext::from_window(window.into(), cx))
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..10 {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    }
}

/// An editor with the cursor at the end of `code`.
async fn edit(
    workspace: &Entity<Workspace>,
    code: &str,
    cx: &mut VisualTestContext,
) -> Entity<Editor> {
    let editor = workspace
        .update_in(cx, |workspace, window, cx| {
            workspace.open_abs_path(
                path!("/shop/a.php").into(),
                workspace::OpenOptions::default(),
                window,
                cx,
            )
        })
        .await
        .unwrap()
        .downcast::<Editor>()
        .unwrap();
    editor.update_in(cx, |editor, window, cx| {
        editor.set_text(code, window, cx);
        editor.move_to_end(&Default::default(), window, cx);
        window.focus(&gpui::Focusable::focus_handle(editor, cx), cx);
    });
    settle(cx);
    editor
}

/// The rows as they are shown: the name with its parameters, and the type.
fn rows(editor: &Entity<Editor>, cx: &mut VisualTestContext) -> Vec<String> {
    editor.update(cx, |editor, _| {
        editor
            .current_completions()
            .unwrap_or_default()
            .iter()
            .map(|completion| completion.label.text.clone())
            .collect()
    })
}

fn config() -> serde_json::Value {
    json!({ "php.json": format!("{{\"include_paths\": [{:?}]}}", path!("/wordpress")) })
}

#[gpui::test]
async fn suggests_keywords_and_functions(cx: &mut TestAppContext) {
    let (workspace, mut cx) = open(
        json!({
            ".vega": config(),
            "a.php": "<?php\n",
            "b.php": "<?php\nfunction format_price( float $price ): string {}\nclass A { function forbidden() {} }",
        }),
        cx,
    )
    .await;
    let cx = &mut cx;
    let editor = edit(&workspace, "<?php\nfunction forth( $a ) {}\n", cx).await;
    cx.simulate_input("for");
    settle(cx);
    let rows = rows(&editor, cx);
    for row in [
        "for",
        "foreach",
        "format_price(price: float)",
        "force_balance_tags(text: string)",
        "forth(a)",
    ] {
        assert!(rows.iter().any(|have| have == row), "{row}: {rows:?}");
    }
    assert!(!rows.iter().any(|row| row.starts_with("forbidden")));

    cx.simulate_input("ce");
    settle(cx);
    editor.update_in(cx, |editor, window, cx| {
        editor
            .confirm_completion(&ConfirmCompletion::default(), window, cx)
            .unwrap()
            .detach();
    });
    settle(cx);
    cx.simulate_input("$x");
    editor.update(cx, |editor, cx| {
        assert_eq!(
            editor.text(cx),
            "<?php\nfunction forth( $a ) {}\nforce_balance_tags( $x )"
        );
    });
}

#[gpui::test]
async fn puts_the_cursor_into_a_keyword(cx: &mut TestAppContext) {
    let (workspace, mut cx) = open(json!({ "a.php": "<?php\n" }), cx).await;
    let cx = &mut cx;
    let editor = edit(&workspace, "<?php\n", cx).await;
    cx.simulate_input("foreac");
    settle(cx);
    editor.update_in(cx, |editor, window, cx| {
        editor
            .confirm_completion(&ConfirmCompletion::default(), window, cx)
            .unwrap()
            .detach();
    });
    settle(cx);
    cx.simulate_input("$a");
    editor.update(cx, |editor, cx| {
        assert_eq!(editor.text(cx), "<?php\nforeach ($a)");
    });
}

/// With the real WordPress and PHP stubs of this computer:
/// `WORDPRESS=folder STUBS=folder cargo test -p vega_completions -- --ignored --nocapture`
#[gpui::test]
#[ignore]
async fn is_fast_enough(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let mut all = Vec::new();
    for folder in ["WORDPRESS", "STUBS"] {
        let mut folders = vec![std::path::PathBuf::from(std::env::var(folder).unwrap())];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|extension| extension == "php") {
                    let text = std::fs::read_to_string(path).unwrap_or_default();
                    all.extend(php_completion::functions(&text, "8.4"));
                }
            }
        }
    }
    println!("{} functions", all.len());
    let functions = [Arc::new(crate::store::Functions::new(all))];
    let long = "\tfunction a() { $a = b( 1 ); }\n".repeat(3000);
    let text = format!("<?php\nclass A {{\n{long}\n}}\nfor");
    let buffer = cx.new(|cx| language::Buffer::local(text, cx));
    let snapshot = buffer.read_with(cx, |buffer, _| buffer.snapshot());
    let end = snapshot.anchor_before(snapshot.len());
    let started = std::time::Instant::now();
    let found = crate::php::suggestions(&snapshot, end, &functions);
    println!(
        "{:?} for a file of {} bytes",
        started.elapsed(),
        snapshot.len()
    );
    for completion in found.completions.iter().skip(45).take(14) {
        println!(
            "  {} → {:?}",
            completion.label.text, completion.documentation
        );
    }
}

async fn expand(
    typed: &str,
    code: &str,
    cx: &mut VisualTestContext,
    workspace: &Entity<Workspace>,
) -> String {
    let editor = edit(workspace, code, cx).await;
    cx.simulate_input(typed);
    settle(cx);
    editor.update_in(cx, |editor, window, cx| {
        if let Some(task) = editor.confirm_completion(&ConfirmCompletion::default(), window, cx) {
            task.detach();
        }
    });
    settle(cx);
    editor.update(cx, |editor, cx| editor.text(cx))
}

#[gpui::test]
async fn expands_live_templates(cx: &mut TestAppContext) {
    let (workspace, mut cx) = open(json!({ "a.php": "<?php\n" }), cx).await;
    let cx = &mut cx;
    assert_eq!(
        expand("fore", "<?php\n", cx, &workspace).await,
        "<?php\nforeach ( as $value) {\n\t\n}"
    );
    assert_eq!(
        expand("wpexit", "<?php\n", cx, &workspace).await,
        "<?php\nif (!defined('ABSPATH')) {\n\texit;\n}\n"
    );
    assert_eq!(
        expand(
            "pubf",
            "<?php\nclass A {\n\tpublic $a = array( 'b' );\n",
            cx,
            &workspace
        )
        .await,
        "<?php\nclass A {\n\tpublic $a = array( 'b' );\n\tpublic function (  ) {\n\t\t\n\t}"
    );
    // Behind a value.
    assert_eq!(
        expand(
            "$a->b( 1 ).isse",
            "<?php\nfunction c() {\n\td( $e );\n\t",
            cx,
            &workspace
        )
        .await,
        "<?php\nfunction c() {\n\td( $e );\n\tif ( isset( $a->b( 1 ) ) ) {\n\t\t\n\t}"
    );
    // Not in a function, and not in text.
    let text = expand("pubf", "<?php\nfunction a() { ", cx, &workspace).await;
    assert!(text.ends_with("{ pubf"), "{text}");
    let text = expand("fore", "<?php\n$a = 'b ", cx, &workspace).await;
    assert!(text.ends_with("'b fore"), "{text}");
}

#[gpui::test]
async fn edits_templates_in_the_window(cx: &mut TestAppContext) {
    let (workspace, mut cx) = open(json!({ "a.php": "<?php\n" }), cx).await;
    let cx = &mut cx;
    cx.update(|_, cx| crate::window::open(cx));
    settle(cx);
    let opened = cx.update(|_, cx| {
        cx.windows()
            .into_iter()
            .find_map(|window| window.downcast::<crate::window::TemplatesWindow>())
            .unwrap()
    });
    let count = opened.read_with(cx, |this, _| this.draft.len()).unwrap();
    opened
        .update(cx, |this, window, cx| {
            this.add(window, cx);
            assert_eq!(this.draft.len(), count + 1);
            // Nothing typed yet.
            this.apply(false, window, cx);
        })
        .unwrap();
    settle(cx);
    let store = cx.update(|_, cx| crate::templates::TemplateStore::global(cx));
    assert_eq!(
        store.read_with(cx, |store, _| store.templates().len()),
        count
    );
    {
        let cx = &mut VisualTestContext::from_window(opened.into(), cx);
        opened
            .update(cx, |this, window, cx| {
                window.focus(&gpui::Focusable::focus_handle(this.text.read(cx), cx), cx);
            })
            .unwrap();
        cx.simulate_input("mine( X )");
        settle(cx);
        opened
            .update(cx, |this, window, cx| {
                let ix = this.selected.unwrap();
                assert_eq!(this.draft[ix].text, "mine( X )");
                this.draft[ix].abbreviation = "mymine".into();
                this.select(Some(ix), window, cx);
            })
            .unwrap();
        settle(cx);
        opened
            .update(cx, |this, window, cx| this.apply(true, window, cx))
            .unwrap();
        settle(cx);
    }
    let text = cx
        .update(|_, cx| <dyn Fs>::global(cx))
        .load(&crate::templates::templates_path())
        .await
        .unwrap();
    assert!(text.contains("mymine") && !text.contains("fore"), "{text}");
    assert_eq!(
        expand("mymin", "<?php\n", cx, &workspace).await,
        "<?php\nmine( X )"
    );
}
