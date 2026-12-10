//! VEGA: PhpStorm-style menus. Icons for menus built by upstream code, picked
//! by each entry's action so those menus get icons without editing every
//! entry; and one icon column, so labels line up whether or not an entry has
//! an icon.

use gpui::Action;

use super::{ContextMenu, ContextMenuItem};
use crate::{Color, IconName, IconPosition};

impl ContextMenu {
    /// Gives each entry without an icon the icon (and color) `icon_for` picks
    /// for its action. Entries that already have an icon keep it.
    pub fn with_action_icons(
        mut self,
        icon_for: impl Fn(&dyn Action) -> Option<(IconName, Color)>,
    ) -> Self {
        for item in &mut self.items {
            if let ContextMenuItem::Entry(entry) = item
                && entry.icon.is_none()
                && let Some(action) = &entry.action
                && let Some((icon, color)) = icon_for(action.as_ref())
            {
                entry.icon = Some(icon);
                entry.icon_color = Some(color);
                // Before the label, PhpStorm-style (`action` entries default to after it).
                entry.icon_position = IconPosition::Start;
            }
        }
        self
    }

    /// Whether any entry or submenu shows an icon before its label: then
    /// entries without one leave the icon's space empty.
    pub(super) fn vega_icon_column(&self) -> bool {
        self.items.iter().any(|item| match item {
            ContextMenuItem::Entry(entry) => {
                entry.toggle.is_none()
                    && entry.icon_position == IconPosition::Start
                    && (entry.icon.is_some()
                        || entry.custom_icon_path.is_some()
                        || entry.custom_icon_svg.is_some())
            }
            ContextMenuItem::Submenu(submenu) => submenu.icon.is_some(),
            _ => false,
        })
    }
}
