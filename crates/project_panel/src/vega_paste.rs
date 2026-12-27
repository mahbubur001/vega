//! VEGA: pasting between the project panel and add-ons (Remote Host).
//!
//! An add-on that puts its own items on the clipboard registers a
//! [`ForeignPaste`]; when the clipboard holds its items, the panel's Paste hands
//! the target folder to it instead of pasting project entries. The other way,
//! add-ons read what the panel's Cut or Copy holds with
//! [`ProjectPanel::vega_clipboard`]. Kept in its own file so the upstream panel
//! changes stay a few lines.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{AnyElement, App, Context, Global, Window};
use project::ProjectEntryId;

use crate::{ClipboardEntry, ProjectPanel};

/// Pastes an add-on's clipboard items into a local folder.
#[derive(Clone)]
pub struct ForeignPaste {
    /// Whether the clipboard holds the add-on's items.
    pub can_paste: Rc<dyn Fn(&App) -> bool>,
    /// Pastes them into the given folder.
    pub paste: Rc<dyn Fn(PathBuf, &mut Window, &mut App)>,
}

impl Global for ForeignPaste {}

pub fn set_foreign_paste(paste: ForeignPaste, cx: &mut App) {
    cx.set_global(paste);
}

/// An add-on's status at the end of an entry's row (e.g. a paste copying
/// into that folder), by the entry's absolute path.
#[derive(Clone)]
pub struct ForeignRowStatus {
    pub status: Rc<dyn Fn(&Path, &App) -> Option<AnyElement>>,
}

impl Global for ForeignRowStatus {}

pub fn set_foreign_row_status(status: ForeignRowStatus, cx: &mut App) {
    cx.set_global(status);
}

impl ProjectPanel {
    /// Absolute paths of the entries the panel's Cut or Copy holds, and
    /// whether they were cut, when the system clipboard still holds them (no
    /// later copy replaced them).
    pub fn vega_clipboard(&self, cx: &App) -> Option<(Vec<PathBuf>, bool)> {
        let clipboard = self.clipboard.as_ref()?;
        let project = self.project.read(cx);
        let paths: Vec<PathBuf> = clipboard
            .items()
            .iter()
            .filter_map(|entry| {
                let worktree = project.worktree_for_id(entry.worktree_id, cx)?;
                let worktree = worktree.read(cx);
                let path = worktree.entry_for_id(entry.entry_id)?.path.clone();
                Some(worktree.abs_path().join(path.as_std_path()))
            })
            .collect();
        let text = cx.read_from_clipboard()?.text()?;
        let joined = paths
            .iter()
            .map(|path| path.to_string_lossy())
            .collect::<Vec<_>>()
            .join("\n");
        (!paths.is_empty() && text == joined).then(|| (paths, clipboard.is_cut()))
    }

    /// Absolute paths of the selected entries (every marked entry when several
    /// are), leaving out entries inside a selected folder. Deployment acts on these.
    pub fn vega_selected_paths(&self, cx: &App) -> Vec<PathBuf> {
        let entries = self.disjoint_entries(self.effective_entries(), cx);
        let project = self.project.read(cx);
        entries
            .into_iter()
            .filter_map(|entry| {
                let worktree = project.worktree_for_id(entry.worktree_id, cx)?;
                let worktree = worktree.read(cx);
                let path = worktree.entry_for_id(entry.entry_id)?.path.clone();
                Some(worktree.abs_path().join(path.as_std_path()))
            })
            .collect()
    }

    /// After cut entries were pasted elsewhere, a later paste copies them (as
    /// the panel's own paste does).
    pub fn vega_cut_pasted(&mut self, cx: &mut Context<Self>) {
        self.clipboard = self.clipboard.take().map(ClipboardEntry::into_copy_entry);
        cx.notify();
    }

    pub(crate) fn vega_can_paste(&self, cx: &App) -> bool {
        cx.try_global::<ForeignPaste>()
            .is_some_and(|foreign| (foreign.can_paste)(cx))
    }

    /// Pastes an add-on's items into the selected folder (or the selected
    /// file's folder). Returns false when the clipboard doesn't hold any.
    pub(crate) fn vega_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(foreign) = cx.try_global::<ForeignPaste>().cloned() else {
            return false;
        };
        if !(foreign.can_paste)(cx) {
            return false;
        }
        if let Some(dir) = self.vega_paste_dir(cx) {
            (foreign.paste)(dir, window, cx);
        }
        true
    }

    pub(crate) fn vega_row_status(&self, entry_id: ProjectEntryId, cx: &App) -> Option<AnyElement> {
        let status = cx.try_global::<ForeignRowStatus>()?;
        let project = self.project.read(cx);
        let worktree = project.worktree_for_entry(entry_id, cx)?;
        let worktree = worktree.read(cx);
        let entry = worktree.entry_for_id(entry_id)?;
        (status.status)(&worktree.abs_path().join(entry.path.as_std_path()), cx)
    }

    fn vega_paste_dir(&self, cx: &App) -> Option<PathBuf> {
        let entry_id = self
            .selection
            .map(|selection| selection.entry_id)
            .or(self.state.last_worktree_root_id)?;
        let project = self.project.read(cx);
        let worktree = project.worktree_for_entry(entry_id, cx)?;
        let worktree = worktree.read(cx);
        let entry = worktree.entry_for_id(entry_id)?;
        let path = worktree.abs_path().join(entry.path.as_std_path());
        if entry.is_dir() {
            Some(path)
        } else {
            path.parent().map(|parent| parent.to_path_buf())
        }
    }
}
