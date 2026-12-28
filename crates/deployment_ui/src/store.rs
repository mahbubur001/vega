//! One deployment engine per local worktree that has `.vega/deployment.json`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use collections::HashMap;
use deployment::engine::LogLine;
use deployment::engine::{Engine, FsEvent};
use deployment::project::{CONFIG_PATH, locate_config};
use deployment::prompt::{Level, Prompter};
use deployment::queue::{TaskInfo, TaskStatus};
use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui::{App, AppContext as _, Context, Entity, SharedString, Task, WeakEntity};
use gpui_tokio::Tokio;
use language::BufferEvent;
use project::buffer_store::BufferStoreEvent;
use project::{PathChange, Project, WorktreeId};
use zed_actions::deployment::{
    AfterCommit, ConfiguredRoots, DefaultServerName, UploadAfterCommit, UploadAfterCommitHooks,
};

use crate::prompter::WindowPrompter;

/// What the status bar shows about transfers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransfersStatus {
    pub active: usize,
    pub current: Option<SharedString>,
}

pub struct DeploymentStore {
    project: WeakEntity<Project>,
    engines: HashMap<WorktreeId, Arc<Engine>>,
    prompter: Arc<WindowPrompter>,
    transfers: TransfersStatus,
    /// Recent engine log lines (File Transfers › Log), oldest first.
    log: std::collections::VecDeque<LogLine>,
    _tasks: Vec<Task<()>>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl DeploymentStore {
    /// The engine asks the user through `prompter`; the caller shows its
    /// requests in the workspace window.
    pub(crate) fn new(
        project: Entity<Project>,
        prompter: Arc<WindowPrompter>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = vec![cx.subscribe(&project, Self::on_project_event)];
        let buffer_store = project.read(cx).buffer_store().clone();
        subscriptions.push(cx.subscribe(&buffer_store, |this, _, event, cx| {
            if let BufferStoreEvent::BufferAdded(buffer) = event {
                this.watch_buffer(buffer, cx);
            }
        }));

        let mut this = Self {
            project: project.downgrade(),
            engines: HashMap::default(),
            prompter,
            transfers: TransfersStatus::default(),
            log: std::collections::VecDeque::new(),
            _tasks: Vec::new(),
            _subscriptions: subscriptions,
        };

        for buffer in buffer_store.read(cx).buffers().collect::<Vec<_>>() {
            this.watch_buffer(&buffer, cx);
        }
        let worktrees: Vec<_> = project
            .read(cx)
            .visible_worktrees(cx)
            .map(|worktree| worktree.read(cx).id())
            .collect();
        for worktree_id in worktrees {
            this.load_engine(worktree_id, cx);
        }
        this
    }

    pub fn transfers(&self) -> &TransfersStatus {
        &self.transfers
    }

    pub(crate) fn absolute_path(
        &self,
        project_path: &project::ProjectPath,
        cx: &App,
    ) -> Option<PathBuf> {
        self.project
            .upgrade()?
            .read(cx)
            .absolute_path(project_path, cx)
    }

    pub(crate) fn log(&self) -> &std::collections::VecDeque<LogLine> {
        &self.log
    }

    pub(crate) fn clear_log(&mut self, cx: &mut Context<Self>) {
        self.log.clear();
        for engine in self.engines.values() {
            engine.queue.clear_finished();
        }
        cx.notify();
    }

    /// Every transfer the engines know about (newest first), with its engine.
    pub(crate) fn tasks(&self) -> Vec<(Arc<Engine>, TaskInfo)> {
        let mut tasks: Vec<(Arc<Engine>, TaskInfo)> = self
            .engines
            .values()
            .flat_map(|engine| {
                engine
                    .queue
                    .tasks()
                    .into_iter()
                    .map(move |task| (engine.clone(), task))
            })
            .collect();
        tasks.sort_by(|(_, a), (_, b)| b.queued_at.cmp(&a.queued_at).then(b.id.cmp(&a.id)));
        tasks
    }

    /// The engine whose project root contains `path`.
    pub fn engine_for_path(&self, path: &Path) -> Option<Arc<Engine>> {
        self.engines
            .values()
            .filter(|engine| path.starts_with(engine.root()))
            .max_by_key(|engine| engine.root().as_os_str().len())
            .cloned()
    }

    /// The engine that opened `path` as a copy of a file on the server
    /// (Remote Host "edit on server"); such copies live outside the project.
    pub fn engine_for_remote_edit(&self, path: &Path) -> Option<Arc<Engine>> {
        self.engines
            .values()
            .find(|engine| engine.remote_edit(path).is_some())
            .cloned()
    }

    /// The project's deployment engines, one per configured local folder.
    pub fn engines(&self) -> Vec<Arc<Engine>> {
        let mut engines: Vec<_> = self.engines.values().cloned().collect();
        engines.sort_by(|a, b| a.root().cmp(b.root()));
        engines
    }

    fn worktree_root(&self, worktree_id: WorktreeId, cx: &App) -> Option<PathBuf> {
        let worktree = self
            .project
            .upgrade()?
            .read(cx)
            .worktree_for_id(worktree_id, cx)?;
        let worktree = worktree.read(cx);
        worktree
            .is_local()
            .then(|| worktree.abs_path().to_path_buf())
    }

    fn on_project_event(
        &mut self,
        _: Entity<Project>,
        event: &project::Event,
        cx: &mut Context<Self>,
    ) {
        match event {
            project::Event::WorktreeAdded(worktree_id) => self.load_engine(*worktree_id, cx),
            project::Event::WorktreeRemoved(worktree_id) => {
                if let Some(engine) = self.engines.remove(worktree_id) {
                    set_configured(&engine, false, cx);
                }
            }
            project::Event::WorktreeUpdatedEntries(worktree_id, entries) => {
                let Some(root) = self.worktree_root(*worktree_id, cx) else {
                    return;
                };
                let config_changed = entries
                    .iter()
                    .any(|(path, _, _)| path.as_std_path() == Path::new(CONFIG_PATH));
                if config_changed {
                    match self.engines.get(worktree_id) {
                        Some(engine) => {
                            let engine = engine.clone();
                            // Observers (menu bar, status bar) refresh once it is reloaded.
                            let reload = cx.background_spawn(async move { engine.reload_config() });
                            cx.spawn(async move |this, cx| {
                                reload.await;
                                this.update(cx, |_, cx| cx.notify()).ok();
                            })
                            .detach();
                        }
                        None => self.load_engine(*worktree_id, cx),
                    }
                }

                // External changes and deletes; saves from VEGA come through
                // the buffer hook and the engine ignores the duplicate.
                let Some(engine) = self.engines.get(worktree_id).cloned() else {
                    return;
                };
                let changes = fs_changes(&root, entries);
                if !changes.is_empty() {
                    Tokio::spawn(cx, async move {
                        for change in changes {
                            let event = match &change {
                                FsChange::Changed(path) => FsEvent::Changed(path),
                                FsChange::Removed(path) => FsEvent::Removed(path),
                                FsChange::Renamed(from, to) => FsEvent::Renamed(from, to),
                            };
                            engine.on_fs_event(event).await;
                        }
                    })
                    .detach();
                }
            }
            _ => {}
        }
    }

    fn load_engine(&mut self, worktree_id: WorktreeId, cx: &mut Context<Self>) {
        if self.engines.contains_key(&worktree_id) {
            return;
        }
        let Some(root) = self.worktree_root(worktree_id, cx) else {
            return;
        };
        let prompter: Arc<dyn Prompter> = self.prompter.clone();
        let credentials = crate::secrets::credentials(cx);
        let load = Tokio::spawn(cx, async move {
            locate_config(&root)
                .exists
                .then(|| Engine::new(&root, prompter, credentials))
        });
        let task = cx.spawn(async move |this, cx| {
            let Some(engine) = load.await.ok().flatten() else {
                return;
            };
            this.update(cx, |this, cx| {
                set_configured(&engine, true, cx);
                this.watch_transfers(&engine, cx);
                this.watch_log(&engine, cx);
                this.engines.insert(worktree_id, engine);
                cx.notify();
            })
            .ok();
        });
        self._tasks.push(task);
    }

    fn watch_buffer(&mut self, buffer: &Entity<language::Buffer>, cx: &mut Context<Self>) {
        self.check_deployed_copy(buffer, cx);
        let subscription = cx.subscribe(buffer, |this, buffer, event, cx| {
            if !matches!(event, BufferEvent::Saved) {
                return;
            }
            let Some(path) = buffer
                .read(cx)
                .file()
                .and_then(|file| file.as_local())
                .map(|file| file.abs_path(cx))
            else {
                return;
            };
            let explicit = !workspace::vega_autosave::take(&path, cx);
            if let Some(engine) = this
                .engine_for_path(&path)
                .or_else(|| this.engine_for_remote_edit(&path))
            {
                Tokio::spawn(cx, async move { engine.on_saved(&path, explicit).await }).detach();
            }
        });
        self._subscriptions.push(subscription);
    }

    /// Warns when a project file just opened changed on the default server since
    /// it was last transferred (Deployment › Options › Notify of remote changes).
    fn check_deployed_copy(&mut self, buffer: &Entity<language::Buffer>, cx: &mut Context<Self>) {
        let Some(path) = buffer
            .read(cx)
            .file()
            .and_then(|file| file.as_local())
            .map(|file| file.abs_path(cx))
        else {
            return;
        };
        let Some(engine) = self.engine_for_path(&path) else {
            return;
        };
        let prompter = self.prompter.clone();
        Tokio::spawn(cx, async move {
            if let Ok(true) = engine.deployed_copy_changed(&path).await {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let server = engine
                    .default_server()
                    .map(|server| server.server.name)
                    .unwrap_or_default();
                prompter.notify(
                    Level::Warning,
                    &format!(
                        "{name} changed on {server} since your last upload. Use Compare with Deployed Version before overwriting it."
                    ),
                );
            }
        })
        .detach();
    }

    /// Collects the engine's log lines for the File Transfers panel.
    fn watch_log(&mut self, engine: &Arc<Engine>, cx: &mut Context<Self>) {
        const MAX_LOG: usize = 1000;
        let (line_tx, mut line_rx) = mpsc::unbounded::<LogLine>();
        let mut lines = engine.subscribe_log();
        let forward = Tokio::spawn(cx, async move {
            loop {
                match lines.recv().await {
                    Ok(line) => {
                        if line_tx.unbounded_send(line).is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        let collect = cx.spawn(async move |this, cx| {
            let _forward = forward;
            while let Some(line) = line_rx.next().await {
                let result = this.update(cx, |this, cx| {
                    this.log.push_back(line);
                    while this.log.len() > MAX_LOG {
                        this.log.pop_front();
                    }
                    cx.notify();
                });
                if result.is_err() {
                    break;
                }
            }
        });
        self._tasks.push(collect);
    }

    /// Keeps [`TransfersStatus`] up to date from the engine's queue.
    fn watch_transfers(&mut self, engine: &Arc<Engine>, cx: &mut Context<Self>) {
        let (changed_tx, mut changed_rx) = mpsc::unbounded::<()>();
        let mut events = engine.queue.subscribe();
        let forward = Tokio::spawn(cx, async move {
            loop {
                match events.recv().await {
                    Ok(_) => {
                        if changed_tx.unbounded_send(()).is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        let update = cx.spawn(async move |this, cx| {
            let _forward = forward;
            while changed_rx.next().await.is_some() {
                let result = this.update(cx, |this, cx| {
                    this.refresh_transfers();
                    cx.notify();
                });
                if result.is_err() {
                    break;
                }
            }
        });
        self._tasks.push(update);
    }

    fn refresh_transfers(&mut self) {
        let tasks: Vec<_> = self
            .engines
            .values()
            .flat_map(|engine| engine.queue.tasks())
            .filter(|task| task.status.is_active())
            .collect();
        let current = tasks
            .iter()
            .find(|task| task.status == TaskStatus::Running)
            .or(tasks.first())
            .map(|task| {
                let name = Path::new(&task.source)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| task.source.clone());
                SharedString::from(format!("{name} → {}", task.server_name))
            });
        self.transfers = TransfersStatus {
            active: tasks.len(),
            current,
        };
    }

    /// What the Deployment Servers dialog needs for this project: the root of
    /// its first local folder, that folder's engine if it has a config, and
    /// the prompter for host-key and password questions.
    pub(crate) fn servers_dialog_context(
        &self,
        cx: &App,
    ) -> Option<(PathBuf, Option<Arc<Engine>>, Arc<dyn Prompter>)> {
        let project = self.project.upgrade()?;
        let worktree = project.read(cx).visible_worktrees(cx).next()?;
        let worktree = worktree.read(cx);
        if !worktree.is_local() {
            return None;
        }
        let root = worktree.abs_path().to_path_buf();
        let engine = self.engines.get(&worktree.id()).cloned();
        let prompter: Arc<dyn Prompter> = self.prompter.clone();
        Some((root, engine, prompter))
    }

    pub fn cancel_transfers(&self) {
        for engine in self.engines.values() {
            engine.cancel(None);
        }
    }
}

fn set_configured(engine: &Arc<Engine>, configured: bool, cx: &mut App) {
    let root = engine.root();
    let roots = cx.default_global::<ConfiguredRoots>();
    if configured {
        roots.0.insert(root.to_path_buf());
    } else {
        roots.0.remove(root);
    }
    let engines = &mut cx.default_global::<EnginesByRoot>().0;
    if configured {
        engines.insert(root.to_path_buf(), Arc::downgrade(engine));
    } else {
        engines.remove(root);
    }
}

/// Every open project folder's engine, for lookups that have only a path
/// (menu labels naming the default server).
#[derive(Default)]
struct EnginesByRoot(HashMap<PathBuf, std::sync::Weak<Engine>>);

impl gpui::Global for EnginesByRoot {}

/// The engines of the project folders inside a repository, or around it.
fn engines_of_repository(work_directory: &Path, cx: &App) -> Vec<Arc<Engine>> {
    let Some(engines) = cx.try_global::<EnginesByRoot>() else {
        return Vec::new();
    };
    let mut engines: Vec<(&PathBuf, Arc<Engine>)> = engines
        .0
        .iter()
        .filter(|(root, _)| root.starts_with(work_directory) || work_directory.starts_with(root))
        .filter_map(|(root, engine)| Some((root, engine.upgrade()?)))
        .collect();
    engines.sort_by_key(|(root, _)| *root);
    engines.into_iter().map(|(_, engine)| engine).collect()
}

/// Lets menus name the default server ("Upload to Production").
pub(crate) fn init(cx: &mut App) {
    cx.set_global(UploadAfterCommitHooks {
        get: std::rc::Rc::new(|work_directory, cx| {
            let engine = engines_of_repository(work_directory, cx)
                .into_iter()
                .next()?;
            let servers: Vec<(String, String)> = engine
                .servers()
                .into_iter()
                .map(|resolved| resolved.server)
                .filter(|server| {
                    server.kind.transfers() || server.kind == deployment::config::ServerType::Group
                })
                .map(|server| (server.id, server.name))
                .collect();
            if servers.is_empty() {
                return None;
            }
            let selected = engine.config().options().upload_after_commit.clone();
            Some(UploadAfterCommit { servers, selected })
        }),
        set: std::rc::Rc::new(|work_directory, id, cx| {
            let Some(engine) = engines_of_repository(work_directory, cx).into_iter().next() else {
                return;
            };
            let result = {
                let mut config = engine.config_mut();
                let mut options = config.options().clone();
                options.upload_after_commit = id;
                config.set_options(options)
            };
            if let Err(error) = result {
                engine.prompter().notify(
                    Level::Error,
                    &format!("Couldn't change the upload after a commit: {error}"),
                );
            }
            engine.reload_config();
        }),
    });
    cx.set_global(DefaultServerName(std::rc::Rc::new(|path, cx| {
        let engines = cx.try_global::<EnginesByRoot>()?;
        let engine = engines
            .0
            .iter()
            .filter(|(root, _)| path.starts_with(root))
            .max_by_key(|(root, _)| root.as_os_str().len())
            .and_then(|(_, engine)| engine.upgrade())?;
        engine.default_server().map(|server| server.server.name)
    })));
    cx.set_global(AfterCommit(std::rc::Rc::new(|work_directory, cx| {
        let engines = engines_of_repository(&work_directory, cx);
        for engine in engines {
            let Some(server_id) = engine.config().options().upload_after_commit.clone() else {
                continue;
            };
            let server = engine
                .servers()
                .into_iter()
                .find(|resolved| resolved.server.id == server_id)
                .map(|resolved| resolved.server.name)
                .unwrap_or_else(|| server_id.clone());
            Tokio::spawn(cx, async move {
                engine.log_line(Level::Info, format!("Uploading to {server} after commit"));
                let message = match engine.upload_commit(Some(&server_id), "HEAD").await {
                    Ok(summary) => (Level::Info, summary.describe("Uploaded", &server)),
                    Err(error) => (
                        Level::Error,
                        format!("Upload to {server} after commit failed: {error}"),
                    ),
                };
                engine.prompter().notify(message.0, &message.1);
            })
            .detach();
        }
    })));
}

/// A worktree change as the deployment engine sees it.
#[derive(Debug, PartialEq, Eq)]
enum FsChange {
    Changed(PathBuf),
    Removed(PathBuf),
    Renamed(PathBuf, PathBuf),
}

/// Turns a worktree update into engine events. A rename arrives as a removal and
/// an addition with the same entry id; only the topmost renamed path is kept,
/// since renaming a folder on the server moves everything inside it.
fn fs_changes(root: &Path, entries: &project::UpdatedEntriesSet) -> Vec<FsChange> {
    let mut removed: HashMap<project::ProjectEntryId, PathBuf> = HashMap::default();
    let mut added: HashMap<project::ProjectEntryId, PathBuf> = HashMap::default();
    for (path, id, change) in entries.iter() {
        let path = root.join(path.as_std_path());
        match change {
            PathChange::Removed => {
                removed.insert(*id, path);
            }
            PathChange::Added => {
                added.insert(*id, path);
            }
            PathChange::Updated | PathChange::AddedOrUpdated | PathChange::Loaded => {}
        }
    }
    let mut renames: Vec<(PathBuf, PathBuf)> = removed
        .iter()
        .filter_map(|(id, from)| Some((from.clone(), added.get(id)?.clone())))
        .collect();
    renames.sort();
    let mut top: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (from, to) in renames {
        if !top.iter().any(|(parent, _)| from.starts_with(parent)) {
            top.push((from, to));
        }
    }
    let renamed = |path: &Path, side: fn(&(PathBuf, PathBuf)) -> &PathBuf| {
        top.iter().any(|pair| path.starts_with(side(pair)))
    };

    let mut changes = Vec::new();
    for (path, id, change) in entries.iter() {
        let path = root.join(path.as_std_path());
        let change = match change {
            PathChange::Loaded => continue,
            PathChange::Removed if renamed(&path, |(from, _)| from) => continue,
            PathChange::Removed if added.contains_key(id) => continue,
            PathChange::Removed => FsChange::Removed(path),
            PathChange::Added if renamed(&path, |(_, to)| to) => continue,
            PathChange::Added | PathChange::Updated | PathChange::AddedOrUpdated => {
                FsChange::Changed(path)
            }
        };
        changes.push(change);
    }
    changes.extend(
        top.into_iter()
            .map(|(from, to)| FsChange::Renamed(from, to)),
    );
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    use project::ProjectEntryId;
    use util::rel_path::RelPath;

    fn rel_path(path: &str) -> &RelPath {
        RelPath::from_unix_str(path).unwrap()
    }

    fn changes(entries: &[(&str, usize, PathChange)]) -> Vec<FsChange> {
        let set: project::UpdatedEntriesSet = entries
            .iter()
            .map(|(path, id, change)| {
                (
                    Arc::from(rel_path(path)),
                    ProjectEntryId::from_usize(*id),
                    *change,
                )
            })
            .collect();
        fs_changes(Path::new("/p"), &set)
    }

    #[test]
    fn rename_of_a_folder_is_one_event() {
        let got = changes(&[
            ("a", 1, PathChange::Removed),
            ("a/x.php", 2, PathChange::Removed),
            ("b", 1, PathChange::Added),
            ("b/x.php", 2, PathChange::Added),
            ("c.php", 3, PathChange::Updated),
            ("d.php", 4, PathChange::Removed),
        ]);
        assert_eq!(
            got,
            [
                FsChange::Changed("/p/c.php".into()),
                FsChange::Removed("/p/d.php".into()),
                FsChange::Renamed("/p/a".into(), "/p/b".into()),
            ]
        );
    }

    #[test]
    fn file_rename_and_plain_add() {
        let got = changes(&[
            ("old.php", 1, PathChange::Removed),
            ("new.php", 1, PathChange::Added),
            ("other.php", 2, PathChange::Added),
        ]);
        assert_eq!(
            got,
            [
                FsChange::Changed("/p/other.php".into()),
                FsChange::Renamed("/p/old.php".into(), "/p/new.php".into()),
            ]
        );
    }
}
