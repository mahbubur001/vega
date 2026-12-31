//! Spell checking in code, like PhpStorm's: typos in comments, strings and
//! declared names get a quiet underline of their own (they aren't
//! diagnostics, so they never count as problems), and the code action menu
//! offers corrections and "Save to dictionary".

mod commit_message;
mod dictionary;
mod prose;
mod scan;
mod store;
mod words;

use std::{cell::RefCell, ops::Range, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

use anyhow::Result;
use editor::{CodeActionPreview, CodeActionProvider, Editor, EditorEvent, HighlightKey};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, Global, HighlightStyle, SharedString,
    Task, TaskExt as _, UnderlineStyle, WeakEntity, Window, actions, px,
};
use language::{Anchor, Buffer, BufferSnapshot, OffsetRangeExt as _, ToOffset as _};
use lsp::LanguageServerId;
use project::{CodeAction, LspAction, Project, ProjectTransaction};
use settings::{RegisterSetting, Settings, SettingsStore, SpellingDictionary};
use theme::ActiveTheme as _;
use ui::IconName;
use util::ResultExt as _;
use workspace::{OpenOptions, Toast, Workspace, notifications::NotificationId};

pub use commit_message::{CommitMessageSpelling, add_fixes, check_commit_message};

use crate::{
    dictionary::Speller,
    scan::{Place, Places, Typo},
    store::{SpellingStore, personal_dictionary, project_dictionary},
};

actions!(
    spelling,
    [
        /// Opens the project's accepted words (`.vega/dictionary.txt`).
        OpenProjectDictionary,
        /// Opens your own accepted words, used in every project.
        OpenPersonalDictionary,
    ]
);

/// No language server gets this id.
const SPELLING: LanguageServerId = LanguageServerId(usize::MAX - 2);
const DELAY: Duration = Duration::from_millis(400);
const MAX_LEN: usize = 1024 * 1024;

const NEW_PROJECT_DICTIONARY: &str =
    "# Words VEGA's spell checker accepts in this project, one per line.\n";
const NEW_PERSONAL_DICTIONARY: &str =
    "# Words VEGA's spell checker accepts in every project, one per line.\n";

#[derive(Clone, Copy, Debug, RegisterSetting)]
struct SpellingSettings {
    enabled: bool,
    places: Places,
    markdown: bool,
    commit_messages: bool,
    technical_words: bool,
    save_words_to: SpellingDictionary,
}

impl Settings for SpellingSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let content = content.spelling.clone().unwrap_or_default();
        Self {
            enabled: content.enabled.unwrap_or(true),
            places: Places {
                comments: content.comments.unwrap_or(true),
                strings: content.strings.unwrap_or(true),
                names: content.names.unwrap_or(true),
            },
            markdown: content.markdown.unwrap_or(true),
            commit_messages: content.commit_messages.unwrap_or(true),
            technical_words: content.technical_words.unwrap_or(true),
            save_words_to: content.save_words_to.unwrap_or_default(),
        }
    }
}

/// Set once spelling can be checked, which other crates' tests don't do.
struct IsReady;

impl Global for IsReady {}

pub fn init(cx: &mut App) {
    cx.set_global(IsReady);
    cx.observe_new(|workspace: &mut Workspace, _, cx| {
        workspace.register_action(|workspace, _: &OpenProjectDictionary, window, cx| {
            let project = workspace.project().read(cx);
            let root = project
                .is_local()
                .then(|| project.visible_worktrees(cx).next())
                .flatten()
                .map(|worktree| worktree.read(cx).abs_path().to_path_buf());
            if let Some(root) = root {
                let path = project_dictionary(&root);
                open_dictionary(path, NEW_PROJECT_DICTIONARY, window, cx);
            }
        });
        workspace.register_action(|_, _: &OpenPersonalDictionary, window, cx| {
            open_dictionary(personal_dictionary(), NEW_PERSONAL_DICTIONARY, window, cx);
        });

        let project = workspace.project().clone();
        cx.subscribe(&project, |_, project, event, cx| {
            let project::Event::WorktreeUpdatedEntries(worktree_id, changes) = event else {
                return;
            };
            let is_relevant = changes.iter().any(|(path, _, _)| {
                matches!(
                    path.as_unix_str(),
                    ".vega/dictionary.txt" | "composer.json" | "package.json"
                )
            });
            if is_relevant
                && let Some(worktree) = project.read(cx).worktree_for_id(*worktree_id, cx)
            {
                let root = worktree.read(cx).abs_path().to_path_buf();
                SpellingStore::global(cx).update(cx, |store, cx| store.reload_project(root, cx));
            }
        })
        .detach();
    })
    .detach();

    cx.observe_new(|editor: &mut Editor, window, cx| {
        let Some(window) = window else {
            return;
        };
        if !editor.mode().is_full() || !editor.buffer().read(cx).is_singleton() {
            return;
        }
        let checker = Checker {
            typos: Rc::default(),
            running: Rc::default(),
            window: window.window_handle(),
            message_of: None,
        };
        editor.add_code_action_provider(Rc::new(Fixes {
            editor: cx.weak_entity(),
            typos: checker.typos.clone(),
        }));
        checker.check(Duration::ZERO, cx);
        cx.subscribe_self({
            let checker = checker.clone();
            move |editor, event: &EditorEvent, cx| match event {
                EditorEvent::Reparsed(_) => checker.check(DELAY, cx),
                EditorEvent::Saved => {
                    let is_personal = editor
                        .buffer()
                        .read(cx)
                        .as_singleton()
                        .and_then(|buffer| {
                            let file = buffer.read(cx).file()?.as_local()?;
                            Some(file.abs_path(cx) == personal_dictionary())
                        })
                        .unwrap_or(false);
                    if is_personal {
                        SpellingStore::global(cx).update(cx, |store, cx| store.reload(None, cx));
                    }
                }
                _ => {}
            }
        })
        .detach();
        cx.observe_global::<SettingsStore>({
            let checker = checker.clone();
            let mut previous = format!("{:?}", SpellingSettings::get_global(cx));
            move |_, cx| {
                let settings = format!("{:?}", SpellingSettings::get_global(cx));
                if settings != previous {
                    previous = settings;
                    checker.check(Duration::ZERO, cx);
                }
            }
        })
        .detach();
        let store = SpellingStore::global(cx);
        cx.observe(&store, move |_, _, cx| checker.check(Duration::ZERO, cx))
            .detach();
    })
    .detach();
}

fn open_dictionary(
    path: PathBuf,
    new_text: &'static str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let fs = <dyn fs::Fs>::global(cx);
    cx.spawn_in(window, async move |workspace, cx| {
        if !fs.is_file(&path).await {
            if let Some(folder) = path.parent() {
                fs.create_dir(folder).await?;
            }
            fs.atomic_write(path.clone(), new_text.to_string()).await?;
        }
        workspace
            .update_in(cx, |workspace, window, cx| {
                workspace.open_abs_path(path, OpenOptions::default(), window, cx)
            })?
            .await?;
        anyhow::Ok(())
    })
    .detach_and_log_err(cx);
}

#[derive(Clone, Debug)]
struct FoundTypo {
    range: Range<Anchor>,
    name: Range<Anchor>,
    word: String,
    place: Place,
}

/// How long to wait for the dictionaries, which are read once.
const LOADING_TIME: Duration = Duration::from_secs(3);

/// The typos of a file that needn't be in an editor: where, and the word.
pub fn typos(
    project: &Entity<Project>,
    buffer: &Entity<Buffer>,
    cx: &mut App,
) -> Task<Vec<(usize, String)>> {
    let settings = *SpellingSettings::get_global(cx);
    let Some(kind) = text_kind(buffer, &settings, cx) else {
        return Task::ready(Vec::new());
    };
    let root = project_folder(Some(project), buffer, cx);
    let snapshot = buffer.read(cx).snapshot();
    cx.spawn(async move |cx| {
        let step = Duration::from_millis(50);
        let mut waited = Duration::ZERO;
        let speller = loop {
            let speller = cx.update(|cx| {
                SpellingStore::global(cx).update(cx, |store, cx| {
                    store.speller(root.as_deref(), settings.technical_words, cx)
                })
            });
            match speller {
                Some(speller) => break speller,
                None if waited >= LOADING_TIME => return Vec::new(),
                None => cx.background_executor().timer(step).await,
            }
            waited += step;
        };
        cx.background_spawn(async move {
            find_typos(&snapshot, &speller, kind, settings.places)
                .into_iter()
                .map(|typo| {
                    let word = snapshot.text_for_range(typo.range.clone()).collect();
                    (typo.range.start, word)
                })
                .collect()
        })
        .await
    })
}

/// Keeps the typos of one editor up to date.
#[derive(Clone)]
struct Checker {
    window: AnyWindowHandle,
    typos: Rc<RefCell<Vec<FoundTypo>>>,
    running: Rc<RefCell<Option<Task<()>>>>,
    /// For a commit message, which is in no file: the project it is about.
    message_of: Option<WeakEntity<Project>>,
}

impl Checker {
    fn check(&self, delay: Duration, cx: &mut Context<Editor>) {
        let typos = self.typos.clone();
        let window = self.window;
        let message_of = self.message_of.clone();
        *self.running.borrow_mut() = Some(cx.spawn(async move |editor, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let Ok(input) = editor.update(cx, |editor, cx| {
                let settings = *SpellingSettings::get_global(cx);
                let buffer = editor.buffer().read(cx).as_singleton()?;
                let (kind, root) = match &message_of {
                    Some(project) => (
                        (settings.enabled && settings.commit_messages)
                            .then_some(TextKind::CommitMessage)?,
                        project
                            .upgrade()
                            .and_then(|project| commit_message::project_root(&project, cx)),
                    ),
                    None => (
                        text_kind(&buffer, &settings, cx)?,
                        project_folder(editor.project(), &buffer, cx),
                    ),
                };
                let speller = SpellingStore::global(cx).update(cx, |store, cx| {
                    store.speller(root.as_deref(), settings.technical_words, cx)
                })?;
                Some((buffer.read(cx).snapshot(), speller, kind, settings.places))
            }) else {
                return;
            };
            let found = match input {
                Some((snapshot, speller, kind, places)) => {
                    cx.background_spawn(async move {
                        find_typos(&snapshot, &speller, kind, places)
                            .into_iter()
                            .map(|typo| FoundTypo {
                                word: snapshot.text_for_range(typo.range.clone()).collect(),
                                range: snapshot.anchor_after(typo.range.start)
                                    ..snapshot.anchor_before(typo.range.end),
                                name: snapshot.anchor_after(typo.name.start)
                                    ..snapshot.anchor_before(typo.name.end),
                                place: typo.place,
                            })
                            .collect()
                    })
                    .await
                }
                None => Vec::new(),
            };
            window
                .update(cx, |_, window, cx| {
                    editor.update(cx, |editor, cx| {
                        show(editor, &found, cx);
                        let is_changed = typos.replace(found).len() != typos.borrow().len();
                        if is_changed {
                            // The menu may still offer to fix a word that is right now.
                            editor.refresh_code_actions_for_selection(window, cx);
                        }
                    })
                })
                .ok();
        }));
    }
}

fn show(editor: &mut Editor, found: &[FoundTypo], cx: &mut Context<Editor>) {
    let snapshot = editor.buffer().read(cx).snapshot(cx);
    let ranges: Vec<_> = found
        .iter()
        .filter_map(|typo| snapshot.buffer_anchor_range_to_anchor_range(typo.range.clone()))
        .collect();
    if ranges.is_empty() {
        editor.clear_highlights(HighlightKey::VegaTypo, cx);
        return;
    }
    let style = HighlightStyle {
        underline: Some(UnderlineStyle {
            thickness: px(1.),
            color: Some(cx.theme().status().success.opacity(0.75)),
            wavy: true,
        }),
        ..HighlightStyle::default()
    };
    editor.highlight_text(HighlightKey::VegaTypo, ranges, style, cx);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextKind {
    Code,
    Markdown,
    CommitMessage,
}

fn find_typos(
    snapshot: &BufferSnapshot,
    speller: &Speller,
    kind: TextKind,
    places: Places,
) -> Vec<Typo> {
    let words = match kind {
        TextKind::Code => return scan::typos(snapshot, speller, places),
        TextKind::Markdown => prose::markdown_words(snapshot),
        TextKind::CommitMessage => prose::commit_message_words(&snapshot.text()),
    };
    scan::prose_typos(snapshot, speller, words)
}

/// What a file is, if it is to be checked.
fn text_kind(buffer: &Entity<Buffer>, settings: &SpellingSettings, cx: &App) -> Option<TextKind> {
    let buffer = buffer.read(cx);
    if !settings.enabled || buffer.len() > MAX_LEN {
        return None;
    }
    let kind = match buffer.language()?.name().as_ref() {
        // Data files hold keys and codes.
        "JSON" | "JSONC" | "Plain Text" | "Diff" | "CSV" => return None,
        "Markdown" => settings.markdown.then_some(TextKind::Markdown)?,
        "Git Commit" => settings
            .commit_messages
            .then_some(TextKind::CommitMessage)?,
        _ => TextKind::Code,
    };
    let is_own = buffer.file().is_none_or(|file| {
        let name = file.file_name(cx);
        !name.contains(".min.")
            // WordPress translations.
            && !name.ends_with(".l10n.php")
            && !file
                .path()
                .components()
                .any(|folder| matches!(folder, "vendor" | "node_modules"))
    });
    is_own.then_some(kind)
}

/// The folder whose `.vega/dictionary.txt` belongs to the file.
fn project_folder(
    project: Option<&Entity<Project>>,
    buffer: &Entity<Buffer>,
    cx: &App,
) -> Option<PathBuf> {
    let project = project?.read(cx);
    let worktree_id = buffer.read(cx).file()?.worktree_id(cx);
    let worktree = project.worktree_for_id(worktree_id, cx)?.read(cx);
    (project.is_local() && worktree.is_visible() && !worktree.is_single_file())
        .then(|| worktree.abs_path().to_path_buf())
}

/// The corrections for the typo at the cursor.
struct Fixes {
    editor: WeakEntity<Editor>,
    typos: Rc<RefCell<Vec<FoundTypo>>>,
}

/// What a chosen action does, kept in its `data`.
const REPLACE: &str = "replace";
const RENAME: &str = "rename";
const SAVE_TO_PROJECT: &str = "save_to_project";
const SAVE_TO_PERSONAL: &str = "save_to_personal";

fn action(range: &Range<Anchor>, title: String, does: &str, word: &str, new: &str) -> CodeAction {
    CodeAction {
        server_id: SPELLING,
        range: range.clone(),
        lsp_action: LspAction::Action(Box::new(lsp::CodeAction {
            title,
            kind: Some(lsp::CodeActionKind::QUICKFIX),
            data: Some(serde_json::json!({ "does": does, "word": word, "new": new })),
            ..Default::default()
        })),
        resolved: true,
    }
}

/// What the action does, the misspelled word, and what comes instead.
fn action_data(action: &CodeAction) -> (String, String, String) {
    let data = match &action.lsp_action {
        LspAction::Action(action) => action.data.clone().unwrap_or_default(),
        _ => serde_json::Value::Null,
    };
    let text = |key: &str| data[key].as_str().unwrap_or_default().to_string();
    (text("does"), text("word"), text("new"))
}

impl CodeActionProvider for Fixes {
    fn id(&self) -> Arc<str> {
        "spelling".into()
    }

    fn comes_first(&self) -> bool {
        true
    }

    fn problem_at(
        &self,
        buffer: &Entity<Buffer>,
        position: text::Anchor,
        cx: &App,
    ) -> Option<(SharedString, Range<text::Anchor>)> {
        let snapshot = buffer.read(cx).snapshot();
        let offset = position.to_offset(&snapshot);
        let typos = self.typos.borrow();
        let typo = typos.iter().find(|typo| {
            let range = typo.range.to_offset(&snapshot);
            range.contains(&offset)
                && snapshot.text_for_range(range).collect::<String>() == typo.word
        })?;
        let title = format!("Typo: In word '{}'", typo.word);
        Some((title.into(), typo.range.clone()))
    }

    fn icon(&self, action: &CodeAction) -> Option<IconName> {
        let (does, _, _) = action_data(action);
        (does == SAVE_TO_PROJECT || does == SAVE_TO_PERSONAL).then_some(IconName::Book)
    }

    fn preview(
        &self,
        buffer: &Entity<Buffer>,
        action: &CodeAction,
        cx: &App,
    ) -> Option<CodeActionPreview> {
        let (does, _, new) = action_data(action);
        match does.as_str() {
            REPLACE => Some(CodeActionPreview {
                edits: vec![(action.range.clone(), new)],
                note: None,
            }),
            RENAME => {
                let snapshot = buffer.read(cx).snapshot();
                let typo = action.range.start.to_offset(&snapshot);
                let typos = self.typos.borrow();
                let found = typos
                    .iter()
                    .find(|found| found.range.start.to_offset(&snapshot) == typo)?;
                Some(CodeActionPreview {
                    edits: vec![(found.name.clone(), new)],
                    note: Some("Also renamed wherever it is used.".into()),
                })
            }
            _ => None,
        }
    }

    fn code_actions(
        &self,
        buffer: &Entity<Buffer>,
        range: Range<text::Anchor>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<CodeAction>>> {
        let snapshot = buffer.read(cx).snapshot();
        let selection = range.start.to_offset(&snapshot)..range.end.to_offset(&snapshot);
        let typo = self
            .typos
            .borrow()
            .iter()
            .find(|typo| {
                let range = typo.range.to_offset(&snapshot);
                range.start <= selection.start
                    && selection.end <= range.end
                    && snapshot.text_for_range(range).collect::<String>() == typo.word
            })
            .cloned();
        let Some(typo) = typo else {
            return Task::ready(Ok(Vec::new()));
        };
        let settings = *SpellingSettings::get_global(cx);
        // The editor is being updated while it asks for actions, so its
        // project can't be read here; the store knows the file's folder.
        let speller = SpellingStore::global(cx).update(cx, |store, cx| {
            store.speller(None, settings.technical_words, cx)
        });
        let Some(speller) = speller else {
            return Task::ready(Ok(Vec::new()));
        };
        cx.background_spawn(async move {
            let is_name = typo.place == Place::Name;
            let name: String = snapshot.text_for_range(typo.name.clone()).collect();
            let before =
                typo.range.start.to_offset(&snapshot) - typo.name.start.to_offset(&snapshot);
            let mut actions: Vec<CodeAction> = speller
                .suggestions(&typo.word, is_name)
                .into_iter()
                .map(|right| {
                    if is_name {
                        let new = format!(
                            "{}{right}{}",
                            &name[..before],
                            &name[before + typo.word.len()..]
                        );
                        let title = format!("Rename to '{new}'");
                        action(&typo.range, title, RENAME, &typo.word, &new)
                    } else {
                        let title = format!("Change to '{right}'");
                        action(&typo.range, title, REPLACE, &typo.word, &right)
                    }
                })
                .collect();
            let word = &typo.word;
            let save = |to: &str, does| {
                let title = format!("Save '{word}' to {to}");
                action(&typo.range, title, does, word, "")
            };
            match settings.save_words_to {
                SpellingDictionary::Project => {
                    actions.push(save("dictionary", SAVE_TO_PROJECT));
                }
                SpellingDictionary::Personal => {
                    actions.push(save("dictionary", SAVE_TO_PERSONAL));
                }
                SpellingDictionary::Ask => {
                    actions.push(save("project dictionary", SAVE_TO_PROJECT));
                    actions.push(save("personal dictionary", SAVE_TO_PERSONAL));
                }
            }
            Ok(actions)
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
        let (does, word, new) = action_data(&action);
        let editor = self.editor.clone();
        // The editor is being updated right now, so it can only be read later.
        window.spawn(cx, async move |cx| {
            let mut transaction = ProjectTransaction::default();
            let is_unchanged = buffer.read_with(cx, |buffer, _| {
                buffer
                    .text_for_range(action.range.clone())
                    .collect::<String>()
                    == word
            });
            match does.as_str() {
                _ if !is_unchanged => {}
                REPLACE => {
                    let applied = buffer.update(cx, |buffer, cx| {
                        buffer.finalize_last_transaction();
                        buffer.start_transaction();
                        buffer.edit([(action.range, new)], None, cx);
                        buffer.end_transaction(cx);
                        buffer.finalize_last_transaction().cloned()
                    });
                    if let Some(applied) = applied {
                        transaction.0.insert(buffer, applied);
                    }
                }
                RENAME => {
                    let Some(project) =
                        editor.read_with(cx, |editor, _| editor.project().cloned())?
                    else {
                        return Ok(transaction);
                    };
                    // phpactor keeps the `$` in place itself.
                    let new = new.trim_start_matches('$').to_string();
                    let renamed = project
                        .update(cx, |project, cx| {
                            project.perform_rename(buffer, action.range.start, new, None, cx)
                        })
                        .await
                        .log_err()
                        .unwrap_or_default();
                    if renamed.0.is_empty() {
                        editor.update(cx, |editor, cx| {
                            let message = "Couldn't rename: the language server isn't ready or \
                                           doesn't support it here.";
                            toast(editor, message.to_string(), None, cx);
                        })?;
                    }
                    transaction = renamed;
                }
                _ => {
                    editor.update(cx, |editor, cx| {
                        save(editor, &buffer, word, does == SAVE_TO_PROJECT, cx)
                    })?;
                }
            }
            Ok(transaction)
        })
    }
}

/// Accepts `word` from now on, and offers to undo that.
fn save(
    editor: &mut Editor,
    buffer: &Entity<Buffer>,
    word: String,
    to_project: bool,
    cx: &mut Context<Editor>,
) {
    let root = to_project
        .then(|| project_folder(editor.project(), buffer, cx))
        .flatten();
    let kind = if root.is_some() {
        "project"
    } else {
        "personal"
    };
    let message = format!("'{word}' saved to the {kind} dictionary");
    let saved =
        SpellingStore::global(cx).update(cx, |store, cx| store.save_word(&word, root.clone(), cx));
    cx.spawn(async move |editor, cx| {
        let saved = saved.await;
        editor.update(cx, |editor, cx| match saved {
            Ok(()) => {
                let undo = move |_: &mut Window, cx: &mut App| {
                    SpellingStore::global(cx)
                        .update(cx, |store, cx| store.remove_word(&word, root.clone(), cx))
                        .detach_and_log_err(cx);
                };
                toast(editor, message, Some(Box::new(undo)), cx);
            }
            Err(error) => toast(editor, format!("{error:#}"), None, cx),
        })
    })
    .detach_and_log_err(cx);
}

type Undo = Box<dyn Fn(&mut Window, &mut App)>;

fn toast(editor: &Editor, message: String, undo: Option<Undo>, cx: &mut Context<Editor>) {
    struct SpellingToast;
    let Some(workspace) = editor.workspace() else {
        return;
    };
    // The workspace may be the one that is updating this editor.
    cx.defer(move |cx| {
        workspace.update(cx, |workspace, cx| {
            let id = NotificationId::unique::<SpellingToast>();
            let mut toast = Toast::new(id.clone(), message).autohide();
            if let Some(undo) = undo {
                let workspace = cx.weak_entity();
                toast = toast.on_click("Undo", move |window, cx| {
                    undo(window, cx);
                    workspace
                        .update(cx, |workspace, cx| workspace.dismiss_toast(&id, cx))
                        .ok();
                });
            }
            workspace.show_toast(toast, cx);
        });
    });
}

#[cfg(test)]
mod tests;
