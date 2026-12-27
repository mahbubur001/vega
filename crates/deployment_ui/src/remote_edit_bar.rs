//! A bar above an editor showing a server copy (Remote Host "Edit Remote
//! File"): which server file it is, whether it changed on the server since it
//! was opened, and Upload / Compare / Reload from Server.

use std::path::PathBuf;
use std::sync::Arc;

use deployment::engine::{Engine, RemoteEdit};
use gpui::{Context, Entity, EventEmitter, Render, Task, Window};
use gpui_tokio::Tokio;
use ui::{Tooltip, prelude::*};
use workspace::{ItemHandle, ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView};

use crate::store::DeploymentStore;

struct ActiveEdit {
    item: Box<dyn ItemHandle>,
    local: PathBuf,
    engine: Arc<Engine>,
    edit: RemoteEdit,
    server_name: SharedString,
}

pub(crate) struct RemoteEditBar {
    store: Entity<DeploymentStore>,
    active: Option<ActiveEdit>,
    /// The server's file changed since it was opened or last uploaded.
    changed_on_server: bool,
    message: Option<SharedString>,
    _task: Option<Task<()>>,
    /// Re-renders when the edited file changes, for the modified/identical status.
    _item_events: Option<gpui::Subscription>,
}

impl RemoteEditBar {
    pub(crate) fn new(store: Entity<DeploymentStore>) -> Self {
        Self {
            store,
            active: None,
            changed_on_server: false,
            message: None,
            _task: None,
            _item_events: None,
        }
    }

    /// Asks the server whether its copy changed since we opened it.
    fn check_server(&mut self, cx: &mut Context<Self>) {
        let Some(active) = &self.active else {
            return;
        };
        let (engine, local) = (active.engine.clone(), active.local.clone());
        let check = Tokio::spawn(cx, async move {
            !engine.changed_remote_edits(Some(&local)).await.is_empty()
        });
        self._task = Some(cx.spawn(async move |this, cx| {
            let changed = check.await.unwrap_or(false);
            this.update(cx, |this, cx| {
                this.changed_on_server = changed;
                cx.notify();
            })
            .ok();
        }));
    }

    fn run(
        &mut self,
        done: &'static str,
        operation: impl FnOnce(
            Arc<Engine>,
            PathBuf,
        ) -> futures::future::BoxFuture<'static, deployment::Result<()>>
        + Send
        + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = &self.active else {
            return;
        };
        let task = Tokio::spawn(cx, operation(active.engine.clone(), active.local.clone()));
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.message = Some(match result {
                    Ok(Ok(())) => done.into(),
                    Ok(Err(error)) => error.to_string().into(),
                    Err(error) => error.to_string().into(),
                });
                this.check_server(cx);
            })
            .ok();
        }));
    }
}

impl EventEmitter<ToolbarItemEvent> for RemoteEditBar {}

impl ToolbarItemView for RemoteEditBar {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.message = None;
        self.changed_on_server = false;
        self._item_events = None;
        let local = active_pane_item
            .and_then(|item| item.project_path(cx))
            .and_then(|project_path| {
                let store = self.store.read(cx);
                store.absolute_path(&project_path, cx)
            });
        self.active = local.and_then(|local| {
            let engine = self.store.read(cx).engine_for_remote_edit(&local)?;
            let edit = engine.remote_edit(&local)?;
            let server_name = engine
                .servers()
                .into_iter()
                .find(|resolved| resolved.server.id == edit.server_id)
                .map(|resolved| resolved.server.name)
                .unwrap_or_else(|| edit.server_id.clone());
            Some(ActiveEdit {
                item: active_pane_item?.boxed_clone(),
                local,
                engine,
                edit,
                server_name: server_name.into(),
            })
        });
        if let Some(active) = &self.active {
            let this = cx.weak_entity();
            self._item_events = Some(active.item.subscribe_to_item_events(
                window,
                cx,
                Box::new(move |event, _, cx| {
                    if matches!(
                        event,
                        workspace::item::ItemEvent::Edit | workspace::item::ItemEvent::UpdateTab
                    ) {
                        this.update(cx, |this, cx| {
                            this.message = None;
                            cx.notify();
                        })
                        .ok();
                    }
                }),
            ));
            self.check_server(cx);
            ToolbarItemLocation::Secondary
        } else {
            ToolbarItemLocation::Hidden
        }
    }
}

impl Render for RemoteEditBar {
    /// PhpStorm's bar over a server file: "(i) The file is identical to remote
    /// one." or "The file has been modified. Upload?" and four icon buttons
    /// (Refresh, Compare, Reload from server, Upload).
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(active) = &self.active else {
            return div().into_any_element();
        };
        let colors = cx.theme().colors();
        let message: SharedString = match (&self.message, self.changed_on_server) {
            (Some(message), _) => message.clone(),
            (None, true) => "The file was changed on the server.".into(),
            (None, false) if active.item.is_dirty(cx) => {
                "The file has been modified. Upload?".into()
            }
            (None, false) => "The file is identical to remote one.".into(),
        };
        let warn = self.changed_on_server && self.message.is_none();
        let teal = Color::Custom(gpui::rgb(0x3fb7a9).into());
        let server = active.server_name.clone();
        h_flex()
            .w_full()
            .px_3()
            .py_1()
            .gap_2()
            .bg(colors.text_accent.opacity(0.12))
            .border_b_1()
            .border_color(colors.text_accent.opacity(0.35))
            .child(
                Icon::new(if warn {
                    IconName::Warning
                } else {
                    IconName::Info
                })
                .size(IconSize::Small)
                .color(if warn { Color::Warning } else { Color::Accent }),
            )
            .child(
                div()
                    .id("remote-edit-message")
                    .flex_1()
                    .min_w_0()
                    .child(Label::new(message).size(LabelSize::Small).truncate())
                    .tooltip(Tooltip::text(format!(
                        "{} on {}",
                        active.edit.remote, active.server_name
                    ))),
            )
            .child(
                IconButton::new("remote-edit-refresh", IconName::RotateCw)
                    .icon_size(IconSize::Small)
                    .icon_color(teal)
                    .tooltip(Tooltip::text("Refresh Current Remote File"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.message = None;
                        this.check_server(cx);
                    })),
            )
            .child(
                IconButton::new("remote-edit-compare", IconName::Diff)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Error)
                    .tooltip(Tooltip::text("Compare with Last Uploaded Version"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.run(
                            "Compared",
                            |engine, local| {
                                Box::pin(async move { engine.compare_remote_edit(&local).await })
                            },
                            cx,
                        )
                    })),
            )
            .child(
                IconButton::new("remote-edit-revert", IconName::HistoryRerun)
                    .icon_size(IconSize::Small)
                    .tooltip(Tooltip::text("Revert to Last Uploaded Version"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.run(
                            "Reverted to the server version",
                            |engine, local| {
                                Box::pin(async move { engine.reload_remote_edit(&local).await })
                            },
                            cx,
                        )
                    })),
            )
            .child(
                IconButton::new("remote-edit-upload", IconName::ArrowUp)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Accent)
                    .tooltip(move |_, cx| {
                        Tooltip::with_meta(
                            "Upload Current Remote File",
                            Some(&zed_actions::deployment::UploadCurrentRemoteFile),
                            format!("to {server}"),
                            cx,
                        )
                    })
                    .on_click(|_, window, cx| {
                        window.dispatch_action(
                            Box::new(zed_actions::deployment::UploadCurrentRemoteFile),
                            cx,
                        );
                    }),
            )
            .into_any_element()
    }
}
