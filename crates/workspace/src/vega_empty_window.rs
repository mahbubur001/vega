//! VEGA: a window without a project opens with the project panel closed, even
//! when it was open in the last such window. There is no project to show.

use gpui::App;

use crate::Workspace;
use crate::persistence::model::DockStructure;

/// `ProjectPanel::persistent_name()`; that crate depends on this one.
const PROJECT_PANEL: &str = "Project Panel";

impl Workspace {
    /// The saved panel layout to restore in this window.
    pub(crate) fn vega_docks_to_restore(
        &self,
        mut docks: DockStructure,
        cx: &App,
    ) -> DockStructure {
        let has_project = self
            .project()
            .read(cx)
            .visible_worktrees(cx)
            .next()
            .is_some();
        if !has_project {
            for dock in [&mut docks.left, &mut docks.right, &mut docks.bottom] {
                if dock.active_panel.as_deref() == Some(PROJECT_PANEL) {
                    dock.visible = false;
                    dock.zoom = false;
                }
            }
        }
        docks
    }
}
