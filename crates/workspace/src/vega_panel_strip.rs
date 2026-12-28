//! VEGA: the icons of all panels in one strip along the window's right edge, as
//! in PhpStorm. The setting `status_bar.panel_strip` puts them back in the
//! status bar.

use gpui::{Div, Entity, FocusHandle, Role, Stateful};
use settings::{Settings as _, SettingsStore};
use ui::{prelude::*, rems_from_px};

use crate::{
    StatusBarSettings,
    dock::{Dock, PanelButtons},
};

const STRIP_WIDTH: f32 = 40.;
const ICON_SIZE: f32 = 19.;

pub struct PanelStrip {
    left: Entity<PanelButtons>,
    right: Entity<PanelButtons>,
    bottom: Entity<PanelButtons>,
    focus_handle: FocusHandle,
    visible: bool,
}

pub(crate) fn enabled(cx: &App) -> bool {
    StatusBarSettings::get_global(cx).panel_strip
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
        let mut buttons = |dock: &Entity<Dock>| {
            let dock = dock.clone();
            cx.new(|cx| PanelButtons::new(dock, cx).in_strip())
        };
        Self {
            left: buttons(left),
            right: buttons(right),
            bottom: buttons(bottom),
            focus_handle: cx.focus_handle(),
            visible: false,
        }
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
        let [left, right, bottom] = [&self.left, &self.right, &self.bottom]
            .map(|buttons| buttons.read(cx).has_buttons(window, cx));
        self.visible = enabled(cx) && (left || right || bottom);
        if !self.visible {
            return gpui::Empty.into_any_element();
        }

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
            .gap_1()
            .py_1p5()
            .border_1()
            .border_r_0()
            .border_color(colors.border)
            .bg(colors.panel_background)
            .when(right, |this| this.child(self.right.clone()))
            .when(right && left, |this| {
                this.child(div().flex_none().w_5().h_px().bg(colors.border))
            })
            .when(left, |this| this.child(self.left.clone()))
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

/// Larger than in the status bar, and filled while the panel is open.
pub(crate) fn button_look(button: IconButton, is_open: bool, cx: &App) -> gpui::AnyElement {
    let colors = cx.theme().colors();
    div()
        .rounded_md()
        .when(is_open, |this| this.bg(colors.text_accent))
        .child(
            button
                .size(ButtonSize::Large)
                .width(ButtonSize::Large.rems())
                .icon_size(IconSize::Custom(rems_from_px(ICON_SIZE)))
                .icon_color(Color::Muted)
                .when(is_open, |button| {
                    button
                        .style(ButtonStyle::Transparent)
                        .selected_icon_color(Color::Custom(colors.editor_background))
                }),
        )
        .into_any_element()
}
