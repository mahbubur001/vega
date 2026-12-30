//! The words the user accepted: personal ones, and per project the ones in
//! `.vega/dictionary.txt`, which can be committed for the team. One word per
//! line, sorted; lines that start with `#` are notes.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result};
use collections::{HashMap, HashSet};
use fs::Fs;
use gpui::{App, AppContext as _, Context, Entity, Global, Task};
use util::ResultExt as _;

use crate::{
    dictionary::{Dictionary, Speller},
    words::words,
};

pub struct SpellingStore {
    fs: Arc<dyn Fs>,
    dictionary: Option<Arc<Dictionary>>,
    loading_dictionary: bool,
    personal: Option<HashSet<String>>,
    projects: HashMap<PathBuf, ProjectWords>,
    /// What [`Self::speller`] put together, until a word changes.
    accepted: HashMap<Option<PathBuf>, Arc<HashSet<String>>>,
    last_write: Task<()>,
}

#[derive(Default)]
struct ProjectWords {
    /// From `.vega/dictionary.txt`.
    saved: HashSet<String>,
    /// The project's own names: its folder, its package and its namespaces.
    own: HashSet<String>,
}

struct GlobalStore(Entity<SpellingStore>);

impl Global for GlobalStore {}

pub fn personal_dictionary() -> PathBuf {
    paths::config_dir().join("dictionary.txt")
}

pub fn project_dictionary(root: &Path) -> PathBuf {
    root.join(paths::local_settings_folder_name())
        .join("dictionary.txt")
}

impl SpellingStore {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(store) = cx.try_global::<GlobalStore>() {
            return store.0.clone();
        }
        let fs = <dyn Fs>::global(cx);
        let store = cx.new(|_| Self {
            fs,
            dictionary: None,
            loading_dictionary: false,
            personal: None,
            projects: HashMap::default(),
            accepted: HashMap::default(),
            last_write: Task::ready(()),
        });
        cx.set_global(GlobalStore(store.clone()));
        store
    }

    /// What to check a file of the project folder `root` with. `None` until
    /// it is loaded; the store notifies once it is.
    pub fn speller(
        &mut self,
        root: Option<&Path>,
        technical: bool,
        cx: &mut Context<Self>,
    ) -> Option<Speller> {
        if !self.loading_dictionary {
            self.loading_dictionary = true;
            cx.spawn(async move |this, cx| {
                let dictionary = cx.background_spawn(async { Dictionary::load() }).await;
                this.update(cx, |this, cx| {
                    this.dictionary = dictionary.log_err().map(Arc::new);
                    cx.notify();
                })
                .ok();
            })
            .detach();
            self.reload(None, cx);
        }
        if let Some(root) = root
            && !self.projects.contains_key(root)
        {
            self.projects
                .insert(root.to_path_buf(), ProjectWords::default());
            self.reload(Some(root.to_path_buf()), cx);
        }
        let dictionary = self.dictionary.clone()?;
        let personal = self.personal.as_ref()?;
        let accepted = self
            .accepted
            .entry(root.map(Path::to_path_buf))
            .or_insert_with(|| {
                let project = root.and_then(|root| self.projects.get(root));
                Arc::new(
                    personal
                        .iter()
                        .chain(
                            project
                                .into_iter()
                                .flat_map(|p| p.saved.iter().chain(&p.own)),
                        )
                        .cloned()
                        .collect(),
                )
            })
            .clone();
        Some(Speller {
            dictionary,
            accepted,
            technical,
        })
    }

    /// Reads the personal words, or those of a project folder, again.
    pub fn reload(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        let fs = self.fs.clone();
        cx.spawn(async move |this, cx| {
            let words = cx
                .background_spawn({
                    let root = root.clone();
                    async move {
                        let path = root
                            .as_deref()
                            .map_or_else(personal_dictionary, project_dictionary);
                        let saved = parse(&fs.load(&path).await.unwrap_or_default());
                        let own = match &root {
                            Some(root) => own_names(fs.as_ref(), root).await,
                            None => HashSet::default(),
                        };
                        ProjectWords { saved, own }
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                match root {
                    Some(root) => {
                        this.projects.insert(root, words);
                    }
                    None => this.personal = Some(words.saved),
                }
                this.changed(cx);
            })
            .ok();
        })
        .detach();
    }

    /// The files of a project folder changed; read them again if they are used.
    pub fn reload_project(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.projects.contains_key(&root) {
            self.reload(Some(root), cx);
        }
    }

    /// Adds `word` to the project's dictionary, or to the personal one if
    /// there is no `root`.
    pub fn save_word(
        &mut self,
        word: &str,
        root: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.change(word, root, true, cx)
    }

    pub fn remove_word(
        &mut self,
        word: &str,
        root: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.change(word, root, false, cx)
    }

    fn change(
        &mut self,
        word: &str,
        root: Option<PathBuf>,
        add: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let word = word.to_lowercase();
        let words = match &root {
            Some(root) => &mut self.projects.entry(root.clone()).or_default().saved,
            None => self.personal.get_or_insert_default(),
        };
        if add {
            words.insert(word.clone());
        } else {
            words.remove(&word);
        }
        self.changed(cx);

        let fs = self.fs.clone();
        let path = root
            .as_deref()
            .map_or_else(personal_dictionary, project_dictionary);
        // One after the other, so quick changes don't overwrite each other.
        let previous = std::mem::replace(&mut self.last_write, Task::ready(()));
        let (done_tx, done_rx) = futures::channel::oneshot::channel();
        self.last_write = cx.background_spawn(async move {
            previous.await;
            done_tx
                .send(write(fs.as_ref(), &path, &word, add).await)
                .ok();
        });
        cx.background_spawn(async move { done_rx.await.context("the dictionary wasn't saved")? })
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.accepted.clear();
        cx.notify();
    }
}

async fn write(fs: &dyn Fs, path: &Path, word: &str, add: bool) -> Result<()> {
    if let Some(folder) = path.parent() {
        fs.create_dir(folder).await?;
    }
    // A file that is there but can't be read must not be replaced.
    let current = if fs.is_file(path).await {
        fs.load(path).await?
    } else {
        String::new()
    };
    fs.atomic_write(path.to_path_buf(), updated(&current, word, add))
        .await
        .with_context(|| format!("couldn't save {}", path.display()))
}

fn parse(text: &str) -> HashSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_lowercase)
        .collect()
}

fn updated(text: &str, word: &str, add: bool) -> String {
    let (notes, mut words): (Vec<&str>, Vec<&str>) = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .partition(|line| line.trim_start().starts_with('#'));
    words.retain(|line| line.trim().to_lowercase() != word);
    if add {
        words.push(word);
    }
    words.sort_by_key(|line| line.to_lowercase());
    notes
        .into_iter()
        .chain(words)
        .flat_map(|line| [line, "\n"])
        .collect()
}

/// The words of the folder's name, and of the names and namespaces in
/// `composer.json` and `package.json`.
async fn own_names(fs: &dyn Fs, root: &Path) -> HashSet<String> {
    let mut names = Vec::new();
    if let Some(folder) = root.file_name() {
        names.push(folder.to_string_lossy().into_owned());
    }
    for file in ["composer.json", "package.json"] {
        let Ok(text) = fs.load(&root.join(file)).await else {
            continue;
        };
        let Some(package) = serde_json::from_str::<serde_json::Value>(&text).log_err() else {
            continue;
        };
        names.extend(package["name"].as_str().map(str::to_string));
        for section in ["autoload", "autoload-dev"] {
            if let Some(namespaces) = package[section]["psr-4"].as_object() {
                names.extend(namespaces.keys().cloned());
            }
        }
    }
    names
        .iter()
        .map(|name| name.replace('@', " "))
        .flat_map(|name| {
            words(&name, false)
                .into_iter()
                .map(|range| name[range].to_lowercase())
                .collect::<Vec<_>>()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_notes_and_sorts_words() {
        let text = updated("# Team words\nzebra\nApple\n", "mango", true);
        assert_eq!(text, "# Team words\nApple\nmango\nzebra\n");
        assert_eq!(
            updated(&text, "apple", false),
            "# Team words\nmango\nzebra\n"
        );
        assert_eq!(updated(&text, "mango", true), text);
        assert_eq!(
            parse(&text),
            ["apple", "mango", "zebra"]
                .map(String::from)
                .into_iter()
                .collect()
        );
    }

    #[gpui::test]
    async fn a_project_knows_its_own_names(cx: &mut gpui::TestAppContext) {
        let fs = fs::FakeFs::new(cx.executor());
        fs.insert_tree(
            "/dev/classified-listng",
            serde_json::json!({
                "composer.json": r#"{"name":"radiustheme/clasified","autoload":{"psr-4":{"Rtcl\\":"app"}}}"#,
            }),
        )
        .await;
        let names = own_names(fs.as_ref(), Path::new("/dev/classified-listng")).await;
        for name in ["rtcl", "radiustheme", "clasified", "listng"] {
            assert!(names.contains(name), "{name} in {names:?}");
        }
    }
}
