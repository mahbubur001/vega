//! What VEGA suggests itself while you type, next to the language servers:
//! PHP keywords and functions, and Live Templates.

mod php;
mod provider;
mod store;
pub mod templates;
#[cfg(test)]
mod tests;
mod window;

use editor::Editor;
use gpui::{App, actions};
use workspace::Workspace;

actions!(
    live_templates,
    [
        /// Opens the Live Templates: abbreviations that become code.
        OpenLiveTemplates,
    ]
);

/// After everything else that sets a completion provider for all editors:
/// this one goes around it.
pub fn init(cx: &mut App) {
    // Reads the file, so that they are there for the first letter.
    templates::TemplateStore::global(cx);
    cx.observe_new(|workspace: &mut Workspace, _, _| {
        workspace.register_action(|_, _: &OpenLiveTemplates, _, cx| window::open(cx));
    })
    .detach();
    cx.observe_new(|editor: &mut Editor, window, cx| {
        if window.is_some() && editor.mode().is_full() {
            provider::install(editor);
            provider::prepare(editor, cx);
        }
    })
    .detach();
}
