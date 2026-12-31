//! Spelling in the commit message field. It isn't an editor of the workspace,
//! so the code action menu doesn't work there: the corrections are in its
//! right-click menu.

use std::path::PathBuf;

use editor::{DisplayPoint, MultiBufferOffset, display_map::ToDisplayPoint as _};
use settings::SpellingDictionary;
use ui::ContextMenu;

use super::*;

/// The typos of one commit message field.
#[derive(Clone)]
pub struct CommitMessageSpelling(Option<Checker>);

/// Underlines the typos in `editor`, which holds a commit message of `project`.
pub fn check_commit_message(
    project: &Entity<Project>,
    window: &Window,
    cx: &mut Context<Editor>,
) -> CommitMessageSpelling {
    if !cx.has_global::<IsReady>() {
        return CommitMessageSpelling(None);
    }
    let checker = Checker {
        typos: Rc::default(),
        running: Rc::default(),
        window: window.window_handle(),
        message_of: Some(project.downgrade()),
    };
    checker.check(Duration::ZERO, cx);
    cx.subscribe_self({
        let checker = checker.clone();
        move |_, event: &EditorEvent, cx| {
            if matches!(event, EditorEvent::BufferEdited) {
                checker.check(DELAY, cx);
            }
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
    cx.observe(&store, {
        let checker = checker.clone();
        move |_, _, cx| checker.check(Duration::ZERO, cx)
    })
    .detach();
    CommitMessageSpelling(Some(checker))
}

/// The folder of the project, for its dictionary.
pub(crate) fn project_root(project: &Entity<Project>, cx: &App) -> Option<PathBuf> {
    let project = project.read(cx);
    let worktree = project.visible_worktrees(cx).next()?;
    let worktree = worktree.read(cx);
    (project.is_local() && !worktree.is_single_file()).then(|| worktree.abs_path().to_path_buf())
}

pub type Handler = Box<dyn Fn(&mut Window, &mut App)>;

/// Puts corrections on top of a menu.
pub fn add_fixes(mut menu: ContextMenu, fixes: Vec<(SharedString, Handler)>) -> ContextMenu {
    if fixes.is_empty() {
        return menu;
    }
    for (title, handler) in fixes {
        menu = menu.entry(title, None, handler);
    }
    menu.separator()
}

impl CommitMessageSpelling {
    /// What can be done with the word at `point`, if it is a typo.
    pub fn fixes(
        &self,
        editor: &Editor,
        point: DisplayPoint,
        cx: &mut Context<Editor>,
    ) -> Vec<(SharedString, Handler)> {
        let Some((checker, buffer)) = self.0.as_ref().zip(editor.buffer().read(cx).as_singleton())
        else {
            return Vec::new();
        };
        let display = editor.display_snapshot(cx);
        let snapshot = buffer.read(cx).snapshot();
        let typos = checker.typos.borrow();
        let typo = typos.iter().find(|typo| {
            // The field shows the whole buffer, so offsets are the same.
            let range = typo.range.to_offset(&snapshot);
            let start = MultiBufferOffset(range.start).to_display_point(&display);
            let end = MultiBufferOffset(range.end).to_display_point(&display);
            start <= point
                && point <= end
                && snapshot.text_for_range(range).collect::<String>() == typo.word
        });
        let Some(typo) = typo.cloned() else {
            return Vec::new();
        };
        drop(typos);

        let settings = *SpellingSettings::get_global(cx);
        let root = checker
            .message_of
            .as_ref()
            .and_then(|project| project_root(&project.upgrade()?, cx));
        let store = SpellingStore::global(cx);
        let speller = store.update(cx, |store, cx| {
            store.speller(root.as_deref(), settings.technical_words, cx)
        });
        let mut fixes: Vec<(SharedString, Handler)> = Vec::new();
        for right in speller
            .into_iter()
            .flat_map(|speller| speller.suggestions(&typo.word, false))
        {
            let title = format!("Change to '{right}'").into();
            let (typo, buffer) = (typo.clone(), buffer.clone());
            fixes.push((
                title,
                Box::new(move |_, cx| {
                    buffer.update(cx, |buffer, cx| {
                        let current: String = buffer.text_for_range(typo.range.clone()).collect();
                        if current == typo.word {
                            buffer.edit([(typo.range.clone(), right.as_str())], None, cx);
                        }
                    })
                }),
            ));
        }
        let mut save = |title: &str, root: Option<PathBuf>| {
            let word = typo.word.clone();
            fixes.push((
                format!("Save '{word}' to {title}").into(),
                Box::new(move |_, cx| {
                    SpellingStore::global(cx)
                        .update(cx, |store, cx| store.save_word(&word, root.clone(), cx))
                        .detach_and_log_err(cx);
                }),
            ));
        };
        match settings.save_words_to {
            SpellingDictionary::Project => save("dictionary", root),
            SpellingDictionary::Personal => save("dictionary", None),
            SpellingDictionary::Ask => {
                if root.is_some() {
                    save("project dictionary", root);
                }
                save("personal dictionary", None);
            }
        }
        fixes
    }
}
