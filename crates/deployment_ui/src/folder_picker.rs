//! "Choose Deployment Path": browses the server's folders (with the settings
//! being edited, saved or not) and picks one, like PhpStorm's dialog. Shown
//! inside the servers dialog's Mappings tab.

use std::sync::Arc;

use collections::{HashMap, HashSet};
use deployment::config::Server;
use deployment::credentials::Credentials;
use deployment::engine::{Engine, FolderBrowser};
use gpui::{ClickEvent, Context, EventEmitter, ScrollHandle, SharedString, Task, Window};
use gpui_tokio::Tokio;
use ui::{CommonAnimationExt as _, ListItem, ListItemSpacing, Tooltip, prelude::*};

use crate::dialog;

use crate::remote_host_panel::remote_join;

/// What the picker tells the servers dialog.
pub(crate) enum FolderPickerEvent {
    /// The chosen folder, relative to the server's root path ("/" for the root).
    Chosen(String),
    Cancelled,
}

pub(crate) struct RemoteFolderPicker {
    /// The server's root path: the tree starts here and the result is relative to it.
    root: String,
    server_name: SharedString,
    browser: Option<Arc<FolderBrowser>>,
    /// Loaded folders: path → sub-folder names.
    children: HashMap<String, Vec<String>>,
    expanded: HashSet<String>,
    loading: HashSet<String>,
    selected: String,
    connecting: bool,
    error: Option<SharedString>,
    scroll_handle: ScrollHandle,
    _tasks: Vec<Task<()>>,
}

impl EventEmitter<FolderPickerEvent> for RemoteFolderPicker {}

impl RemoteFolderPicker {
    /// Connects to `server` and opens the tree at `current` (a deployment
    /// path, relative to the root path). `password` is one typed in the form
    /// but not saved yet.
    pub(crate) fn new(
        engine: Arc<Engine>,
        server: Server,
        password: Option<(String, String)>,
        credentials: Arc<Credentials>,
        current: &str,
        cx: &mut Context<Self>,
    ) -> Self {
        let root = match server.root_path.trim().trim_end_matches('/') {
            "" => "/".to_string(),
            root => root.to_string(),
        };
        // The folders from the root down to the current deployment path.
        let mut chain = vec![root.clone()];
        for part in current.split('/').filter(|part| !part.is_empty()) {
            let next = remote_join(chain.last().map(String::as_str).unwrap_or("/"), part);
            chain.push(next);
        }
        let server_name = SharedString::from(server.name.clone());
        let connect = Tokio::spawn(cx, async move {
            if let Some((account, password)) = password {
                credentials.set(&account, &password, false).await;
            }
            engine.browse_folders(&server).await
        });
        let task = cx.spawn(async move |this, cx| {
            let browser = match connect.await {
                Ok(Ok(browser)) => Arc::new(browser),
                Ok(Err(error)) => {
                    this.update(cx, |this, cx| this.fail(error.to_string(), cx))
                        .ok();
                    return;
                }
                Err(error) => {
                    this.update(cx, |this, cx| this.fail(error.to_string(), cx))
                        .ok();
                    return;
                }
            };
            this.update(cx, |this, cx| {
                this.browser = Some(browser.clone());
                this.connecting = false;
                cx.notify();
            })
            .ok();
            // Open the tree down to the current path; stop at the first folder that's gone.
            let mut selected = chain[0].clone();
            for dir in &chain {
                let names = {
                    let (browser, dir) = (browser.clone(), dir.clone());
                    Tokio::spawn_result(cx, async move { Ok(browser.folders(&dir).await?) })
                }
                .await;
                let ok = this
                    .update(cx, |this, cx| {
                        let ok = this.loaded(dir.clone(), names, cx);
                        if ok {
                            this.expanded.insert(dir.clone());
                        }
                        ok
                    })
                    .unwrap_or(false);
                if !ok {
                    break;
                }
                selected = dir.clone();
            }
            this.update(cx, |this, cx| {
                this.selected = selected;
                cx.notify();
            })
            .ok();
        });
        cx.on_release(|this, cx| {
            if let Some(browser) = this.browser.take() {
                Tokio::spawn(cx, async move { browser.close().await }).detach();
            }
        })
        .detach();
        Self {
            selected: root.clone(),
            root,
            server_name,
            browser: None,
            children: HashMap::default(),
            expanded: HashSet::default(),
            loading: HashSet::default(),
            connecting: true,
            error: None,
            scroll_handle: ScrollHandle::new(),
            _tasks: vec![task],
        }
    }

    fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.connecting = false;
        self.error = Some(error.into());
        cx.notify();
    }

    /// Stores a folder listing. Returns whether it worked.
    fn loaded(
        &mut self,
        dir: String,
        names: anyhow::Result<Vec<String>>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.loading.remove(&dir);
        let ok = match names {
            Ok(names) => {
                self.children.insert(dir, names);
                self.error = None;
                true
            }
            Err(error) => {
                self.error = Some(error.to_string().into());
                false
            }
        };
        cx.notify();
        ok
    }

    fn load(&mut self, dir: String, cx: &mut Context<Self>) {
        let Some(browser) = self.browser.clone() else {
            return;
        };
        if !self.loading.insert(dir.clone()) {
            return;
        }
        let listing = {
            let dir = dir.clone();
            Tokio::spawn_result(cx, async move { Ok(browser.folders(&dir).await?) })
        };
        self._tasks.push(cx.spawn(async move |this, cx| {
            let names = listing.await;
            this.update(cx, |this, cx| {
                this.loaded(dir, names, cx);
            })
            .ok();
        }));
        cx.notify();
    }

    fn toggle(&mut self, dir: String, cx: &mut Context<Self>) {
        if !self.expanded.remove(&dir) {
            self.expanded.insert(dir.clone());
            if !self.children.contains_key(&dir) {
                self.load(dir, cx);
            }
        }
        cx.notify();
    }

    fn select(&mut self, dir: String, click: &ClickEvent, cx: &mut Context<Self>) {
        if click.click_count() > 1 {
            self.toggle(dir.clone(), cx);
        }
        self.selected = dir;
        cx.notify();
    }

    /// The selected folder relative to the root path.
    fn relative(&self) -> String {
        relative_to_root(&self.root, &self.selected)
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        if self.browser.is_none() {
            return;
        }
        cx.emit(FolderPickerEvent::Chosen(self.relative()));
    }

    /// Visible rows: (path, name, depth), depth first.
    fn rows(&self) -> Vec<(String, String, usize)> {
        let mut rows = vec![(self.root.clone(), self.root.clone(), 0)];
        fn walk(
            picker: &RemoteFolderPicker,
            dir: &str,
            depth: usize,
            out: &mut Vec<(String, String, usize)>,
        ) {
            for name in picker.children.get(dir).into_iter().flatten() {
                let path = remote_join(dir, name);
                out.push((path.clone(), name.clone(), depth));
                if picker.expanded.contains(&path) {
                    walk(picker, &path, depth + 1, out);
                }
            }
        }
        if self.expanded.contains(&self.root) {
            walk(self, &self.root, 1, &mut rows);
        }
        rows
    }
}

/// `path` relative to `root`, with a leading slash ("/" for the root itself).
pub(crate) fn relative_to_root(root: &str, path: &str) -> String {
    let root = root.trim_end_matches('/');
    let rest = if root.is_empty() {
        path
    } else {
        match path.strip_prefix(root) {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => rest,
            _ => path,
        }
    };
    if rest.is_empty() {
        "/".to_string()
    } else {
        rest.to_string()
    }
}

impl Render for RemoteFolderPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows();
        let border = cx.theme().colors().border_variant;
        let relative = self.relative();
        let tree =
            v_flex()
                .id("folder-picker-tree")
                .h(px(260.))
                .overflow_y_scroll()
                .track_scroll(&self.scroll_handle)
                .border_1()
                .border_color(border)
                .rounded_sm()
                .py_1()
                .when(self.connecting, |tree| {
                    tree.child(
                        h_flex()
                            .p_2()
                            .gap_2()
                            .child(
                                Icon::new(IconName::ArrowCircle)
                                    .size(IconSize::Small)
                                    .color(Color::Muted)
                                    .with_rotate_animation(2),
                            )
                            .child(
                                Label::new(format!("Connecting to {}…", self.server_name))
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            ),
                    )
                })
                .when(!self.connecting && self.browser.is_some(), |tree| {
                    tree.children(rows.into_iter().enumerate().map(
                        |(index, (path, name, depth))| {
                            let expanded = self.expanded.contains(&path);
                            let empty = self
                                .children
                                .get(&path)
                                .is_some_and(|children| children.is_empty());
                            let loading = self.loading.contains(&path);
                            let toggle_path = path.clone();
                            let select_path = path.clone();
                            ListItem::new(("folder", index))
                                .indent_level(depth)
                                .indent_step_size(px(14.))
                                .spacing(ListItemSpacing::ExtraDense)
                                .toggle_state(self.selected == path)
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .child(if empty {
                                            div().size(IconSize::Small.rems()).into_any_element()
                                        } else {
                                            IconButton::new(
                                                ("toggle", index),
                                                if expanded {
                                                    IconName::ChevronDown
                                                } else {
                                                    IconName::ChevronRight
                                                },
                                            )
                                            .icon_size(IconSize::XSmall)
                                            .icon_color(Color::Muted)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.toggle(toggle_path.clone(), cx)
                                            }))
                                            .into_any_element()
                                        })
                                        .child(
                                            Icon::new(if expanded {
                                                IconName::FolderOpen
                                            } else {
                                                IconName::Folder
                                            })
                                            .size(IconSize::Small)
                                            .color(Color::Muted),
                                        )
                                        .child(Label::new(name).single_line())
                                        .when(loading, |row| {
                                            row.child(
                                                Icon::new(IconName::ArrowCircle)
                                                    .size(IconSize::XSmall)
                                                    .color(Color::Muted)
                                                    .with_rotate_animation(2),
                                            )
                                        }),
                                )
                                .on_click(cx.listener(move |this, click: &ClickEvent, _, cx| {
                                    this.select(select_path.clone(), click, cx)
                                }))
                        },
                    ))
                });

        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        IconButton::new("folder-picker-back-arrow", IconName::ArrowLeft)
                            .icon_size(IconSize::Small)
                            .tooltip(Tooltip::text("Back to Mappings"))
                            .on_click(
                                cx.listener(|_, _, _, cx| cx.emit(FolderPickerEvent::Cancelled)),
                            ),
                    )
                    .child(Label::new("Choose Deployment Path"))
                    .child(
                        Label::new(self.server_name.clone())
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Label::new("Path:")
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .child(
                        Label::new(relative)
                            .size(LabelSize::Small)
                            .buffer_font(cx)
                            .truncate(),
                    ),
            )
            .child(tree)
            .when_some(self.error.clone(), |picker, error| {
                picker.child(Label::new(error).size(LabelSize::Small).color(Color::Error))
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Label::new(format!(
                                "Folders under the root path ({}). Double-click opens a folder.",
                                self.root
                            ))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                        ),
                    )
                    .child(
                        dialog::secondary_button("folder-picker-back", "Back", cx).on_click(
                            cx.listener(|_, _, _, cx| cx.emit(FolderPickerEvent::Cancelled)),
                        ),
                    )
                    .child(
                        dialog::secondary_button("folder-picker-use", "Use This Folder", cx)
                            .on_click(cx.listener(|this, _, _, cx| this.choose(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deployment_paths_are_relative_to_the_root() {
        assert_eq!(relative_to_root("/", "/"), "/");
        assert_eq!(relative_to_root("/", "/domains/site"), "/domains/site");
        assert_eq!(relative_to_root("/home/me", "/home/me"), "/");
        assert_eq!(relative_to_root("/home/me/", "/home/me/www"), "/www");
        assert_eq!(relative_to_root("/home/me", "/home/meta"), "/home/meta");
    }
}
