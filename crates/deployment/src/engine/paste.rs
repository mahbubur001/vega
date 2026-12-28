//! Pasting between the server and any local folder (Remote Host ⇄ project),
//! mapping not needed, with live progress for the UI.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use futures::channel::mpsc;
use futures::future::BoxFuture;
use futures::stream::FuturesUnordered;
use futures::{FutureExt as _, StreamExt as _};

use super::{Engine, Summary};
use crate::deploy;
use crate::error::{ErrorCode, RemoteError, Result};
use crate::mapper::join_remote;
use crate::prompt::Level;
use crate::protocol::EntryType;
use crate::queue::{TaskInfo, TaskKind, TaskOutcome};
use crate::with_client;

/// What a paste has done so far, shared between the engine and the UI.
#[derive(Default)]
pub struct PasteProgress {
    state: Mutex<PasteState>,
    cancelled: AtomicBool,
}

#[derive(Clone, Debug, Default)]
pub struct PasteState {
    /// Still looking for files in the pasted folders.
    pub listing: bool,
    /// Files found so far, and their total size in bytes.
    pub files: u32,
    pub bytes: u64,
    /// Files finished (copied or skipped), and their size.
    pub done: u32,
    pub done_bytes: u64,
    pub failed: Vec<PasteFailure>,
    /// The paste's queue tasks (for live byte counts and cancelling).
    pub task_ids: Vec<u64>,
    pub cancelled: bool,
    /// The paste is over (finished, failed or cancelled).
    pub finished: bool,
    /// Why the whole paste failed (e.g. the server was unreachable), as
    /// opposed to single files failing.
    pub error: Option<String>,
}

/// A file that failed, with where it was going (to retry it).
#[derive(Clone, Debug)]
pub struct PasteFailure {
    pub source: String,
    pub destination: String,
    pub error: String,
}

impl PasteProgress {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn state(&self) -> PasteState {
        self.lock().clone()
    }

    fn lock(&self) -> MutexGuard<'_, PasteState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn update(&self, f: impl FnOnce(&mut PasteState)) {
        f(&mut self.lock());
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// A queued file transfer of a paste.
struct Pending {
    source: String,
    destination: String,
    size: u64,
    result: BoxFuture<'static, Result<TaskOutcome>>,
}

impl Engine {
    /// Stops a paste: no more files are queued, and its queued or running
    /// transfers are cancelled.
    pub fn cancel_paste(&self, progress: &PasteProgress) {
        progress.cancelled.store(true, Ordering::SeqCst);
        for id in progress.state().task_ids {
            self.queue.cancel_task(id);
        }
    }

    /// Runs a failed upload or download again, to the same place.
    pub async fn retry(self: &Arc<Self>, task: &TaskInfo) -> Result<()> {
        if !matches!(task.kind, TaskKind::Upload | TaskKind::Download) {
            return Ok(());
        }
        self.queue.forget(task.id);
        let server = &task.server_id;
        let source = &task.source;
        let progress = PasteProgress::new();
        match (task.kind, task.pasted) {
            (TaskKind::Upload, true) => {
                let copy = (PathBuf::from(source), task.target.clone());
                self.remote_upload_to(server, &[copy], false, &progress)
                    .await?;
            }
            (TaskKind::Upload, false) => {
                self.upload(Some(server), &[PathBuf::from(source)], true)
                    .await?;
            }
            (_, true) => {
                let copy = (source.clone(), PathBuf::from(&task.target));
                self.remote_download_to(server, &[copy], false, &progress)
                    .await?;
            }
            (_, false) => {
                self.remote_download(server, std::slice::from_ref(source))
                    .await?;
            }
        }
        Ok(())
    }

    /// Pastes local files or folders onto the server: `copies` are `(local
    /// source, remote destination)` pairs. Uploads start right away (each
    /// creates its folder); empty folders are created afterwards. With
    /// `move_items`, the local sources are deleted afterwards, but only when
    /// every upload succeeded.
    pub async fn remote_upload_to(
        self: &Arc<Self>,
        server_id: &str,
        copies: &[(PathBuf, String)],
        move_items: bool,
        progress: &PasteProgress,
    ) -> Result<Summary> {
        let result = self
            .paste_upload(server_id, copies, move_items, progress)
            .await;
        finish(progress, &result);
        result
    }

    async fn paste_upload(
        self: &Arc<Self>,
        server_id: &str,
        copies: &[(PathBuf, String)],
        move_items: bool,
        progress: &PasteProgress,
    ) -> Result<Summary> {
        let t = Arc::new(self.target_by_id(server_id)?);
        let pool = self.manager.pool(&t.server);
        progress.update(|s| s.listing = true);
        let (tx, rx) = mpsc::unbounded();
        let mut empty_dirs = Vec::new();
        for (local, dest_root) in copies {
            if progress.is_cancelled() {
                break;
            }
            let (files, dirs) = walk_local(local);
            for dir in dirs {
                if !files.iter().any(|file| file.starts_with(&dir))
                    && let Some(dest) = rebase_local(local, dest_root, &dir)
                {
                    empty_dirs.push(dest);
                }
            }
            for file in files {
                let Some(dest) = rebase_local(local, dest_root, &file) else {
                    continue;
                };
                let size = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
                let source = file.display().to_string();
                let spec = self.upload_spec(t.clone(), file, dest.clone(), false);
                self.send(spec, source, dest, size, &tx, progress);
            }
        }
        drop(tx);
        progress.update(|s| s.listing = false);
        let mut summary = track(rx, progress).await;
        summary.cancelled |= progress.is_cancelled();
        if !summary.cancelled {
            for dir in empty_dirs {
                let created = with_client!(pool, |c| deploy::ensure_remote_dir(c, &t, &dir));
                if let Err(error) = created {
                    summary.absorb(&dir, Err(error));
                }
            }
        }
        if move_items && summary.failed.is_empty() && !summary.cancelled {
            for (local, _) in copies {
                let removed = if local.is_dir() {
                    tokio::fs::remove_dir_all(local).await
                } else {
                    tokio::fs::remove_file(local).await
                };
                if let Err(error) = removed {
                    summary.absorb(&local.display().to_string(), Err(error.into()));
                }
            }
        }
        let verb = if move_items { "Moved" } else { "Uploaded" };
        self.log_summary(&summary, verb, &t.server.name);
        Ok(summary)
    }

    /// Pastes server files or folders into local folders: `copies` are
    /// `(remote source, local destination)` pairs. Folders are listed one at
    /// a time and each file starts downloading as soon as it's found. With
    /// `move_items`, the server's items are deleted afterwards, but only when
    /// every download succeeded.
    pub async fn remote_download_to(
        self: &Arc<Self>,
        server_id: &str,
        copies: &[(String, PathBuf)],
        move_items: bool,
        progress: &PasteProgress,
    ) -> Result<Summary> {
        let result = self
            .paste_download(server_id, copies, move_items, progress)
            .await;
        finish(progress, &result);
        result
    }

    async fn paste_download(
        self: &Arc<Self>,
        server_id: &str,
        copies: &[(String, PathBuf)],
        move_items: bool,
        progress: &PasteProgress,
    ) -> Result<Summary> {
        let t = Arc::new(self.target_by_id(server_id)?);
        let pool = self.manager.pool(&t.server);
        progress.update(|s| s.listing = true);
        let (tx, rx) = mpsc::unbounded();
        let walk = async {
            let tx = tx;
            let mut list_errors = Vec::new();
            for (src, dest_root) in copies {
                if progress.is_cancelled() {
                    break;
                }
                let Some(stat) = with_client!(pool, |c| c.stat(src))? else {
                    return Err(RemoteError::new(
                        ErrorCode::NotFound,
                        format!("{src} is no longer on {}.", t.server.name),
                    ));
                };
                if !stat.is_dir() {
                    let spec = self.download_spec(t.clone(), src.clone(), dest_root.clone());
                    let dest = dest_root.display().to_string();
                    self.send(spec, src.clone(), dest, stat.size, &tx, progress);
                    continue;
                }
                let mut folders = vec![(src.clone(), dest_root.clone())];
                while let Some((dir, local)) = folders.pop() {
                    if progress.is_cancelled() {
                        break;
                    }
                    self.mark_own_write(&local);
                    tokio::fs::create_dir_all(&local).await?;
                    let entries = match with_client!(pool, |c| c.list(&dir)) {
                        Ok(entries) => entries,
                        Err(error) => {
                            list_errors.push((dir, error));
                            continue;
                        }
                    };
                    for entry in entries {
                        let path = join_remote(&dir, &entry.name);
                        if t.mapper.is_remote_excluded(&path) {
                            continue;
                        }
                        let target = local.join(&entry.name);
                        if !entry.stat.is_dir() {
                            let dest = target.display().to_string();
                            let spec = self.download_spec(t.clone(), path.clone(), target);
                            self.send(spec, path, dest, entry.stat.size, &tx, progress);
                        } else if entry.stat.kind != EntryType::Symlink {
                            folders.push((path, target));
                        }
                    }
                }
            }
            progress.update(|s| s.listing = false);
            Ok::<_, RemoteError>(list_errors)
        };
        let (walked, mut summary) = futures::join!(walk, track(rx, progress));
        summary.cancelled |= progress.is_cancelled();
        for (dir, error) in walked? {
            progress.update(|s| {
                s.failed.push(PasteFailure {
                    source: dir.clone(),
                    destination: String::new(),
                    error: error.to_string(),
                })
            });
            summary.absorb(&dir, Err(error));
        }
        let _ = self.state.flush();
        if move_items && summary.failed.is_empty() && !summary.cancelled {
            let receivers = copies
                .iter()
                .map(|(src, _)| (src.clone(), self.queue_delete(&t, src.clone(), true)))
                .collect();
            let deleted = Self::collect(receivers).await;
            summary.failed.extend(deleted.failed);
        }
        let verb = if move_items { "Moved" } else { "Downloaded" };
        self.log_summary(&summary, verb, &t.server.name);
        Ok(summary)
    }

    /// Writes the result to the deployment log. The paste's progress card
    /// shows failures, so unlike other transfers there's no notification.
    fn log_summary(&self, summary: &Summary, verb: &str, server: &str) {
        for failure in &summary.failed {
            self.log_line(Level::Error, format!("{}: {}", failure.path, failure.error));
        }
        self.log_line(Level::Info, summary.describe(verb, server));
    }

    /// Queues one file of a paste and hands it to [`track`].
    fn send(
        self: &Arc<Self>,
        mut spec: crate::queue::TaskSpec,
        source: String,
        destination: String,
        size: u64,
        tx: &mpsc::UnboundedSender<Pending>,
        progress: &PasteProgress,
    ) {
        spec.pasted = true;
        let (id, rx) = self.queue.enqueue_tracked(spec);
        progress.update(|s| {
            s.files += 1;
            s.bytes += size;
            s.task_ids.push(id);
        });
        if progress.is_cancelled() {
            self.queue.cancel_task(id);
        }
        let result = async move { rx.await.unwrap_or_else(|_| Err(RemoteError::cancelled())) };
        tx.unbounded_send(Pending {
            source,
            destination,
            size,
            result: result.boxed(),
        })
        .ok();
    }
}

/// Waits for a paste's files as they are queued and finish, keeping
/// `progress` current.
async fn track(mut pending: mpsc::UnboundedReceiver<Pending>, progress: &PasteProgress) -> Summary {
    let mut summary = Summary::default();
    let mut running = FuturesUnordered::new();
    loop {
        futures::select! {
            item = pending.select_next_some() => {
                running.push(async move {
                    let result = item.result.await;
                    (item.source, item.destination, item.size, result)
                });
            }
            (source, destination, size, result) = running.select_next_some() => {
                progress.update(|s| match &result {
                    Ok(_) => {
                        s.done += 1;
                        s.done_bytes += size;
                    }
                    Err(error) if error.code == ErrorCode::Cancelled => s.cancelled = true,
                    Err(error) => s.failed.push(PasteFailure {
                        source: source.clone(),
                        destination,
                        error: error.to_string(),
                    }),
                });
                summary.absorb(&source, result);
            }
            complete => break,
        }
    }
    summary
}

fn finish(progress: &PasteProgress, result: &Result<Summary>) {
    let cancelled = progress.is_cancelled();
    progress.update(|s| {
        s.listing = false;
        s.finished = true;
        s.cancelled |= cancelled;
        if let Err(error) = result {
            s.error = Some(error.to_string());
        }
    });
}

/// Files and folders under `root` (`root` itself when it's a file), sorted.
/// Doesn't follow folder symlinks (loop risk).
fn walk_local(root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            stack.extend(
                std::fs::read_dir(&path)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|entry| entry.path()),
            );
            dirs.push(path);
        } else if path.is_file() {
            files.push(path);
        }
    }
    files.sort();
    dirs.sort();
    (files, dirs)
}

/// `path` (inside the local `from`) moved under the remote folder `to`.
fn rebase_local(from: &Path, to: &str, path: &Path) -> Option<String> {
    let rest = path.strip_prefix(from).ok()?;
    let rest = rest.to_string_lossy().replace('\\', "/");
    Some(if rest.is_empty() {
        to.to_string()
    } else {
        join_remote(to, &rest)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebases_local_paths_onto_the_server() {
        let from = Path::new("/home/me/site/assets");
        assert_eq!(
            rebase_local(from, "/var/www/assets copy", from).as_deref(),
            Some("/var/www/assets copy")
        );
        assert_eq!(
            rebase_local(from, "/var/www/assets", &from.join("css/app.css")).as_deref(),
            Some("/var/www/assets/css/app.css")
        );
        assert_eq!(
            rebase_local(from, "/var/www", Path::new("/elsewhere")),
            None
        );
    }

    #[test]
    fn walks_local_files_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("site");
        std::fs::create_dir_all(root.join("empty")).unwrap();
        std::fs::create_dir_all(root.join("css")).unwrap();
        std::fs::write(root.join("css/app.css"), "").unwrap();
        std::fs::write(root.join("index.html"), "").unwrap();
        let (files, dirs) = walk_local(&root);
        assert_eq!(
            files,
            vec![root.join("css/app.css"), root.join("index.html")]
        );
        assert_eq!(
            dirs,
            vec![root.clone(), root.join("css"), root.join("empty")]
        );
        let file = root.join("index.html");
        assert_eq!(walk_local(&file), (vec![file.clone()], Vec::new()));
    }
}
