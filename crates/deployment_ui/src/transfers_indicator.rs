//! The deployment status bar item: running transfers (click to cancel), or
//! when idle the default server and whether automatic upload is on (click to
//! pick another default server).

use deployment::config::AutoUpload;
use gpui::{Entity, Subscription, WeakEntity};
use ui::{
    ButtonLike, CommonAnimationExt as _, ContextMenu, ContextMenuEntry, PopoverMenu, ProgressBar,
    Tooltip, prelude::*,
};
use workspace::{HideStatusItem, ItemHandle, StatusItemView, Workspace};
use zed_actions::deployment::{CancelTransfers, ToggleFileTransfers};

use crate::paste_progress::{self, PasteJobs};
use crate::server_picker;
use crate::servers_modal::server_type_icon;
use crate::store::DeploymentStore;

pub struct TransfersIndicator {
    store: Entity<DeploymentStore>,
    _subscriptions: [Subscription; 2],
}

impl TransfersIndicator {
    pub fn new(
        store: Entity<DeploymentStore>,
        _workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(&store, |_, _, cx| cx.notify());
        let pastes = cx.observe(&PasteJobs::entity(cx), |_, _, cx| cx.notify());
        Self {
            store,
            _subscriptions: [subscription, pastes],
        }
    }

    /// PhpStorm's "Default Deployment Server" popup: the servers mapped in this
    /// project and "<no default server>", just above the status bar; the
    /// current one is dimmed.
    fn default_server_menu(
        store: Entity<DeploymentStore>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<ContextMenu>> {
        let engine = store.read(cx).engines().into_iter().next()?;
        let entries = server_picker::default_server_entries(&engine);
        let current = engine.default_server().map(|server| server.server.id);
        Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
            for entry in entries {
                let is_none = entry.id == server_picker::NO_DEFAULT_SERVER;
                let is_current = if is_none {
                    current.is_none()
                } else {
                    current.as_deref() == Some(entry.id.as_str())
                };
                let (engine, store) = (engine.clone(), store.clone());
                let mut item = ContextMenuEntry::new(entry.name.clone())
                    .disabled(is_current)
                    .handler(move |_, cx| {
                        let server_id = (!is_none).then(|| entry.id.clone());
                        if engine
                            .config_mut()
                            .set_default_server(server_id.as_deref())
                            .is_ok()
                        {
                            engine.reload_config();
                            store.update(cx, |_, cx| cx.notify());
                        }
                    });
                if !is_none {
                    let (icon, color) = server_type_icon(entry.kind);
                    item = item
                        .icon(icon)
                        .icon_color(color)
                        .icon_position(IconPosition::Start);
                }
                menu = menu.item(item);
            }
            menu
        }))
    }

    /// The idle status bar item: `trigger` opens the default-server popup above it.
    fn default_server_popover(&self, trigger: ButtonLike, tooltip: &'static str) -> AnyElement {
        let store = self.store.clone();
        PopoverMenu::new("deployment-default-server-menu")
            .menu(move |window, cx| Self::default_server_menu(store.clone(), window, cx))
            .anchor(gpui::Anchor::BottomRight)
            .trigger_with_tooltip(trigger, Tooltip::text(tooltip))
            .into_any_element()
    }
}

impl Render for TransfersIndicator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((label, fraction)) = paste_progress::status_bar_summary(cx) {
            return h_flex()
                .id("deployment-pastes")
                .gap_1()
                .px_1()
                .rounded_sm()
                .cursor_pointer()
                .hover(|style| style.bg(cx.theme().colors().ghost_element_hover))
                .child(
                    Icon::new(IconName::ArrowCircle)
                        .size(IconSize::Small)
                        .color(Color::Muted)
                        .with_rotate_animation(2),
                )
                .child(Label::new(label).size(LabelSize::Small).color(Color::Muted))
                .child(
                    div().w(px(60.)).child(
                        ProgressBar::new("deployment-pastes-bar", fraction, 1., cx)
                            .fg_color(cx.theme().colors().text_accent),
                    ),
                )
                .tooltip(Tooltip::text("Pasting files. Click to see every transfer."))
                .on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(ToggleFileTransfers), cx);
                })
                .into_any_element();
        }
        let transfers = self.store.read(cx).transfers().clone();
        if transfers.active == 0 {
            let Some(engine) = self.store.read(cx).engines().into_iter().next() else {
                return div().into_any_element();
            };
            let Some(default) = engine.default_server() else {
                let trigger = ButtonLike::new("deployment-default-server").child(
                    Label::new("<no default server>")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                );
                return self
                    .default_server_popover(trigger, "Configured default deployment server");
            };
            let auto_upload = engine.config().options().auto_upload;
            let (icon, color) = server_type_icon(default.server.kind);
            let tooltip = match auto_upload {
                AutoUpload::Never => "Default deployment server · automatic upload off",
                AutoUpload::OnExplicitSave => {
                    "Default deployment server · uploads files when you save them"
                }
                AutoUpload::Always => "Default deployment server · uploads every change",
            };
            let trigger = ButtonLike::new("deployment-default-server").child(
                h_flex()
                    .gap_1()
                    .child(Icon::new(icon).size(IconSize::XSmall).color(color))
                    .child(
                        Label::new(default.server.name)
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .when(auto_upload != AutoUpload::Never, |row| {
                        row.child(
                            Icon::new(IconName::ArrowUp)
                                .size(IconSize::XSmall)
                                .color(Color::Accent),
                        )
                    }),
            );
            return self.default_server_popover(trigger, tooltip);
        }

        let label = match &transfers.current {
            Some(current) if transfers.active > 1 => {
                format!("{current} (+{} more)", transfers.active - 1)
            }
            Some(current) => current.to_string(),
            None => format!("{} transfers", transfers.active),
        };

        h_flex()
            .id("deployment-transfers")
            .gap_1()
            .child(
                Icon::new(IconName::ArrowCircle)
                    .size(IconSize::Small)
                    .color(Color::Muted)
                    .with_rotate_animation(2),
            )
            .child(Label::new(label).size(LabelSize::Small).color(Color::Muted))
            .tooltip(Tooltip::text("Deployment transfers. Click to cancel."))
            .on_click(|_, window, cx| {
                window.dispatch_action(Box::new(CancelTransfers), cx);
            })
            .into_any_element()
    }
}

impl StatusItemView for TransfersIndicator {
    fn set_active_pane_item(
        &mut self,
        _: Option<&dyn ItemHandle>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    /// Only shown in projects with a deployment configuration.
    fn hide_setting(&self, _: &App) -> Option<HideStatusItem> {
        None
    }
}
