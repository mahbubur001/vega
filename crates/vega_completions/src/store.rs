//! The PHP functions that can be called: PHP's own, those of the include
//! paths (WordPress), and those of the project.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use collections::{HashMap, HashSet};
use fs::Fs;
use futures::{StreamExt as _, stream};
use gpui::{App, AppContext as _, BackgroundExecutor, Context, Entity, EntityId, Global, Task};
use php_completion::Function;
use php_settings::{PhpConfig, PhpSettingsStore};
use project::{PathChange, Project, WorktreeId};
use util::{ResultExt as _, rel_path::RelPath};

const LEVEL: &str = "8.4";
const MAX_FILE_LEN: u64 = 4 * 1024 * 1024;
const FILES_AT_ONCE: usize = 16;

/// The extensions that nearly every PHP has. The stubs know hundreds.
const EXTENSIONS: &[&str] = &[
    "bcmath",
    "calendar",
    "Core",
    "ctype",
    "curl",
    "date",
    "dom",
    "exif",
    "fileinfo",
    "filter",
    "ftp",
    "gd",
    "gettext",
    "hash",
    "iconv",
    "imagick",
    "intl",
    "json",
    "libxml",
    "mbstring",
    "mysqli",
    "openssl",
    "pcntl",
    "pcre",
    "PDO",
    "Phar",
    "posix",
    "random",
    "readline",
    "Reflection",
    "session",
    "SimpleXML",
    "soap",
    "sockets",
    "sodium",
    "SPL",
    "standard",
    "superglobals",
    "tokenizer",
    "xml",
    "xmlreader",
    "xmlwriter",
    "Zend OPcache",
    "zip",
    "zlib",
];

#[derive(Default)]
pub struct Functions {
    pub all: Vec<Function>,
    /// In small letters.
    names: HashSet<Box<str>>,
}

impl Functions {
    pub fn new(all: Vec<Function>) -> Self {
        let names = all
            .iter()
            .map(|function| function.name.to_ascii_lowercase().into())
            .collect();
        Self { all, names }
    }

    pub fn contains(&self, name: &str) -> bool {
        self.names.contains(name.to_ascii_lowercase().as_str())
    }
}

/// What the functions of the libraries depend on.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Libraries {
    level: String,
    extensions: Vec<String>,
    include_paths: Vec<PathBuf>,
}

#[derive(Default)]
struct ProjectFunctions {
    files: HashMap<(WorktreeId, Arc<RelPath>), Vec<Function>>,
    /// Put together from the files, until one changes.
    all: Option<Arc<Functions>>,
}

pub struct FunctionStore {
    /// How many are being read.
    loading: usize,
    libraries: HashMap<Libraries, Arc<Functions>>,
    projects: HashMap<EntityId, ProjectFunctions>,
}

struct GlobalStore(Entity<FunctionStore>);

impl Global for GlobalStore {}

impl FunctionStore {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(store) = cx.try_global::<GlobalStore>() {
            return store.0.clone();
        }
        let store = cx.new(|_| Self {
            loading: 0,
            libraries: HashMap::default(),
            projects: HashMap::default(),
        });
        cx.set_global(GlobalStore(store.clone()));
        store
    }

    /// Whether there will be more in a moment.
    pub fn is_loading(&self) -> bool {
        self.loading > 0
    }

    /// The project's own functions and those of its libraries, as far as they
    /// are read by now. The first call starts that.
    pub fn functions(
        &mut self,
        project: &Entity<Project>,
        config: &PhpConfig,
        cx: &mut Context<Self>,
    ) -> [Arc<Functions>; 2] {
        // Files of a project on another computer aren't on this one.
        if !project.read(cx).is_local() {
            return Default::default();
        }
        let id = project.entity_id();
        let is_new = !self.projects.contains_key(&id);
        self.projects.entry(id).or_default();
        if is_new {
            self.watch(project, cx);
        }
        let libraries = self.libraries(project, config, cx);
        let own = self.projects.entry(id).or_default();
        let files = &own.files;
        let own = own
            .all
            .get_or_insert_with(|| {
                Arc::new(Functions::new(files.values().flatten().cloned().collect()))
            })
            .clone();
        [own, libraries]
    }

    fn libraries(
        &mut self,
        project: &Entity<Project>,
        config: &PhpConfig,
        cx: &mut Context<Self>,
    ) -> Arc<Functions> {
        let key = Libraries {
            level: config
                .language_level
                .clone()
                .unwrap_or_else(|| LEVEL.to_string()),
            extensions: config.stubs.clone().unwrap_or_else(|| {
                EXTENSIONS
                    .iter()
                    .map(|extension| extension.to_string())
                    .collect()
            }),
            include_paths: config.include_paths(),
        };
        if let Some(functions) = self.libraries.get(&key) {
            return functions.clone();
        }
        let functions = Arc::<Functions>::default();
        self.libraries.insert(key.clone(), functions.clone());
        self.loading += 1;
        let fs = project.read(cx).fs().clone();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn({
                    let key = key.clone();
                    async move { read_libraries(fs, &key, &executor).await }
                })
                .await;
            this.update(cx, |this, _| {
                this.loading -= 1;
                this.libraries.insert(key, Arc::new(read));
            })
            .ok();
        })
        .detach();
        functions
    }

    fn watch(&mut self, project: &Entity<Project>, cx: &mut Context<Self>) {
        let id = project.entity_id();
        cx.observe_release(project, move |this, _, _| {
            this.projects.remove(&id);
        })
        .detach();
        // They are loaded after the first question, and can change later.
        let weak_project = project.downgrade();
        let settings = PhpSettingsStore::global(cx);
        cx.observe(&settings, move |this, _, cx| {
            if let Some(project) = weak_project.upgrade()
                && let Some(config) = php_settings::cached_config(&project, cx)
            {
                this.libraries(&project, &config, cx);
            }
        })
        .detach();
        cx.subscribe(project, move |this, project, event, cx| match event {
            project::Event::WorktreeUpdatedEntries(worktree, changes) => {
                let mut changed = Vec::new();
                for (path, _, change) in changes.iter() {
                    if !is_own_php(path) {
                        continue;
                    }
                    if *change == PathChange::Removed {
                        this.set_file(id, (*worktree, path.clone()), Vec::new());
                    } else {
                        changed.push(path.clone());
                    }
                }
                this.read(&project, *worktree, changed, cx);
            }
            project::Event::WorktreeRemoved(worktree) => {
                if let Some(own) = this.projects.get_mut(&id) {
                    own.files.retain(|(of, _), _| of != worktree);
                    own.all = None;
                }
            }
            _ => {}
        })
        .detach();
        let folders: Vec<_> = project
            .read(cx)
            .visible_worktrees(cx)
            .map(|worktree| {
                let worktree = worktree.read(cx);
                let files = worktree
                    .files(false, 0)
                    .filter(|entry| is_own_php(&entry.path) && entry.size <= MAX_FILE_LEN)
                    .map(|entry| entry.path.clone())
                    .collect::<Vec<_>>();
                (worktree.id(), files)
            })
            .collect();
        for (worktree, files) in folders {
            self.read(project, worktree, files, cx);
        }
    }

    fn set_file(
        &mut self,
        project: EntityId,
        file: (WorktreeId, Arc<RelPath>),
        functions: Vec<Function>,
    ) {
        let Some(own) = self.projects.get_mut(&project) else {
            return;
        };
        let has_changed = if functions.is_empty() {
            own.files.remove(&file).is_some()
        } else {
            own.files.get(&file) != Some(&functions)
        };
        if has_changed {
            own.all = None;
            if !functions.is_empty() {
                own.files.insert(file, functions);
            }
        }
    }

    fn read(
        &mut self,
        project: &Entity<Project>,
        worktree_id: WorktreeId,
        files: Vec<Arc<RelPath>>,
        cx: &mut Context<Self>,
    ) {
        if files.is_empty() {
            return;
        }
        let id = project.entity_id();
        let Some(worktree) = project.read(cx).worktree_for_id(worktree_id, cx) else {
            return;
        };
        let worktree = worktree.read(cx);
        if !worktree.is_visible() {
            return;
        }
        let files: Vec<_> = files
            .into_iter()
            .map(|path| (worktree.absolutize(&path), path))
            .collect();
        let fs = project.read(cx).fs().clone();
        let executor = cx.background_executor().clone();
        let reading: Task<Vec<_>> = cx.background_spawn(async move {
            stream::iter(files.into_iter().map(|(place, path)| {
                let fs = fs.clone();
                executor.spawn(async move { (path, read_file(&*fs, &place, LEVEL).await) })
            }))
            .buffer_unordered(FILES_AT_ONCE)
            .collect()
            .await
        });
        self.loading += 1;
        cx.spawn(async move |this, cx| {
            let read = reading.await;
            this.update(cx, |this, _| {
                this.loading -= 1;
                for (path, functions) in read {
                    this.set_file(id, (worktree_id, path), functions);
                }
            })
            .ok();
        })
        .detach();
    }
}

fn is_own_php(path: &RelPath) -> bool {
    path.extension() == Some("php")
        && !path
            .components()
            .any(|folder| matches!(folder, "vendor" | "node_modules"))
}

async fn read_file(fs: &dyn Fs, path: &Path, level: &str) -> Vec<Function> {
    match fs.load(path).await {
        Ok(text) => php_completion::functions(&text, level),
        // Not UTF-8, or gone by now.
        Err(_) => Vec::new(),
    }
}

async fn read_libraries(
    fs: Arc<dyn Fs>,
    libraries: &Libraries,
    executor: &BackgroundExecutor,
) -> Functions {
    let stubs = php_settings::stubs::stubs_dir();
    let mut folders: Vec<PathBuf> = libraries
        .extensions
        .iter()
        .map(|extension| stubs.join(extension))
        .collect();
    folders.extend(libraries.include_paths.iter().cloned());
    let mut files = Vec::new();
    while let Some(folder) = folders.pop() {
        let Ok(mut entries) = fs.read_dir(&folder).await else {
            continue;
        };
        while let Some(entry) = entries.next().await {
            let Some(path) = entry.log_err() else {
                continue;
            };
            let Some(metadata) = fs.metadata(&path).await.ok().flatten() else {
                continue;
            };
            if metadata.is_dir {
                // A link could lead back up.
                if !metadata.is_symlink {
                    folders.push(path);
                }
            } else if path.extension().is_some_and(|extension| extension == "php")
                && metadata.len <= MAX_FILE_LEN
            {
                files.push(path);
            }
        }
    }
    files.sort();
    let level: Arc<str> = libraries.level.as_str().into();
    let mut all: Vec<Function> = Vec::new();
    let mut reading = stream::iter(files.into_iter().map(|path| {
        let (fs, level) = (fs.clone(), level.clone());
        executor.spawn(async move { read_file(&*fs, &path, &level).await })
    }))
    .buffered(FILES_AT_ONCE);
    while let Some(functions) = reading.next().await {
        all.extend(functions);
    }
    // Polyfills declare again what PHP has.
    let mut seen = HashSet::default();
    all.retain(|function| {
        seen.insert((
            function.namespace.clone(),
            function.name.to_ascii_lowercase(),
        ))
    });
    Functions::new(all)
}
