//! Favorite (★) branches, remembered per repository in the key-value store.
//! Names are as the branch popup and the Git window show them: `dev`, or
//! `origin/dev` for a remote one.

use std::collections::BTreeSet;

use db::kvp::KeyValueStore;
use gpui::{App, AppContext as _, Entity};
use project::git_store::Repository;
use util::ResultExt as _;

const NAMESPACE: &str = "vega_favorite_branches";

pub fn load(repository: &Entity<Repository>, cx: &App) -> BTreeSet<String> {
    KeyValueStore::global(cx)
        .scoped(NAMESPACE)
        .read(&key(repository, cx))
        .log_err()
        .flatten()
        .map(|saved| parse(&saved))
        // Until the first change, as in PhpStorm.
        .unwrap_or_else(|| ["main", "master"].map(str::to_string).into())
}

/// Stars `name`, or removes its star, and returns the favorites after that.
pub fn toggle(repository: &Entity<Repository>, name: &str, cx: &App) -> BTreeSet<String> {
    let favorites = toggled(load(repository, cx), name);
    let key = key(repository, cx);
    let store = KeyValueStore::global(cx);
    if let Some(value) = serde_json::to_string(&favorites).log_err() {
        cx.background_spawn(async move {
            store.scoped(NAMESPACE).write(key, value).await.log_err();
        })
        .detach();
    }
    favorites
}

fn key(repository: &Entity<Repository>, cx: &App) -> String {
    repository
        .read(cx)
        .work_directory_abs_path
        .to_string_lossy()
        .into_owned()
}

fn parse(saved: &str) -> BTreeSet<String> {
    serde_json::from_str(saved).log_err().unwrap_or_default()
}

fn toggled(mut favorites: BTreeSet<String>, name: &str) -> BTreeSet<String> {
    if !favorites.remove(name) {
        favorites.insert(name.to_string());
    }
    favorites
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggling_twice_removes_the_star_and_survives_saving() {
        let favorites = toggled(toggled(BTreeSet::new(), "main"), "origin/dev");
        let saved = serde_json::to_string(&favorites).expect("serializes");
        assert_eq!(parse(&saved), favorites);
        assert_eq!(
            toggled(favorites, "main"),
            BTreeSet::from(["origin/dev".to_string()])
        );
        assert_eq!(parse("not json"), BTreeSet::new());
    }
}
