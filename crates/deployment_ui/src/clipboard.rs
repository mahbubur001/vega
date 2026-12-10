//! Cut, Copy and Paste between Remote Host and the project panel.
//!
//! Remote Host's Cut and Copy put the server paths on the system clipboard
//! (as text, so they can be pasted anywhere as paths) with a marker in the
//! clipboard metadata, and keep the items in a global. The items are pasteable
//! while the system clipboard still holds that marker, so a later copy
//! anywhere replaces them, as in Finder. The project panel's Paste downloads
//! them into a local folder; Remote Host's Paste uploads what the project
//! panel (or Finder) copied.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use collections::HashSet;
use deployment::engine::Engine;
use deployment::mapper::remote_name;
use deployment::{ErrorCode, RemoteError};
use gpui::{App, ClipboardEntry, ClipboardItem, Global, Window};
use gpui_tokio::Tokio;
use project_panel::{ForeignPaste, ProjectPanel};
use workspace::Toast;
use workspace::notifications::NotificationId;
use workspace::{MultiWorkspace, Workspace};

/// Server items marked by Remote Host's Cut or Copy.
#[derive(Clone)]
pub(crate) struct RemoteClipboard {
    pub engine: Arc<Engine>,
    pub server_id: String,
    pub paths: Vec<String>,
    pub cut: bool,
    token: String,
}

#[derive(Default)]
struct GlobalRemoteClipboard(Option<RemoteClipboard>);

impl Global for GlobalRemoteClipboard {}

const MARKER_PREFIX: &str = "vega-remote-host:";

/// Puts server items on the clipboard.
pub(crate) fn write_remote(
    engine: Arc<Engine>,
    server_id: String,
    paths: Vec<String>,
    cut: bool,
    cx: &mut App,
) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let token = format!(
        "{MARKER_PREFIX}{}:{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    cx.write_to_clipboard(ClipboardItem::new_string_with_metadata(
        paths.join("\n"),
        token.clone(),
    ));
    cx.set_global(GlobalRemoteClipboard(Some(RemoteClipboard {
        engine,
        server_id,
        paths,
        cut,
        token,
    })));
}

/// The server items on the clipboard, unless something else was copied since.
pub(crate) fn read_remote(cx: &App) -> Option<RemoteClipboard> {
    let clipboard = cx.try_global::<GlobalRemoteClipboard>()?.0.clone()?;
    let item = cx.read_from_clipboard()?;
    (item.metadata() == Some(&clipboard.token)).then_some(clipboard)
}

/// The items marked by the last Cut or Copy, without checking that the
/// clipboard still holds them (for dimming cut rows).
pub(crate) fn last_remote(cx: &App) -> Option<&RemoteClipboard> {
    cx.try_global::<GlobalRemoteClipboard>()?.0.as_ref()
}

/// Cut items were pasted (moved): they can't be pasted again.
pub(crate) fn clear_remote(cx: &mut App) {
    cx.set_global(GlobalRemoteClipboard(None));
}

/// Local files on the clipboard: the project panel's Cut or Copy (with
/// whether it was a cut, and the panel to tell once it's pasted), or files
/// copied in Finder.
pub(crate) fn read_local(
    workspace: &gpui::Entity<Workspace>,
    cx: &App,
) -> Option<(Vec<PathBuf>, bool, Option<gpui::Entity<ProjectPanel>>)> {
    if let Some(panel) = workspace.read(cx).panel::<ProjectPanel>(cx)
        && let Some((paths, cut)) = panel.read(cx).vega_clipboard(cx)
    {
        return Some((paths, cut, Some(panel)));
    }
    let item = cx.read_from_clipboard()?;
    item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::ExternalPaths(paths) if !paths.paths().is_empty() => {
            Some((paths.paths().to_vec(), false, None))
        }
        _ => None,
    })
}

/// Lets the project panel paste Remote Host's items into local folders.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(GlobalRemoteClipboard::default());
    project_panel::set_foreign_paste(
        ForeignPaste {
            can_paste: Rc::new(|cx| read_remote(cx).is_some()),
            paste: Rc::new(paste_into_local),
        },
        cx,
    );
}

struct PasteErrorToast;

/// Downloads (for a cut: moves) the server items on the clipboard into the
/// local folder `dir`.
fn paste_into_local(dir: PathBuf, window: &mut Window, cx: &mut App) {
    let Some(clipboard) = read_remote(cx) else {
        return;
    };
    if clipboard.cut {
        clear_remote(cx);
    }
    let workspace = window
        .root::<MultiWorkspace>()
        .flatten()
        .map(|multi_workspace| multi_workspace.read(cx).workspace().clone());
    let download = Tokio::spawn(cx, async move {
        let existing: Vec<String> = std::fs::read_dir(&dir)?
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        let names: Vec<String> = clipboard
            .paths
            .iter()
            .map(|path| remote_name(path).to_string())
            .collect();
        let names = paste_names(&names, &existing, clipboard.cut)
            .map_err(|message| RemoteError::new(ErrorCode::Exists, message))?;
        let copies: Vec<(String, PathBuf)> = clipboard
            .paths
            .iter()
            .cloned()
            .zip(names.iter().map(|name| dir.join(name)))
            .collect();
        clipboard
            .engine
            .remote_download_to(&clipboard.server_id, &copies, clipboard.cut)
            .await
    });
    cx.spawn(async move |cx| {
        // Failed transfers are reported by the engine; this shows the rest.
        let message = match download.await {
            Ok(Err(error)) if error.code == ErrorCode::Cancelled => return,
            Ok(Ok(_)) => return,
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        };
        log::error!("pasting from the server failed: {message}");
        if let Some(workspace) = workspace {
            workspace.update(cx, |workspace, cx| {
                workspace.show_toast(
                    Toast::new(
                        NotificationId::unique::<PasteErrorToast>(),
                        format!("Paste failed: {message}"),
                    ),
                    cx,
                );
            });
        }
    })
    .detach();
}

/// The names pasted items get in a folder holding `existing`: copies get a
/// free name ("name copy.ext"); moved items keep theirs, and a taken name
/// fails the paste (nothing is overwritten).
pub(crate) fn paste_names(
    names: &[String],
    existing: &[String],
    cut: bool,
) -> Result<Vec<String>, String> {
    let mut taken: HashSet<String> = existing.iter().cloned().collect();
    names
        .iter()
        .map(|name| {
            if cut {
                if taken.insert(name.clone()) {
                    Ok(name.clone())
                } else {
                    Err(format!("{name} already exists there."))
                }
            } else {
                let free = crate::remote_host_panel::copy_name(name, &taken);
                taken.insert(free.clone());
                Ok(free)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn copies_get_free_names() {
        assert_eq!(
            paste_names(
                &strings(&["index.html", "assets", "new.txt"]),
                &strings(&["index.html", "index copy.html", "assets"]),
                false
            ),
            Ok(strings(&["index copy 2.html", "assets copy", "new.txt"]))
        );
    }

    #[test]
    fn moves_keep_names_and_never_overwrite() {
        assert_eq!(
            paste_names(&strings(&["a.txt"]), &strings(&["b.txt"]), true),
            Ok(strings(&["a.txt"]))
        );
        assert!(paste_names(&strings(&["a.txt"]), &strings(&["a.txt"]), true).is_err());
    }
}
