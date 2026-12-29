//! PhpStorm's "Open Project" question: Cancel, Attach, New Window, This Window
//! and "Don't ask again", which sets `default_open_behavior`.

use gpui::{App, DismissEvent, EventEmitter, FocusHandle, Focusable, Render, Window, prelude::*};
use settings::{DefaultOpenBehavior, update_settings_file};
use ui::{Checkbox, ToggleState, Tooltip, prelude::*};
use vega_dialog::dialog::{cancel_button, primary_button, secondary_button};
use workspace::vega_open_project::{
    OnOpenProjectChoice, OpenProjectChoice, OpenProjectPrompt, OpenProjectQuestion,
};
use workspace::{AppState, ModalView};

pub(crate) fn init(cx: &mut App) {
    cx.set_global(OpenProjectPrompt(|workspace, question, window, cx| {
        workspace.toggle_modal(window, cx, |_, cx| OpenProjectDialog::new(question, cx));
    }));
}

struct OpenProjectDialog {
    project: SharedString,
    can_attach: bool,
    dont_ask_again: bool,
    on_choice: Option<OnOpenProjectChoice>,
    focus_handle: FocusHandle,
}

/// What "Don't ask again" remembers. Attaching every project isn't a setting.
fn remembered(choice: OpenProjectChoice) -> Option<DefaultOpenBehavior> {
    match choice {
        OpenProjectChoice::Attach => None,
        OpenProjectChoice::NewWindow => Some(DefaultOpenBehavior::NewWindow),
        OpenProjectChoice::ThisWindow => Some(DefaultOpenBehavior::ExistingWindow),
    }
}

impl OpenProjectDialog {
    fn new(question: OpenProjectQuestion, cx: &mut Context<Self>) -> Self {
        Self {
            project: question.project,
            can_attach: question.can_attach,
            dont_ask_again: false,
            on_choice: Some(question.on_choice),
            focus_handle: cx.focus_handle(),
        }
    }

    fn choose(&mut self, choice: OpenProjectChoice, window: &mut Window, cx: &mut Context<Self>) {
        let Some(on_choice) = self.on_choice.take() else {
            return;
        };
        if self.dont_ask_again
            && let Some(behavior) = remembered(choice)
            && let Some(app_state) = AppState::try_global(cx)
        {
            update_settings_file(app_state.fs.clone(), cx, move |settings, _| {
                settings.workspace.default_open_behavior = Some(behavior);
            });
        }
        cx.emit(DismissEvent);
        window.defer(cx, move |window, cx| on_choice(choice, window, cx));
    }
}

impl Focusable for OpenProjectDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<DismissEvent> for OpenProjectDialog {}
impl ModalView for OpenProjectDialog {}

impl Render for OpenProjectDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = &self.focus_handle;
        let choose = |choice| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, window, cx| {
                this.choose(choice, window, cx)
            })
        };
        let explanation = if self.can_attach {
            "It can open in a new window, take the place of the project in this window, or be attached to it."
        } else {
            "It can open in a new window or take the place of the project in this window."
        };
        let attach = secondary_button("open-project-attach", "Attach", cx);
        let attach = if self.dont_ask_again {
            div()
                .id("open-project-attach-off")
                .opacity(0.5)
                .tooltip(Tooltip::text("VEGA can't attach every project by itself"))
                .child(attach)
                .into_any_element()
        } else {
            attach
                .on_click(choose(OpenProjectChoice::Attach))
                .into_any_element()
        };

        v_flex()
            .key_context("VegaOpenProject")
            .track_focus(focus)
            .w(rems(33.))
            .p_5()
            .gap_4()
            .elevation_3(cx)
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| {
                this.choose(OpenProjectChoice::ThisWindow, window, cx)
            }))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .child(
                h_flex()
                    .items_start()
                    .gap_4()
                    .child(
                        div()
                            .flex_none()
                            .size_7()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(cx.theme().status().info)
                            .child(
                                Label::new("?")
                                    .weight(gpui::FontWeight::BOLD)
                                    .color(Color::Custom(cx.theme().colors().editor_background)),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(Label::new("Open Project").weight(gpui::FontWeight::SEMIBOLD))
                            .child(Label::new(format!(
                                "How would you like to open “{}”?",
                                self.project
                            )))
                            .child(Label::new(explanation).color(Color::Muted))
                            .child(
                                div().pt_1().child(
                                    Checkbox::new(
                                        "open-project-dont-ask",
                                        ToggleState::from(self.dont_ask_again),
                                    )
                                    .label("Don't ask again")
                                    .on_click(cx.listener(
                                        |this, state: &ToggleState, _, cx| {
                                            this.dont_ask_again = state.selected();
                                            cx.notify();
                                        },
                                    )),
                                ),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        cancel_button("open-project-cancel", focus, cx)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                    )
                    .when(self.can_attach, |this| this.child(attach))
                    .child(
                        secondary_button("open-project-new-window", "New Window", cx)
                            .on_click(choose(OpenProjectChoice::NewWindow)),
                    )
                    .child(
                        primary_button("open-project-this-window", "This Window", focus, cx)
                            .on_click(choose(OpenProjectChoice::ThisWindow)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_windows_are_remembered() {
        assert_eq!(remembered(OpenProjectChoice::Attach), None);
        assert_eq!(
            remembered(OpenProjectChoice::NewWindow),
            Some(DefaultOpenBehavior::NewWindow)
        );
        assert_eq!(
            remembered(OpenProjectChoice::ThisWindow),
            Some(DefaultOpenBehavior::ExistingWindow)
        );
    }
}
