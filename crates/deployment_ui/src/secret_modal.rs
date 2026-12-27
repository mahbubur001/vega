//! Asks for a server password or key passphrase, in a small movable window of
//! its own (see [`open_window`]).

use deployment::prompt::{SecretAnswer, SecretKind, SecretRequest};
use futures::channel::oneshot;
use gpui::{
    Bounds, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Pixels, TitlebarOptions,
    WindowBounds, WindowKind, WindowOptions,
};
use ui::{Callout, Checkbox, Severity, ToggleState, prelude::*};
use ui_input::InputField;

use crate::dialog;

pub(crate) struct SecretModal {
    request: SecretRequest,
    input: Entity<InputField>,
    save: bool,
    reply: Option<oneshot::Sender<Option<SecretAnswer>>>,
    focus_handle: FocusHandle,
}

/// Opens the question as a small window centred over `parent` (the window
/// that asked). It can be moved like any window; closing it answers "no".
pub(crate) fn open_window(
    request: SecretRequest,
    reply: oneshot::Sender<Option<SecretAnswer>>,
    parent: Bounds<Pixels>,
    cx: &mut App,
) {
    // Taller when it has to show why the last attempt failed.
    let height = if request.error.is_some() { 340. } else { 260. };
    let size = gpui::size(px(380.), px(height));
    let origin = parent.center() - gpui::point(size.width / 2., size.height / 2.);
    cx.open_window(
        WindowOptions {
            kind: WindowKind::Floating,
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin, size })),
            is_resizable: false,
            is_movable: true,
            is_minimizable: false,
            titlebar: Some(TitlebarOptions {
                title: Some("VEGA — Sign in".into()),
                appears_transparent: true,
                traffic_light_position: Some(gpui::point(px(12.), px(12.))),
            }),
            window_background: cx.theme().window_background_appearance(),
            ..Default::default()
        },
        |window, cx| {
            cx.new(|cx| {
                cx.subscribe_in(&cx.entity(), window, |_, _, _: &DismissEvent, window, _| {
                    window.remove_window();
                })
                .detach();
                SecretModal::new(request, reply, window, cx)
            })
        },
    )
    .detach_and_log_err(cx);
}

impl Drop for SecretModal {
    /// Closing the window without connecting answers "no secret".
    fn drop(&mut self) {
        if let Some(reply) = self.reply.take() {
            reply.send(None).ok();
        }
    }
}

impl SecretModal {
    pub fn new(
        request: SecretRequest,
        reply: oneshot::Sender<Option<SecretAnswer>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputField::new(window, cx, "").masked(true));
        input.read(cx).editor().focus_handle(cx).focus(window, cx);
        Self {
            request,
            input,
            // PhpStorm's "Save" starts unticked.
            save: false,
            reply: Some(reply),
            focus_handle: cx.focus_handle(),
        }
    }

    fn confirm(&mut self, _: &menu::Confirm, _: &mut Window, cx: &mut Context<Self>) {
        let value = self.input.read(cx).text(cx);
        if let Some(reply) = self.reply.take() {
            reply
                .send(Some(SecretAnswer {
                    value,
                    save: self.save,
                }))
                .ok();
        }
        cx.emit(DismissEvent);
    }

    fn cancel(&mut self, _: &menu::Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }
}

impl EventEmitter<DismissEvent> for SecretModal {}

impl Focusable for SecretModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SecretModal {
    /// PhpStorm's "Login to <server>": Host and Username (read-only), Password,
    /// "Save (?)", Cancel and OK.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui_font = theme_settings::setup_ui_font(window, cx);
        let focus = self.focus_handle.clone();
        let (user, host) = match self.request.target.split_once('@') {
            Some((user, host)) => (user.to_string(), host.to_string()),
            None => (String::new(), self.request.target.clone()),
        };
        let passphrase = matches!(self.request.kind, SecretKind::Passphrase);
        let title = if passphrase {
            "Enter Passphrase".to_string()
        } else {
            format!("Login to {}", self.request.server_name)
        };
        let colors = cx.theme().colors();
        let row = |label: &'static str, field: AnyElement| {
            h_flex()
                .gap_3()
                .child(div().w(rems(5.5)).flex_none().child(Label::new(label)))
                .child(div().flex_1().min_w_0().child(field))
        };
        let read_only = |text: String| {
            div()
                .px_2()
                .py_1()
                .rounded_sm()
                .border_1()
                .border_color(colors.border_variant)
                .child(Label::new(text).color(Color::Disabled).single_line())
                .into_any_element()
        };
        v_flex()
            .key_context("DeploymentSecretModal")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::cancel))
            .size_full()
            .px_4()
            .pb_3()
            .gap_2()
            .font(ui_font)
            .text_color(colors.text)
            .bg(colors.elevated_surface_background)
            // PhpStorm puts the title in the title bar, after the window buttons.
            .child(
                h_flex()
                    .h(px(28.))
                    .pl(px(64.))
                    .child(Label::new(title).weight(gpui::FontWeight::SEMIBOLD)),
            )
            .when_some(self.request.error.clone(), |column, error| {
                column.child(
                    Callout::new()
                        .severity(Severity::Error)
                        .icon(IconName::Warning)
                        .title("The server rejected the login")
                        .description(error),
                )
            })
            .map(|column| {
                if passphrase {
                    column.child(row("Key file:", read_only(self.request.target.clone())))
                } else {
                    column
                        .child(row("Host:", read_only(host)))
                        .child(row("Username:", read_only(user)))
                }
            })
            .child(row(
                if passphrase { "Passphrase:" } else { "Password:" },
                self.input.clone().into_any_element(),
            ))
            .child(
                h_flex()
                    .justify_end()
                    .gap_1()
                    .child(
                        Checkbox::new("save-secret", ToggleState::from(self.save))
                            .label("Save")
                            .on_click(cx.listener(|this, state: &ToggleState, _, cx| {
                                this.save = state.selected();
                                cx.notify();
                            })),
                    )
                    .child(
                        IconButton::new("save-secret-help", IconName::CircleHelp)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Error)
                            .tooltip(ui::Tooltip::text(
                                "Saved passwords go to the macOS keychain; otherwise VEGA forgets them when it quits.",
                            )),
                    ),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        dialog::cancel_button("cancel", &focus, cx)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                    )
                    .child(dialog::primary_button("connect", "OK", &focus, cx).on_click(
                        cx.listener(|this, _, window, cx| this.confirm(&menu::Confirm, window, cx)),
                    )),
            )
    }
}
