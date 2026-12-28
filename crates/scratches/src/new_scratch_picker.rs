//! The New Scratch File popup: the languages last used for scratches, then
//! every language. Its history is separate from the language picker's
//! (`language_selector`), which is about the language of a file.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use db::kvp::KeyValueStore;
use file_icons::FileIcons;
use gpui::{
    AnyElement, App, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Task, WeakEntity,
};
use language::LanguageRegistry;
use picker::{Picker, PickerDelegate, ScrollBehavior};
use ui::{HighlightedLabel, IconButton, ListItem, ListItemSpacing, Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::ModalView;

use crate::{language_for_file, scratch_file_for};

const RECENT_KEY: &str = "vega_recent_scratch_languages";
const MAX_RECENT: usize = 5;

type OnPick = Box<dyn FnOnce(String, &mut Window, &mut App)>;

/// The languages last used for scratches, newest first. `None` until a list
/// has been saved, so that emptying the list by hand doesn't fill it again.
pub(crate) fn load_recent(cx: &App) -> Option<Vec<String>> {
    // Tests run without the app database.
    if !cx.has_global::<db::AppDatabase>() {
        return None;
    }
    KeyValueStore::global(cx)
        .read_kvp(RECENT_KEY)
        .log_err()
        .flatten()
        .map(|value| value.lines().map(str::to_string).collect())
}

fn save_recent(recent: &[String], cx: &mut App) {
    if !cx.has_global::<db::AppDatabase>() {
        return;
    }
    let value = recent.join("\n");
    let kvp = KeyValueStore::global(cx);
    db::write_and_log(cx, move || async move {
        kvp.write_kvp(RECENT_KEY.into(), value).await
    });
}

/// The first history: the languages of the scratches that already exist,
/// given newest first. Reused buffers say nothing about a chosen language.
pub(crate) fn recent_from_scratches(
    registry: &Arc<LanguageRegistry>,
    scratches: &[PathBuf],
) -> Vec<String> {
    let mut recent: Vec<String> = Vec::new();
    for path in scratches {
        let Some(name) = path.file_name().map(|name| name.to_string_lossy()) else {
            continue;
        };
        if name.starts_with("buffer") && name.ends_with(".txt") {
            continue;
        }
        let language = if name.ends_with(".txt") {
            Some("Plain Text".to_string())
        } else {
            language_for_file(registry, &name)
        };
        if let Some(language) = language
            && is_listed(registry, &language)
            && !recent.contains(&language)
        {
            recent.push(language);
            if recent.len() == MAX_RECENT {
                break;
            }
        }
    }
    recent
}

fn is_listed(registry: &Arc<LanguageRegistry>, language: &str) -> bool {
    registry
        .available_language_for_name(language)
        .is_some_and(|language| !language.hidden())
}

struct LanguageEntry {
    name: String,
    /// What the scratch's name ends in: `.php`, or a whole file name.
    ending: SharedString,
    icon: Option<SharedString>,
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Header(&'static str),
    Language {
        index: usize,
        /// Listed under Recently Used, where it can be removed.
        recent: bool,
        positions: Vec<usize>,
    },
}

/// Where `query`'s words are in `name`, or `None` when a word is neither in
/// the name nor at the start of the extension.
fn match_positions(query: &str, name: &str, ending: &str) -> Option<Vec<usize>> {
    // ASCII lowercasing keeps the byte offsets that highlighting needs.
    let name = name.to_ascii_lowercase();
    let ending = ending.trim_start_matches('.').to_ascii_lowercase();
    let mut positions = Vec::new();
    for word in query.to_ascii_lowercase().split_whitespace() {
        if let Some(start) = name.find(word) {
            positions.extend(word.char_indices().map(|(offset, _)| start + offset));
        } else if !ending.starts_with(word.trim_start_matches('.')) {
            return None;
        }
    }
    positions.sort_unstable();
    positions.dedup();
    Some(positions)
}

/// Both groups, or while searching one list with the recent languages first.
fn build_rows(languages: &[LanguageEntry], recent: &[String], query: &str) -> Vec<Row> {
    let recent: Vec<usize> = recent
        .iter()
        .filter_map(|name| languages.iter().position(|language| language.name == *name))
        .collect();
    if query.trim().is_empty() {
        let row = |index, recent| Row::Language {
            index,
            recent,
            positions: Vec::new(),
        };
        let mut rows = Vec::new();
        if !recent.is_empty() {
            rows.push(Row::Header("Recently Used"));
            rows.extend(recent.iter().map(|index| row(*index, true)));
        }
        if !languages.is_empty() {
            rows.push(Row::Header("All Languages"));
            rows.extend((0..languages.len()).map(|index| row(index, false)));
        }
        return rows;
    }
    let others = (0..languages.len()).filter(|index| !recent.contains(index));
    recent
        .iter()
        .copied()
        .chain(others)
        .filter_map(|index| {
            let language = languages.get(index)?;
            Some(Row::Language {
                index,
                recent: false,
                positions: match_positions(query, &language.name, &language.ending)?,
            })
        })
        .collect()
}

pub(crate) struct NewScratchPicker {
    picker: Entity<Picker<NewScratchDelegate>>,
}

impl NewScratchPicker {
    /// `preselect` is the language to open on instead of the most recent one.
    pub(crate) fn new(
        registry: &Arc<LanguageRegistry>,
        recent: Vec<String>,
        preselect: Option<String>,
        on_pick: impl FnOnce(String, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut languages: Vec<LanguageEntry> = registry
            .language_names()
            .into_iter()
            .filter(|name| is_listed(registry, name.as_ref()))
            .map(|name| {
                let name = name.to_string();
                let (stem, extension) = scratch_file_for(registry, &name);
                let (ending, file) = if extension.is_empty() {
                    (stem.clone(), stem)
                } else {
                    (format!(".{extension}"), format!("{stem}.{extension}"))
                };
                LanguageEntry {
                    name,
                    ending: ending.into(),
                    icon: FileIcons::get_icon(Path::new(&file), cx),
                }
            })
            .collect();
        languages.sort_by_cached_key(|language| language.name.to_lowercase());

        let delegate = NewScratchDelegate {
            modal: cx.entity().downgrade(),
            languages,
            recent,
            preselect,
            query: None,
            rows: Vec::new(),
            selected: 0,
            on_pick: Some(Box::new(on_pick)),
        };
        // Not a uniform list: headers are lower than the rows.
        let picker = cx.new(|cx| Picker::list(delegate, window, cx).initial_width(rems(28.)));
        Self { picker }
    }
}

impl Render for NewScratchPicker {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("NewScratchPicker")
            .child(self.picker.clone())
    }
}

impl Focusable for NewScratchPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl EventEmitter<DismissEvent> for NewScratchPicker {}
impl ModalView for NewScratchPicker {}

struct NewScratchDelegate {
    modal: WeakEntity<NewScratchPicker>,
    languages: Vec<LanguageEntry>,
    recent: Vec<String>,
    preselect: Option<String>,
    /// The search the rows were built for (`None` before the first time).
    query: Option<String>,
    rows: Vec<Row>,
    selected: usize,
    on_pick: Option<OnPick>,
}

impl NewScratchDelegate {
    fn is_language(&self, ix: usize) -> bool {
        matches!(self.rows.get(ix), Some(Row::Language { .. }))
    }

    fn language_at(&self, ix: usize) -> Option<&LanguageEntry> {
        match self.rows.get(ix)? {
            Row::Language { index, .. } => self.languages.get(*index),
            Row::Header(_) => None,
        }
    }

    fn set_query(&mut self, query: String) {
        self.rows = build_rows(&self.languages, &self.recent, &query);
        if self.query.as_ref() == Some(&query) {
            // A recent language was removed: stay close to where it was.
            self.selected = (0..=self.selected)
                .rev()
                .find(|ix| self.is_language(*ix))
                .or_else(|| (0..self.rows.len()).find(|ix| self.is_language(*ix)))
                .unwrap_or(0);
            return;
        }
        let preselected = self
            .preselect
            .as_ref()
            .filter(|_| query.trim().is_empty())
            .and_then(|name| {
                (0..self.rows.len()).find(|ix| {
                    self.language_at(*ix)
                        .is_some_and(|language| language.name == *name)
                })
            });
        self.selected = preselected
            .or_else(|| (0..self.rows.len()).find(|ix| self.is_language(*ix)))
            .unwrap_or(0);
        self.query = Some(query);
    }
}

impl PickerDelegate for NewScratchDelegate {
    type ListItem = AnyElement;

    fn name() -> &'static str {
        "new scratch file"
    }

    fn placeholder_text(&self, _: &mut Window, _: &mut App) -> Arc<str> {
        "Search language…".into()
    }

    fn match_count(&self) -> usize {
        self.rows.len()
    }

    fn selected_index(&self) -> usize {
        self.selected
    }

    fn set_selected_index(&mut self, ix: usize, _: &mut Window, _: &mut Context<Picker<Self>>) {
        self.selected = ix;
    }

    fn can_select(&self, ix: usize, _: &mut Window, _: &mut Context<Picker<Self>>) -> bool {
        self.is_language(ix)
    }

    fn update_matches(
        &mut self,
        query: String,
        _: &mut Window,
        _: &mut Context<Picker<Self>>,
    ) -> Task<()> {
        self.set_query(query);
        Task::ready(())
    }

    fn confirm(&mut self, _: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some(name) = self
            .language_at(self.selected)
            .map(|language| language.name.clone())
        else {
            return;
        };
        self.recent.retain(|recent| *recent != name);
        self.recent.insert(0, name.clone());
        self.recent.truncate(MAX_RECENT);
        save_recent(&self.recent, cx);
        if let Some(on_pick) = self.on_pick.take() {
            cx.defer_in(window, move |_, window, cx| on_pick(name, window, cx));
        }
        self.dismissed(window, cx);
    }

    fn dismissed(&mut self, _: &mut Window, cx: &mut Context<Picker<Self>>) {
        self.modal.update(cx, |_, cx| cx.emit(DismissEvent)).ok();
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        _: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        let (index, recent, positions) = match self.rows.get(ix)? {
            Row::Header(title) => {
                return Some(
                    h_flex()
                        .w_full()
                        .px_2()
                        .pt_1p5()
                        .pb_0p5()
                        .gap_2()
                        .child(
                            Label::new(*title)
                                .size(LabelSize::XSmall)
                                .color(Color::Muted),
                        )
                        .child(div().flex_1().h_px().bg(cx.theme().colors().border_variant))
                        .into_any_element(),
                );
            }
            Row::Language {
                index,
                recent,
                positions,
            } => (*index, *recent, positions.clone()),
        };
        let language = self.languages.get(index)?;
        let icon = match &language.icon {
            Some(path) => Icon::from_path(path.clone()),
            None => Icon::new(IconName::File),
        };
        let group = SharedString::from(format!("new-scratch-row-{ix}"));
        let remove = recent.then(|| {
            let name = language.name.clone();
            div().visible_on_hover(group.clone()).child(
                IconButton::new(("remove-recent-language", ix), IconName::Close)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .tooltip(Tooltip::text("Remove from Recently Used"))
                    .on_click(cx.listener(move |picker, _, window, cx| {
                        cx.stop_propagation();
                        window.prevent_default();
                        picker.delegate.recent.retain(|recent| *recent != name);
                        save_recent(&picker.delegate.recent, cx);
                        let query = picker.query(cx);
                        picker.update_matches_with_options(
                            query,
                            ScrollBehavior::PreserveOffset,
                            window,
                            cx,
                        );
                    })),
            )
        });
        Some(
            div()
                .group(group)
                .child(
                    ListItem::new(ix)
                        .inset(true)
                        .spacing(ListItemSpacing::Sparse)
                        .toggle_state(selected)
                        .start_slot(icon.size(IconSize::Small).color(Color::Muted))
                        .child(HighlightedLabel::new(language.name.clone(), positions).truncate())
                        .end_slot(
                            h_flex().flex_none().gap_1().children(remove).child(
                                Label::new(language.ending.clone())
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delegate(recent: &[&str], preselect: Option<&str>) -> NewScratchDelegate {
        let languages = [
            ("Bash", ".sh"),
            ("JavaScript", ".js"),
            ("JSON", ".json"),
            ("PHP", ".php"),
        ]
        .into_iter()
        .map(|(name, ending)| LanguageEntry {
            name: name.into(),
            ending: ending.into(),
            icon: None,
        })
        .collect();
        let mut delegate = NewScratchDelegate {
            modal: WeakEntity::new_invalid(),
            languages,
            recent: recent.iter().map(|name| name.to_string()).collect(),
            preselect: preselect.map(str::to_string),
            query: None,
            rows: Vec::new(),
            selected: 0,
            on_pick: None,
        };
        delegate.set_query(String::new());
        delegate
    }

    fn shown(delegate: &NewScratchDelegate) -> Vec<&str> {
        delegate
            .rows
            .iter()
            .enumerate()
            .filter_map(|(ix, row)| match row {
                Row::Header(title) => Some(*title),
                Row::Language { .. } => delegate.language_at(ix).map(|l| l.name.as_str()),
            })
            .collect()
    }

    fn selected(delegate: &NewScratchDelegate) -> Option<&str> {
        delegate
            .language_at(delegate.selected)
            .map(|language| language.name.as_str())
    }

    #[test]
    fn recent_languages_have_their_own_group() {
        let all = ["All Languages", "Bash", "JavaScript", "JSON", "PHP"];
        let first_use = delegate(&[], None);
        assert_eq!(shown(&first_use), all);
        assert_eq!(selected(&first_use), Some("Bash"));

        let used = delegate(&["PHP", "Uninstalled", "JSON"], None);
        assert_eq!(shown(&used)[..3], ["Recently Used", "PHP", "JSON"]);
        assert_eq!(shown(&used)[3..], all);
        assert_eq!(selected(&used), Some("PHP"));
    }

    #[test]
    fn selected_text_opens_on_its_own_language() {
        let not_recent = delegate(&["PHP"], Some("JavaScript"));
        assert_eq!(selected(&not_recent), Some("JavaScript"));
        let recent = delegate(&["PHP", "JSON"], Some("JSON"));
        assert_eq!(recent.selected, 2);
        let unknown = delegate(&["PHP"], Some("Uninstalled"));
        assert_eq!(selected(&unknown), Some("PHP"));
    }

    #[test]
    fn searching_lists_matches_once_with_recent_ones_first() {
        let mut delegate = delegate(&["JSON"], Some("PHP"));
        delegate.set_query("js".into());
        assert_eq!(shown(&delegate), ["JSON", "JavaScript"]);
        assert_eq!(selected(&delegate), Some("JSON"));
        delegate.set_query(".sh".into());
        assert_eq!(shown(&delegate), ["Bash"]);
        delegate.set_query("rust".into());
        assert!(delegate.rows.is_empty());
        assert_eq!(
            match_positions("script", "JavaScript", ".js"),
            Some((4..10).collect())
        );
    }

    #[test]
    fn removing_a_recent_language_keeps_a_language_selected() {
        let mut delegate = delegate(&["PHP", "JSON"], None);
        delegate.selected = 2;
        delegate.recent.pop();
        delegate.set_query(String::new());
        assert_eq!((delegate.selected, selected(&delegate)), (1, Some("PHP")));
        delegate.recent.pop();
        delegate.set_query(String::new());
        assert_eq!((delegate.selected, selected(&delegate)), (1, Some("Bash")));
    }
}
