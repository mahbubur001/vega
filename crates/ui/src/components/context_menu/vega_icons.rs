//! VEGA: icons for menus built by upstream code, picked by each entry's
//! action, so those menus get icons without editing every entry.

use gpui::Action;

use super::{ContextMenu, ContextMenuItem};
use crate::IconName;

impl ContextMenu {
    /// Gives each entry without an icon the one `icon_for` picks for its
    /// action. Entries that already have an icon keep it.
    pub fn with_action_icons(mut self, icon_for: impl Fn(&dyn Action) -> Option<IconName>) -> Self {
        for item in &mut self.items {
            if let ContextMenuItem::Entry(entry) = item
                && entry.icon.is_none()
                && let Some(action) = &entry.action
            {
                entry.icon = icon_for(action.as_ref());
            }
        }
        self
    }
}
