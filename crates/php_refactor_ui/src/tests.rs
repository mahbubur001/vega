use std::{sync::Arc, time::Duration};

use editor::{CodeActionProvider as _, Editor};
use fs::{FakeFs, Fs};
use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use language::{Language, LanguageConfig, LanguageMatcher, ToOffset as _};
use project::{LspAction, Project};
use serde_json::json;
use settings::SettingsStore;
use util::path;
use workspace::{MultiWorkspace, Workspace};

use crate::{
    PhpRefactorings,
    dialog::{RefactorDialog, Row, State},
};

struct Opened {
    fs: Arc<FakeFs>,
    project: Entity<Project>,
    workspace: Entity<Workspace>,
}

async fn open(files: serde_json::Value, cx: &mut TestAppContext) -> (Opened, VisualTestContext) {
    let fs = FakeFs::new(cx.executor());
    cx.update(|cx| {
        let settings = SettingsStore::test(cx);
        cx.set_global(settings);
        theme_settings::init(theme::LoadThemes::JustBase, cx);
        <dyn Fs>::set_global(fs.clone(), cx);
        editor::init(cx);
        crate::init(cx);
    });
    fs.insert_tree(path!("/shop"), files).await;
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
    let cx = VisualTestContext::from_window(window.into(), cx);
    (
        Opened {
            fs,
            project,
            workspace,
        },
        cx,
    )
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..10 {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    }
}

/// Opens the file, picks the entry for the code `at`, and gives its dialog.
async fn choose(
    opened: &Opened,
    file: &str,
    at: &str,
    title: &str,
    cx: &mut VisualTestContext,
) -> Entity<RefactorDialog> {
    let buffer = opened
        .project
        .update(cx, |project, cx| project.open_local_buffer(file, cx))
        .await
        .unwrap();
    opened.workspace.update_in(cx, |workspace, window, cx| {
        let project = opened.project.clone();
        let editor = cx.new(|cx| Editor::for_buffer(buffer.clone(), Some(project), window, cx));
        workspace.add_item_to_active_pane(Box::new(editor), None, true, window, cx);
    });
    settle(cx);
    let provider = PhpRefactorings {
        project: opened.project.clone(),
    };
    let anchor = buffer.read_with(cx, |buffer, _| {
        let offset = buffer.text().find(at).unwrap();
        assert_eq!(buffer.anchor_after(offset).to_offset(buffer), offset);
        buffer.anchor_after(offset)
    });
    let actions = cx
        .update(|window, cx| provider.code_actions(&buffer, anchor..anchor, window, cx))
        .await
        .unwrap();
    let action = actions
        .into_iter()
        .find(|action| match &action.lsp_action {
            LspAction::Action(action) => action.title == title,
            _ => false,
        })
        .unwrap();
    cx.update(|window, cx| provider.apply_code_action(buffer, action, true, window, cx))
        .await
        .unwrap();
    settle(cx);
    opened
        .workspace
        .read_with(cx, |workspace, cx| workspace.active_modal(cx))
        .unwrap()
}

fn type_value(dialog: &Entity<RefactorDialog>, value: &str, cx: &mut VisualTestContext) {
    dialog.update_in(cx, |dialog, window, cx| {
        dialog.inputs[0].update(cx, |input, cx| input.set_text(value, window, cx))
    });
    settle(cx);
}

#[gpui::test]
async fn moves_a_class(cx: &mut TestAppContext) {
    let (opened, mut cx) = open(
        json!({
            "composer.json": r#"{"autoload": {"psr-4": {"App\\": "src/"}}}"#,
            "src": {
                "Item.php": "<?php\nnamespace App;\nclass Item {}\n",
                "Shop.php": "<?php\nnamespace App;\nnew Item;\n",
                "Other.php": "<?php\nnamespace App;\nnew Thing;\n",
            },
            "vendor": { "a.php": "<?php\nnew \\App\\Item;\n" },
        }),
        cx,
    )
    .await;
    let cx = &mut cx;
    let file = path!("/shop/src/Item.php");
    let dialog = choose(&opened, file, "Item {", "Move or rename class…", cx).await;
    dialog.read_with(cx, |dialog, _| {
        let State::Problem(problem) = &dialog.state else {
            panic!("the name is still the same");
        };
        assert_eq!(problem.as_ref(), "That is its name already");
    });

    type_value(&dialog, "App\\Models\\Product", cx);
    dialog.read_with(cx, |dialog, _| {
        assert!(matches!(dialog.state, State::Ready(_)));
        assert!(dialog.rows.contains(&Row::Old("new Item;".into())));
        assert!(dialog.rows.contains(&Row::New("new Product;".into())));
        assert!(
            dialog
                .rows
                .contains(&Row::New("src/Models/Product.php".into()))
        );
    });
    cx.dispatch_action(menu::Confirm);
    settle(cx);

    let read = |path: &'static str| {
        let fs = opened.fs.clone();
        async move { fs.load(path.as_ref()).await.unwrap() }
    };
    assert_eq!(
        read(path!("/shop/src/Models/Product.php")).await,
        "<?php\nnamespace App\\Models;\nclass Product {}\n"
    );
    assert_eq!(
        read(path!("/shop/src/Shop.php")).await,
        "<?php\nnamespace App;\n\nuse App\\Models\\Product;\nnew Product;\n"
    );
    assert!(!opened.fs.is_file(file.as_ref()).await);
    assert!(
        read(path!("/shop/vendor/a.php"))
            .await
            .contains("App\\Item")
    );
    opened.workspace.read_with(cx, |workspace, cx| {
        assert!(workspace.active_modal::<RefactorDialog>(cx).is_none());
    });
}

#[gpui::test]
async fn does_nothing_when_a_file_changed_meanwhile(cx: &mut TestAppContext) {
    let (opened, mut cx) = open(
        json!({
            "Item.php": "<?php\nclass Item {}\n",
            "Shop.php": "<?php\nnew Item;\n",
        }),
        cx,
    )
    .await;
    let cx = &mut cx;
    let file = path!("/shop/Item.php");
    let dialog = choose(&opened, file, "Item {", "Move or rename class…", cx).await;
    type_value(&dialog, "Product", cx);
    opened
        .fs
        .insert_file(
            path!("/shop/Shop.php"),
            b"<?php\n// new\nnew Item;\n".to_vec(),
        )
        .await;
    settle(cx);
    cx.dispatch_action(menu::Confirm);
    settle(cx);
    dialog.read_with(cx, |dialog, _| {
        let State::Problem(problem) = &dialog.state else {
            panic!("it should say what is wrong");
        };
        assert!(problem.contains("Shop.php has changed"), "{problem}");
    });
    let text = opened.fs.load(file.as_ref()).await.unwrap();
    assert_eq!(text, "<?php\nclass Item {}\n");
}

const SHOP: &str = "<?php
class Shop {
	const TAX = 5;

	public function total( $sum ) {
		$rate = self::TAX;
		return $sum + $rate;
	}

	public static function unused() {}
}
";

#[gpui::test]
async fn changes_a_signature(cx: &mut TestAppContext) {
    let (opened, mut cx) = open(
        json!({ "Shop.php": SHOP, "use.php": "<?php\n( new Shop )->total( 1 );\n" }),
        cx,
    )
    .await;
    let cx = &mut cx;
    let file = path!("/shop/Shop.php");
    let dialog = choose(&opened, file, "total(", "Change signature…", cx).await;
    dialog.read_with(cx, |dialog, cx| {
        assert_eq!(dialog.inputs[0].read(cx).text(cx), "$sum");
    });
    type_value(&dialog, "$items, $sum", cx);
    cx.dispatch_action(menu::Confirm);
    settle(cx);
    let text = opened.fs.load(file.as_ref()).await.unwrap();
    assert!(text.contains("total( $items, $sum )"), "{text}");
    let text = opened
        .fs
        .load(path!("/shop/use.php").as_ref())
        .await
        .unwrap();
    assert_eq!(text, "<?php\n( new Shop )->total( null, 1 );\n");
}

#[gpui::test]
async fn deletes_only_what_is_unused(cx: &mut TestAppContext) {
    let (opened, mut cx) = open(
        json!({
            "Shop.php": SHOP,
            "Old.php": "<?php\nclass Old {}\n",
            "use.php": "<?php\n( new Shop )->total( 1 );\n",
        }),
        cx,
    )
    .await;
    let cx = &mut cx;
    let file = path!("/shop/Shop.php");
    let dialog = choose(&opened, file, "total(", "Safe delete…", cx).await;
    dialog.read_with(cx, |dialog, _| {
        assert_eq!(
            dialog.rows,
            [Row::Blocker("use.php:2  ( new Shop )->total( 1 );".into())]
        );
    });
    cx.dispatch_action(menu::Confirm);
    settle(cx);
    assert_eq!(opened.fs.load(file.as_ref()).await.unwrap(), SHOP);
    cx.dispatch_action(menu::Cancel);
    settle(cx);

    choose(&opened, file, "unused(", "Safe delete…", cx).await;
    cx.dispatch_action(menu::Confirm);
    settle(cx);
    let text = opened.fs.load(file.as_ref()).await.unwrap();
    assert!(!text.contains("unused") && text.contains("total"), "{text}");

    let old = path!("/shop/Old.php");
    choose(&opened, old, "Old {", "Safe delete…", cx).await;
    cx.dispatch_action(menu::Confirm);
    settle(cx);
    assert!(!opened.fs.is_file(old.as_ref()).await);
}

#[gpui::test]
async fn inlines_a_variable(cx: &mut TestAppContext) {
    let (opened, mut cx) = open(json!({ "Shop.php": SHOP }), cx).await;
    let cx = &mut cx;
    let file = path!("/shop/Shop.php");
    choose(&opened, file, "$rate =", "Inline $rate…", cx).await;
    cx.dispatch_action(menu::Confirm);
    settle(cx);
    let text = opened.fs.load(file.as_ref()).await.unwrap();
    assert!(text.contains("\t\treturn $sum + self::TAX;"), "{text}");
    assert!(!text.contains("$rate"));
}

#[test]
fn offers_what_fits() {
    let titles = |at: &str| -> Vec<String> {
        crate::kinds::offers(SHOP, SHOP.find(at).unwrap())
            .into_iter()
            .map(|(_, title)| title)
            .collect()
    };
    assert_eq!(titles("Shop {"), ["Move or rename class…", "Safe delete…"]);
    assert_eq!(
        titles("TAX ="),
        ["Inline constant…", "Move to another class…", "Safe delete…"]
    );
    assert_eq!(
        titles("unused"),
        [
            "Change signature…",
            "Inline method…",
            "Move to another class…",
            "Safe delete…"
        ]
    );
    assert!(titles("$sum +").is_empty());
}
