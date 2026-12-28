//! VEGA: the languages picked most recently, listed first in the language
//! picker (Change Language of a scratch, the status bar's language). New Scratch
//! File has its own popup and history (`scratches`, `new_scratch_picker.rs`).

use db::kvp::KeyValueStore;
use gpui::App;
use util::ResultExt as _;

const RECENT_LANGUAGES_KEY: &str = "vega_recent_languages";
const MAX_RECENT_LANGUAGES: usize = 5;

/// The recently picked languages, newest first.
pub(crate) fn load(cx: &App) -> Vec<String> {
    // Tests of the picker run without the app database.
    if !cx.has_global::<db::AppDatabase>() {
        return Vec::new();
    }
    KeyValueStore::global(cx)
        .read_kvp(RECENT_LANGUAGES_KEY)
        .log_err()
        .flatten()
        .map(|value| value.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

pub(crate) fn record(language: &str, cx: &mut App) {
    if !cx.has_global::<db::AppDatabase>() {
        return;
    }
    let recent = with_newest(load(cx), language).join("\n");
    let kvp = KeyValueStore::global(cx);
    db::write_and_log(cx, move || async move {
        kvp.write_kvp(RECENT_LANGUAGES_KEY.into(), recent).await
    });
}

fn with_newest(mut recent: Vec<String>, language: &str) -> Vec<String> {
    recent.retain(|name| name != language);
    recent.insert(0, language.to_string());
    recent.truncate(MAX_RECENT_LANGUAGES);
    recent
}

/// The order to list `languages` in: the recent ones that still exist,
/// newest first, then the others in their own order. Returns the indices
/// into `languages` and how many of them are recent.
pub(crate) fn recent_first(languages: &[&str], recent: &[String]) -> (Vec<usize>, usize) {
    let mut order: Vec<usize> = recent
        .iter()
        .filter_map(|name| languages.iter().position(|language| language == name))
        .collect();
    let recent_count = order.len();
    let others: Vec<usize> = (0..languages.len())
        .filter(|index| !order.contains(index))
        .collect();
    order.extend(others);
    (order, recent_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn newest_language_moves_to_the_front() {
        let recent = with_newest(names(&["PHP", "Markdown"]), "Markdown");
        assert_eq!(recent, names(&["Markdown", "PHP"]));

        let recent = with_newest(names(&["A", "B", "C", "D", "E"]), "F");
        assert_eq!(recent, names(&["F", "A", "B", "C", "D"]));
    }

    #[test]
    fn recent_languages_are_listed_first_and_once() {
        let languages = ["CSS", "Go", "Markdown", "PHP"];
        let recent = names(&["PHP", "Removed Language", "Go"]);
        assert_eq!(recent_first(&languages, &recent), (vec![3, 1, 0, 2], 2));
        assert_eq!(recent_first(&languages, &[]), (vec![0, 1, 2, 3], 0));
    }
}
