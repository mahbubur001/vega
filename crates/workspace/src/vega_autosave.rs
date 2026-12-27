//! VEGA: remembers which files were just saved by autosave, so listeners of a
//! buffer's `Saved` event (deployment's "upload on explicit save") can tell an
//! autosave from ⌘S. The buffer event itself doesn't say.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use collections::HashMap;
use gpui::{App, Global};

/// An autosave whose `Saved` event hasn't been seen within this time is forgotten.
const EXPIRES_AFTER: Duration = Duration::from_secs(10);

#[derive(Default)]
struct AutosavedPaths(HashMap<PathBuf, Instant>);

impl Global for AutosavedPaths {}

/// Records that `path` is about to be saved by autosave.
pub(crate) fn mark(path: PathBuf, cx: &mut App) {
    let paths = &mut cx.default_global::<AutosavedPaths>().0;
    paths.retain(|_, at| at.elapsed() < EXPIRES_AFTER);
    paths.insert(path, Instant::now());
}

/// Whether the save of `path` that just finished came from autosave. Each mark
/// answers once.
pub fn take(path: &Path, cx: &mut App) -> bool {
    if !cx.has_global::<AutosavedPaths>() {
        return false;
    }
    cx.global_mut::<AutosavedPaths>()
        .0
        .remove(path)
        .is_some_and(|at| at.elapsed() < EXPIRES_AFTER)
}
