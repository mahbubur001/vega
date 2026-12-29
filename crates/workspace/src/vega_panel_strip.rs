//! VEGA: the icons of all panels in one strip along the window's right edge, as
//! in PhpStorm. The setting `status_bar.panel_strip` puts them back in the
//! status bar.

use gpui::{Anchor, AnyView, Div, Entity, FocusHandle, Global, Hsla, Role, Stateful, WeakEntity};
use settings::{Settings as _, SettingsContent, SettingsStore};
use ui::{ContextMenu, IconPosition, PopoverMenu, Tooltip, prelude::*, rems_from_px};

use crate::{
    HideStatusItem, StatusBarSettings, Workspace,
    dock::{Dock, PanelButtons},
};

// PhpStorm's sizes in its Compact Mode.
const STRIP_WIDTH: f32 = 36.;
const BUTTON_SIZE: f32 = 24.;
const ICON_SIZE: f32 = 16.;
const GAP: f32 = 8.;

/// Builds the screen of a window without a project, and says what to focus in
/// it. Set by `vega_project_popup`, which depends on this crate.
#[derive(Clone, Copy)]
pub struct WelcomeScreen(
    pub fn(WeakEntity<Workspace>, &mut Window, &mut App) -> (AnyView, FocusHandle),
);

impl Global for WelcomeScreen {}

/// The panels above the line in the strip, and those below it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Group {
    Main,
    Other,
}

impl Group {
    pub(crate) fn holds(self, panel: &str) -> bool {
        matches!(panel, "Project Panel" | "GitPanel") == (self == Group::Main)
    }
}

/// A button in the strip that isn't a panel's, such as Scratches. Its view
/// draws itself with [`strip_button_look`].
#[derive(Clone)]
pub struct StripButton {
    /// What `status_bar.hidden_panels` calls it.
    pub name: &'static str,
    pub label: &'static str,
    pub view: AnyView,
}

pub struct PanelStrip {
    extra: Vec<StripButton>,
    docks: [Entity<Dock>; 3],
    main: [Entity<PanelButtons>; 2],
    others: [Entity<PanelButtons>; 2],
    bottom: Entity<PanelButtons>,
    focus_handle: FocusHandle,
    visible: bool,
}

/// Whether the strip has the icons, not the status bar.
pub fn enabled(cx: &App) -> bool {
    StatusBarSettings::get_global(cx).panel_strip
}

pub(crate) fn gap() -> Rems {
    rems_from_px(GAP)
}

/// The panel's own `button` setting, if it has one.
fn button_setting<'a>(
    panel: &str,
    settings: &'a mut SettingsContent,
) -> Option<&'a mut Option<bool>> {
    Some(match panel {
        "Project Panel" => &mut settings.project_panel.get_or_insert_default().button,
        "GitPanel" => &mut settings.git_panel.get_or_insert_default().button,
        "Outline Panel" => &mut settings.outline_panel.get_or_insert_default().button,
        "TerminalPanel" => &mut settings.terminal.get_or_insert_default().button,
        "DebugPanel" => &mut settings.debugger.get_or_insert_default().button,
        "AgentPanel" => &mut settings.agent.get_or_insert_default().button,
        "CollabPanel" => &mut settings.collaboration_panel.get_or_insert_default().button,
        _ => return None,
    })
}

/// Hidden by `status_bar.hidden_panels`.
pub fn is_hidden(panel: &str, cx: &App) -> bool {
    StatusBarSettings::get_global(cx)
        .hidden_panels
        .iter()
        .any(|hidden| hidden == panel)
}

fn hidden_by_settings(panel: &str, cx: &App) -> bool {
    let mut settings = cx.global::<SettingsStore>().merged_settings().clone();
    is_hidden(panel, cx)
        || button_setting(panel, &mut settings).is_some_and(|button| *button == Some(false))
}

/// The change to the settings that shows or hides a panel's icon.
pub fn set_shown(panel: &'static str, shown: bool) -> HideStatusItem {
    HideStatusItem::new(move |settings| write_shown(panel, shown, settings))
}

fn write_shown(panel: &str, shown: bool, settings: &mut SettingsContent) {
    let has_own_setting = match button_setting(panel, settings) {
        Some(button) => {
            *button = Some(shown);
            true
        }
        None => false,
    };
    let hidden = &mut settings.status_bar.get_or_insert_default().hidden_panels;
    if let Some(hidden) = hidden {
        hidden.retain(|name| name != panel);
    }
    if !shown && !has_own_setting {
        hidden.get_or_insert_default().push(panel.to_string());
    }
}

/// Whether the window shows the welcome screen: no project and nothing open.
pub(crate) fn on_welcome_screen(workspace: &Workspace, cx: &App) -> bool {
    cx.has_global::<WelcomeScreen>()
        && workspace
            .project()
            .read(cx)
            .visible_worktrees(cx)
            .next()
            .is_none()
        && workspace.items(cx).next().is_none()
}

impl PanelStrip {
    pub(crate) fn new(
        left: &Entity<Dock>,
        right: &Entity<Dock>,
        bottom: &Entity<Dock>,
        cx: &mut Context<Self>,
    ) -> Self {
        for dock in [left, right, bottom] {
            cx.observe(dock, |_, _, cx| cx.notify()).detach();
        }
        cx.observe_global::<SettingsStore>(|_, cx| cx.notify())
            .detach();
        let mut buttons = |dock: &Entity<Dock>, group| {
            let dock = dock.clone();
            cx.new(|cx| PanelButtons::new(dock, cx).in_strip(group))
        };
        Self {
            extra: Vec::new(),
            docks: [right.clone(), left.clone(), bottom.clone()],
            main: [right, left].map(|dock| buttons(dock, Some(Group::Main))),
            others: [right, left].map(|dock| buttons(dock, Some(Group::Other))),
            bottom: buttons(bottom, None),
            focus_handle: cx.focus_handle(),
            visible: false,
        }
    }

    pub(crate) fn add_button(&mut self, button: StripButton, cx: &mut Context<Self>) {
        self.extra.push(button);
        cx.notify();
    }

    /// "…": shows and hides the icons of the panels.
    fn more_button(&self) -> impl IntoElement + use<> {
        let docks = self.docks.clone();
        let extra = self.extra.clone();
        PopoverMenu::new("panel-strip-more")
            .menu(move |window, cx| {
                let docks = docks.clone();
                let extra = extra.clone();
                Some(ContextMenu::build(
                    window,
                    cx,
                    move |mut menu, window, cx| {
                        for dock in &docks {
                            for panel in dock.read(cx).panels() {
                                let name = panel.persistent_name();
                                let hidden = hidden_by_settings(name, cx);
                                // Without an icon for another reason, such as
                                // Remote Host without a server.
                                if !hidden && panel.icon(window, cx).is_none() {
                                    continue;
                                }
                                let Some(label) = panel.icon_tooltip(window, cx) else {
                                    continue;
                                };
                                menu = menu.toggleable_entry(
                                    label,
                                    !hidden,
                                    IconPosition::Start,
                                    None,
                                    move |_, cx| set_shown(name, hidden).apply(cx),
                                );
                            }
                        }
                        for StripButton { name, label, .. } in extra {
                            let hidden = is_hidden(name, cx);
                            menu = menu.toggleable_entry(
                                label,
                                !hidden,
                                IconPosition::Start,
                                None,
                                move |_, cx| set_shown(name, hidden).apply(cx),
                            );
                        }
                        menu
                    },
                ))
            })
            .trigger_with_tooltip(
                IconButton::new("panel-strip-more", IconName::Ellipsis)
                    .width(rems_from_px(BUTTON_SIZE))
                    .icon_size(IconSize::Custom(rems_from_px(ICON_SIZE)))
                    .icon_color(Color::Muted)
                    .tab_index(0isize)
                    .aria_label("More Panels"),
                Tooltip::text("More Panels"),
            )
            .anchor(Anchor::TopRight)
            .attach(Anchor::TopLeft)
            .offset(gpui::point(px(-10.), px(0.)))
    }

    /// The strip's focus handle, while the strip has something to focus.
    pub(crate) fn focus_part(&self) -> Option<FocusHandle> {
        self.visible.then(|| self.focus_handle.clone())
    }

    fn move_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let previous = window.focused(cx);
        if forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        let inside = window
            .focused(cx)
            .is_some_and(|handle| self.focus_handle.contains(&handle, window));
        if !inside && let Some(previous) = previous {
            window.focus(&previous, cx);
        }
        cx.notify();
    }
}

impl Render for PanelStrip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_buttons = |buttons: &Entity<PanelButtons>| buttons.read(cx).has_buttons(window, cx);
        let main = self.main.iter().any(has_buttons);
        let others = self.others.iter().any(has_buttons);
        let bottom = has_buttons(&self.bottom);
        let extra: Vec<_> = self
            .extra
            .iter()
            .filter(|button| !is_hidden(button.name, cx))
            .map(|button| button.view.clone())
            .collect();
        // The welcome screen has the window for itself.
        let on_welcome = self.docks[0]
            .read(cx)
            .workspace()
            .upgrade()
            .is_some_and(|workspace| on_welcome_screen(workspace.read(cx), cx));
        self.visible =
            enabled(cx) && (main || others || bottom || !extra.is_empty()) && !on_welcome;
        if !self.visible {
            return gpui::Empty.into_any_element();
        }
        // An empty part would still take a gap.
        let shown = |parts: &[Entity<PanelButtons>; 2]| {
            parts
                .iter()
                .filter(|buttons| has_buttons(buttons))
                .cloned()
                .collect::<Vec<_>>()
        };
        let main_parts = shown(&self.main);
        let other_parts = shown(&self.others);

        let colors = cx.theme().colors();
        v_flex()
            .id("panel-strip")
            .debug_selector(|| "panel-strip".into())
            .track_focus(&self.focus_handle)
            .role(Role::Toolbar)
            .aria_label("Panels")
            .tab_group()
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "down" => this.move_focus(true, window, cx),
                    "up" => this.move_focus(false, window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .flex_none()
            .w(rems_from_px(STRIP_WIDTH))
            .h_full()
            .overflow_y_scroll()
            .items_center()
            .gap(gap())
            .py(rems_from_px(7_f32))
            .border_1()
            .border_r_0()
            .border_color(colors.border)
            .bg(colors.panel_background)
            .children(main_parts)
            .when(main, |this| {
                this.child(div().flex_none().w_5().h_px().bg(colors.border))
            })
            .children(other_parts)
            .children(extra)
            .child(self.more_button())
            .child(div().flex_1())
            .when(bottom, |this| this.child(self.bottom.clone()))
            .into_any_element()
    }
}

/// Puts the strip to the right of the area with the docks and the editor.
pub(crate) fn beside(workspace: Stateful<Div>, strip: &Entity<PanelStrip>) -> Div {
    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(workspace.min_w_0())
        .child(strip.clone())
}

/// The panel's color, from the theme.
fn icon_color(panel: &str, cx: &App) -> Hsla {
    let colors = cx.theme().colors();
    let [red, green, yellow, blue, magenta, cyan] = if cx.theme().appearance().is_light() {
        [
            colors.terminal_ansi_red,
            colors.terminal_ansi_green,
            colors.terminal_ansi_yellow,
            colors.terminal_ansi_blue,
            colors.terminal_ansi_magenta,
            colors.terminal_ansi_cyan,
        ]
    } else {
        [
            colors.terminal_ansi_bright_red,
            colors.terminal_ansi_bright_green,
            colors.terminal_ansi_bright_yellow,
            colors.terminal_ansi_bright_blue,
            colors.terminal_ansi_bright_magenta,
            colors.terminal_ansi_bright_cyan,
        ]
    };
    match panel {
        "Project Panel" | "CollabPanel" => cyan,
        "GitPanel" | "TodoPanel" => red.blend(yellow.opacity(0.5)),
        "RemoteHostPanel" | "Scratches" => yellow,
        "AgentPanel" => magenta,
        "Outline Panel" | "FileTransfersPanel" => green,
        "DebugPanel" => red,
        "GitLogPanel" => blue,
        _ => colors.text,
    }
}

/// Smaller than the strip, with a soft square behind the icon of an open panel.
pub fn button_look(
    panel: &'static str,
    button: IconButton,
    is_open: bool,
    cx: &App,
) -> gpui::AnyElement {
    let colors = cx.theme().colors();
    let color = Color::Custom(icon_color(panel, cx));
    div()
        .id(panel)
        .size(rems_from_px(BUTTON_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .hover(|this| this.bg(colors.element_hover))
        .when(is_open, |this| this.bg(colors.element_selected))
        .child(
            button
                .style(ButtonStyle::Transparent)
                .width(rems_from_px(BUTTON_SIZE))
                .icon_size(IconSize::Custom(rems_from_px(ICON_SIZE)))
                .icon_color(color)
                .selected_icon_color(color),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panels_are_hidden_and_shown_again() {
        let mut settings = SettingsContent::default();
        write_shown("TodoPanel", false, &mut settings);
        write_shown("TodoPanel", false, &mut settings);
        write_shown("GitPanel", false, &mut settings);
        let hidden = |settings: &SettingsContent| {
            settings
                .status_bar
                .as_ref()
                .and_then(|status_bar| status_bar.hidden_panels.clone())
                .unwrap_or_default()
        };
        assert_eq!(hidden(&settings), ["TodoPanel"]);
        assert_eq!(
            button_setting("GitPanel", &mut settings).copied().flatten(),
            Some(false)
        );

        write_shown("TodoPanel", true, &mut settings);
        write_shown("GitPanel", true, &mut settings);
        assert!(hidden(&settings).is_empty());
        assert_eq!(
            button_setting("GitPanel", &mut settings).copied().flatten(),
            Some(true)
        );
    }

    #[test]
    fn every_panel_is_in_one_group() {
        for panel in ["Project Panel", "GitPanel", "RemoteHostPanel", "TodoPanel"] {
            assert_ne!(Group::Main.holds(panel), Group::Other.holds(panel));
        }
        assert!(Group::Main.holds("GitPanel"));
    }
}
