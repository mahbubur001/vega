use super::*;
use editor::MultiBufferOffset;
use fs::{FakeFs, Fs};
use gpui::{TestAppContext, VisualTestContext};
use serde_json::json;
use util::path;

async fn open(
    text: &str,
    cx: &mut TestAppContext,
) -> (Arc<FakeFs>, Entity<Editor>, VisualTestContext) {
    let fs = FakeFs::new(cx.executor());
    cx.update(|cx| {
        let settings = SettingsStore::test(cx);
        cx.set_global(settings);
        theme_settings::init(theme::LoadThemes::JustBase, cx);
        <dyn Fs>::set_global(fs.clone(), cx);
        editor::init(cx);
        init(cx);
    });
    fs.insert_tree(path!("/shop"), json!({ "a.php": text }))
        .await;
    let project = Project::test(fs.clone(), [path!("/shop").as_ref()], cx).await;
    let buffer = project
        .update(cx, |project, cx| {
            project.open_local_buffer(path!("/shop/a.php"), cx)
        })
        .await
        .unwrap();
    buffer.update(cx, |buffer, cx| {
        buffer.set_language(Some(scan::tests::php()), cx)
    });
    let window = cx.add_window({
        let project = project.clone();
        move |window, cx| Workspace::test_new(project, window, cx)
    });
    let workspace = window.root(cx).unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let editor = workspace.update_in(&mut cx, |workspace, window, cx| {
        let editor = cx.new(|cx| Editor::for_buffer(buffer, Some(project), window, cx));
        workspace.add_item_to_active_pane(Box::new(editor.clone()), None, true, window, cx);
        editor
    });
    settle(&mut cx);
    (fs, editor, cx)
}

fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(DELAY * 2);
    cx.run_until_parked();
}

fn underlined(editor: &Entity<Editor>, cx: &mut VisualTestContext) -> Vec<String> {
    editor.update(cx, |editor, cx| {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        editor
            .text_highlights(HighlightKey::VegaTypo, cx)
            .map(|(_, ranges)| {
                ranges
                    .iter()
                    .map(|range| snapshot.text_for_range(range.clone()).collect())
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// Puts the cursor into `word`, opens the menu and returns its entries.
fn menu(editor: &Entity<Editor>, word: &str, cx: &mut VisualTestContext) -> Vec<String> {
    editor.update_in(cx, |editor, window, cx| {
        let at = editor.text(cx).find(word).unwrap() + 1;
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(at)..MultiBufferOffset(at)])
        });
    });
    settle(cx);
    editor.update_in(cx, |editor, window, cx| {
        assert!(
            editor.context_menu().borrow().is_none(),
            "a click opens no menu"
        );
        editor.toggle_code_actions(
            &editor::actions::ToggleCodeActions {
                deployed_from: None,
                quick_launch: false,
            },
            window,
            cx,
        );
    });
    settle(cx);
    editor.update(cx, |editor, _| {
        let menu = editor.context_menu().borrow();
        let Some(editor::code_context_menus::CodeContextMenu::CodeActions(menu)) = menu.as_ref()
        else {
            return Vec::new();
        };
        (0..)
            .map_while(|ix| menu.actions.get(ix))
            .map(|item| item.label())
            .collect()
    })
}

fn choose(editor: &Entity<Editor>, ix: usize, cx: &mut VisualTestContext) {
    let done = editor.update_in(cx, |editor, window, cx| {
        editor.confirm_code_action(
            &editor::actions::ConfirmCodeAction { item_ix: Some(ix) },
            window,
            cx,
        )
    });
    done.unwrap().detach();
    settle(cx);
}

#[gpui::test]
async fn corrects_a_word(cx: &mut TestAppContext) {
    let (_, editor, mut cx) = open("<?php\n// Users recieve mail.\n", cx).await;
    let cx = &mut cx;
    assert_eq!(underlined(&editor, cx), ["recieve"]);
    let entries = menu(&editor, "recieve", cx);
    assert_eq!(entries[0], "Change to 'receive'");
    assert_eq!(
        entries[entries.len() - 2..],
        ["Save 'recieve' to dictionary", "Add to Agent Context"]
    );
    choose(&editor, 0, cx);
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.text(cx)),
        "<?php\n// Users receive mail.\n"
    );
    assert_eq!(underlined(&editor, cx), Vec::<String>::new());
    editor.update_in(cx, |editor, window, cx| {
        editor.undo(&Default::default(), window, cx)
    });
    assert!(
        editor
            .read_with(cx, |editor, cx| editor.text(cx))
            .contains("recieve")
    );
}

#[gpui::test]
async fn saves_a_word_for_the_project(cx: &mut TestAppContext) {
    let (fs, editor, mut cx) = open("<?php\n// The zorbl and the wibblo.\n", cx).await;
    let cx = &mut cx;
    assert_eq!(underlined(&editor, cx), ["zorbl", "wibblo"]);
    let entries = menu(&editor, "zorbl", cx);
    choose(&editor, entries.len() - 2, cx);
    assert_eq!(underlined(&editor, cx), ["wibblo"]);
    let file = path!("/shop/.vega/dictionary.txt").as_ref();
    assert_eq!(fs.load(file).await.unwrap(), "zorbl\n");

    assert_eq!(menu(&editor, "zorbl", cx), Vec::<String>::new());

    // Someone else's word arrives, say with a `git pull`.
    fs.insert_file(file, b"wibblo\nzorbl\n".to_vec()).await;
    settle(cx);
    assert_eq!(underlined(&editor, cx), Vec::<String>::new());
}

#[gpui::test]
async fn offers_to_rename_a_name(cx: &mut TestAppContext) {
    let (_, editor, mut cx) = open("<?php\nfunction getAdress() {}\n", cx).await;
    let entries = menu(&editor, "Adress", &mut cx);
    assert!(
        entries.contains(&"Rename to 'getAddress'".to_string()),
        "{entries:?}"
    );
}

/// What the checker says about a real project:
/// `SPELLING_REPORT=~/dev/plugin cargo test -p spelling report -- --ignored --nocapture`
#[gpui::test]
#[ignore]
#[allow(clippy::print_stdout, clippy::disallowed_methods)]
fn report(cx: &mut TestAppContext) {
    let root = PathBuf::from(std::env::var("SPELLING_REPORT").unwrap());
    let accepted = std::env::var("SPELLING_ACCEPTED").unwrap_or_default();
    let speller = dictionary::test_speller(&accepted.split(',').collect::<Vec<_>>());
    let places = Places {
        comments: true,
        strings: true,
        names: true,
    };
    let files = std::process::Command::new("git")
        .args(["ls-files", "*.php"])
        .current_dir(&root)
        .output()
        .unwrap();
    let mut counts = collections::HashMap::<(String, String), usize>::default();
    let (mut spent, mut slowest, mut clean, mut total) = (Duration::ZERO, Duration::ZERO, 0, 0);
    for file in String::from_utf8(files.stdout).unwrap().lines() {
        if file.ends_with(".l10n.php") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(file)) else {
            continue;
        };
        let buffer = cx.new(|cx| Buffer::local(text, cx).with_language(scan::tests::php(), cx));
        cx.run_until_parked();
        let snapshot = buffer.read_with(cx, |buffer, _| buffer.snapshot());
        let start = std::time::Instant::now();
        let typos = scan::typos(&snapshot, &speller, places);
        spent += start.elapsed();
        slowest = slowest.max(start.elapsed());
        total += 1;
        clean += typos.is_empty() as usize;
        for typo in typos {
            let word: String = snapshot.text_for_range(typo.range).collect();
            *counts
                .entry((format!("{:?}", typo.place), word.to_lowercase()))
                .or_default() += 1;
        }
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by_key(|(word, count)| (std::cmp::Reverse(*count), word.clone()));
    println!("{total} files, {clean} without typos, {spent:?} in all, slowest {slowest:?}");
    for place in ["Comment", "Text", "Name"] {
        let words: Vec<_> = counts
            .iter()
            .filter(|((p, _), _)| p == place)
            .map(|((_, word), count)| format!("{word} {count}"))
            .collect();
        println!("{place}: {} words: {}", words.len(), words.join(", "));
    }
}

#[gpui::test]
async fn previews_a_correction(cx: &mut TestAppContext) {
    let (_, editor, mut cx) = open("<?php\n$seperator = 'recieve';\n", cx).await;
    let cx = &mut cx;
    cx.update(|_, cx| {
        cx.bind_keys([gpui::KeyBinding::new(
            "f1",
            editor::actions::ToggleCodeActionPreview,
            Some("Editor && showing_code_actions"),
        )])
    });
    for (word, title, new) in [
        ("recieve", "Change to 'receive'", "receive"),
        ("seperator", "Rename to '$separator'", "$separator"),
    ] {
        editor.update_in(cx, |editor, window, cx| {
            window.focus(&gpui::Focusable::focus_handle(editor, cx), cx)
        });
        let entries = menu(&editor, word, cx);
        assert_eq!(entries[0], title);
        // Draws the menu with the preview, then without it.
        cx.simulate_keystrokes("f1");
        cx.run_until_parked();
        assert!(cx.debug_bounds("code-action-preview").is_some());
        editor.update(cx, |editor, cx| {
            let menu = editor.context_menu().borrow();
            let Some(editor::code_context_menus::CodeContextMenu::CodeActions(menu)) =
                menu.as_ref()
            else {
                panic!("F1 closed the menu");
            };
            let Some(editor::code_context_menus::CodeActionsItem::CodeAction { action, provider }) =
                menu.actions.get(0)
            else {
                panic!("no action");
            };
            let preview = provider.preview(&menu.buffer, &action, cx).unwrap();
            assert_eq!(preview.edits[0].1, new);
        });
        cx.simulate_keystrokes("f1");
        cx.run_until_parked();
        assert!(cx.debug_bounds("code-action-preview").is_none());
        editor.update_in(cx, |editor, window, cx| {
            editor.cancel(&Default::default(), window, cx)
        });
        settle(cx);
    }
}

#[gpui::test]
async fn hovering_shows_the_typo_and_fixes_it(cx: &mut TestAppContext) {
    let (_, editor, mut cx) = open("<?php\n// one recieve two\n$b = 1;\n", cx).await;
    let cx = &mut cx;
    cx.update(|_, cx| {
        cx.bind_keys([
            gpui::KeyBinding::new("alt-shift-enter", editor::actions::ApplyHoverFix, None),
            gpui::KeyBinding::new(
                "alt-enter",
                editor::actions::ToggleCodeActions {
                    deployed_from: None,
                    quick_launch: false,
                },
                None,
            ),
        ])
    });
    let hover = |word: &str, cx: &mut VisualTestContext| {
        editor.update_in(cx, |editor, window, cx| {
            window.focus(&gpui::Focusable::focus_handle(editor, cx), cx);
            let at = MultiBufferOffset(editor.text(cx).find(word).unwrap() + 1);
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([at..at])
            });
            editor::hover_popover::hover(editor, &editor::actions::Hover, window, cx);
        });
        settle(cx);
        cx.debug_bounds("hover-fix").is_some()
    };
    assert!(!hover("two", cx));
    assert!(hover("recieve", cx));

    cx.simulate_keystrokes("alt-enter");
    settle(cx);
    assert!(cx.debug_bounds("hover-fix").is_none());
    editor.update_in(cx, |editor, window, cx| {
        assert!(editor.context_menu().borrow().is_some());
        editor.cancel(&Default::default(), window, cx);
    });

    assert!(hover("recieve", cx));
    cx.simulate_keystrokes("alt-shift-enter");
    settle(cx);
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.text(cx)),
        "<?php\n// one receive two\n$b = 1;\n"
    );
    assert!(cx.debug_bounds("hover-fix").is_none());

    // Away from the box, the key fixes what the cursor is on.
    editor.update_in(cx, |editor, window, cx| {
        editor.undo(&Default::default(), window, cx)
    });
    settle(cx);
    menu(&editor, "recieve", cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.cancel(&Default::default(), window, cx)
    });
    cx.simulate_keystrokes("alt-shift-enter");
    settle(cx);
    assert!(
        editor
            .read_with(cx, |editor, cx| editor.text(cx))
            .contains("receive")
    );
}

fn markdown() -> Arc<language::Language> {
    Arc::new(language::Language::new(
        language::LanguageConfig {
            name: "Markdown".into(),
            ..Default::default()
        },
        Some(tree_sitter_md::LANGUAGE.into()),
    ))
}

fn typos_in(
    text: &str,
    language: Option<Arc<language::Language>>,
    kind: TextKind,
    cx: &mut TestAppContext,
) -> Vec<String> {
    let buffer = cx.new(|cx| {
        let buffer = Buffer::local(text, cx);
        match language {
            Some(language) => buffer.with_language(language, cx),
            None => buffer,
        }
    });
    cx.run_until_parked();
    let snapshot = buffer.read_with(cx, |buffer, _| buffer.snapshot());
    let places = Places {
        comments: true,
        strings: true,
        names: true,
    };
    find_typos(&snapshot, &dictionary::test_speller(&[]), kind, places)
        .into_iter()
        .map(|typo| text[typo.range].to_string())
        .collect()
}

#[gpui::test]
fn checks_the_text_of_markdown(cx: &mut TestAppContext) {
    let text = "---\ntitle: Frnot matter\n---\n\n# A hedaing\n\nSome `codde` and [a lnik](./pathh.md).\n\n\
        - An itme\n\n| Colunm | b |\n|---|---|\n| cel | valeu |\n\n```php\n// recieve\n```\n\n    indnted code\n\n\
        [reff]: https://exmaple.com\n\n> A quoet\n";
    assert_eq!(
        typos_in(text, Some(markdown()), TextKind::Markdown, cx),
        ["hedaing", "lnik", "itme", "Colunm", "valeu", "quoet"]
    );
    // Another language.
    let text = "Bitte die Anzeigen nicht ohne Kategorie speichern, sonst werden sie \
        heute noch gelöscht und niemand kann danach wieder darauf zugreifen.\n";
    assert_eq!(
        typos_in(text, Some(markdown()), TextKind::Markdown, cx),
        Vec::<String>::new()
    );
}

#[gpui::test]
async fn corrects_a_commit_message(cx: &mut TestAppContext) {
    let (fs, file_editor, mut cx) = open("<?php\n", cx).await;
    let cx = &mut cx;
    let project = file_editor.read_with(cx, |editor, _| editor.project().cloned().unwrap());
    let spelling = Rc::new(RefCell::new(None));
    let window = cx.add_window({
        let spelling = spelling.clone();
        move |window, cx| {
            let mut editor = Editor::auto_height(3, 6, window, cx);
            editor.set_text("Shwo the prcies", window, cx);
            *spelling.borrow_mut() = Some(check_commit_message(&project, window, cx));
            editor
        }
    });
    let editor = window.root(cx).unwrap();
    settle(cx);
    assert_eq!(underlined(&editor, cx), ["Shwo", "prcies"]);

    let fixes = |word: &str, cx: &mut VisualTestContext| {
        editor.update(cx, |editor, cx| {
            let at = MultiBufferOffset(editor.text(cx).find(word).unwrap() + 1);
            let point = editor::display_map::ToDisplayPoint::to_display_point(
                &at,
                &editor.display_snapshot(cx),
            );
            let spelling = spelling.borrow();
            spelling.as_ref().unwrap().fixes(editor, point, cx)
        })
    };
    let found = fixes("prcies", cx);
    let change = found
        .iter()
        .find(|(title, _)| title == "Change to 'prices'")
        .unwrap();
    cx.update(|window, cx| (change.1)(window, cx));
    settle(cx);
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.text(cx)),
        "Shwo the prices"
    );
    assert_eq!(underlined(&editor, cx), ["Shwo"]);
    assert!(fixes("prices", cx).is_empty());

    let found = fixes("Shwo", cx);
    let save = found.last().unwrap();
    assert_eq!(save.0, "Save 'Shwo' to dictionary");
    cx.update(|window, cx| (save.1)(window, cx));
    settle(cx);
    assert_eq!(underlined(&editor, cx), Vec::<String>::new());
    let file = path!("/shop/.vega/dictionary.txt").as_ref();
    assert_eq!(fs.load(file).await.unwrap(), "shwo\n");
}

/// `PROSE_REPORT=file.md:other.md cargo test -p spelling prose_report -- --ignored --nocapture`;
/// a file that isn't Markdown has a commit message on each line.
#[gpui::test]
#[ignore]
fn prose_report(cx: &mut TestAppContext) {
    for path in std::env::var("PROSE_REPORT").unwrap().split(':') {
        let text = std::fs::read_to_string(path).unwrap();
        let mut found = Vec::new();
        if path.ends_with(".md") {
            found = typos_in(&text, Some(markdown()), TextKind::Markdown, cx);
        } else {
            for line in text.lines() {
                found.extend(typos_in(line, None, TextKind::CommitMessage, cx));
            }
        }
        let words = text.split_whitespace().count();
        let count = found.len();
        found.sort();
        found.dedup();
        println!("{path}: {words} words, {count} typos: {}", found.join(" "));
    }
}
