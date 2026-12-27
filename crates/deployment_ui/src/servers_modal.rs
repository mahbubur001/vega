//! Deployment Servers (D2): a PhpStorm-style "Deployment" dialog to add, edit,
//! test and remove deployment servers without editing JSON. The server list is
//! on the left (+ / − / ✓ default, which shows in bold); the selected server's
//! Connection (with a collapsible Advanced section), Mappings and Excluded
//! Paths tabs are on the right.
//!
//! Edits stay in a draft until Save, which writes them through the
//! deployment `ConfigStore`. The `DeploymentStore` notices the config file
//! change and (re)loads the project's engine.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use deployment::config::{
    AutoUpload, ConfigStore, DataProtection, HostKeyPolicy, LogLevel, Mapping, Options,
    OverwriteCheck, ResolvedServer, Server, ServerType, SftpAuth, SshBackend, WebdavAuth,
};
use deployment::credentials::{Credentials, password_account};
use deployment::engine::Engine;
use deployment::manager::{StepState, TestStep};
use deployment::prompt::{Level, Prompter};
use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Render, Task,
    WeakEntity, Window,
};
use gpui_tokio::Tokio;
use ui::{
    ButtonLike, Checkbox, CommonAnimationExt as _, ContextMenu, ContextMenuEntry, Disclosure,
    IconPosition, PopoverMenu, ToggleState, Tooltip, prelude::*,
};
use ui_input::InputField;
use util::ResultExt as _;
use workspace::ModalView;

use crate::dialog;
use crate::folder_picker::{FolderPickerEvent, RemoteFolderPicker};

/// The server types offered when adding a server, in PhpStorm's order.
const ADDABLE_TYPES: [ServerType; 7] = [
    ServerType::Sftp,
    ServerType::Ftp,
    ServerType::Ftps,
    ServerType::Webdav,
    ServerType::Local,
    ServerType::InPlace,
    ServerType::Group,
];

/// The types a server's Type dropdown can switch between (groups stay groups).
const SWITCHABLE_TYPES: [ServerType; 6] = [
    ServerType::Sftp,
    ServerType::Ftp,
    ServerType::Ftps,
    ServerType::Webdav,
    ServerType::Local,
    ServerType::InPlace,
];

const SFTP_AUTH: [(SftpAuth, &str); 4] = [
    (SftpAuth::Password, "Password"),
    (SftpAuth::Key, "Key pair"),
    (SftpAuth::Agent, "SSH agent"),
    (SftpAuth::Openssh, "OpenSSH config"),
];

// PhpStorm's "Strict host key checking" choices, in its order.
const HOST_KEY_POLICIES: [(HostKeyPolicy, &str); 4] = [
    (HostKeyPolicy::Yes, "Yes"),
    (HostKeyPolicy::AcceptNew, "Accept New"),
    (HostKeyPolicy::No, "No"),
    (HostKeyPolicy::Ask, "Ask"),
];

const SSH_BACKENDS: [(SshBackend, &str); 2] = [
    (SshBackend::Builtin, "Built-in"),
    (SshBackend::Openssh, "OpenSSH"),
];

const DATA_PROTECTION: [(DataProtection, &str); 2] = [
    (DataProtection::Private, "Private"),
    (DataProtection::Clear, "Clear"),
];

const WEBDAV_AUTH: [(WebdavAuth, &str); 3] = [
    (WebdavAuth::Basic, "Basic"),
    (WebdavAuth::Digest, "Digest"),
    (WebdavAuth::None, "None"),
];

const AUTO_UPLOAD: [(AutoUpload, &str); 3] = [
    (AutoUpload::Always, "Always"),
    (AutoUpload::OnExplicitSave, "On explicit save action (⌘S)"),
    (AutoUpload::Never, "Never"),
];

const OVERWRITE_CHECKS: [(OverwriteCheck, &str); 3] = [
    (OverwriteCheck::None, "No"),
    (OverwriteCheck::TimestampAndSize, "Compare timestamp & size"),
    (OverwriteCheck::Content, "Compare content"),
];

const LOG_LEVELS: [(LogLevel, &str); 3] = [
    (LogLevel::Errors, "Errors only"),
    (LogLevel::Brief, "Brief"),
    (LogLevel::Details, "Details"),
];

/// FTP file name encodings the engine understands (UTF-8 is the default).
const ENCODINGS: [(Option<&str>, &str); 2] = [
    (None, "UTF-8"),
    (Some("ISO-8859-1"), "ISO-8859-1 (Latin-1)"),
];

fn encoding_choice(encoding: Option<&str>) -> Option<&'static str> {
    let latin1 = encoding.is_some_and(|encoding| {
        matches!(
            encoding.trim().to_ascii_lowercase().as_str(),
            "latin1" | "latin-1" | "iso-8859-1" | "iso8859-1"
        )
    });
    latin1.then_some("ISO-8859-1")
}

fn choice_label<T: PartialEq>(options: &[(T, &'static str)], value: &T) -> &'static str {
    options
        .iter()
        .find(|(option, _)| option == value)
        .map_or("", |(_, label)| label)
}

/// An optional text setting: empty means unset.
fn optional_text(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// An optional count: empty or invalid means unset (the default).
fn optional_count(text: &str) -> Option<u32> {
    text.parse::<u32>().ok().filter(|count| *count > 0)
}

/// The servers being edited, before Save.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Draft {
    pub servers: Vec<ResolvedServer>,
    pub default_id: Option<String>,
    /// Deployment › Options (project-wide).
    pub options: Options,
}

impl Draft {
    pub(crate) fn load(store: &ConfigStore) -> Self {
        Self {
            servers: store.servers(),
            default_id: store.default_server_id().map(str::to_string),
            options: store.options().clone(),
        }
    }

    /// Writes the draft: removes deleted servers, saves every other one and the default.
    pub(crate) fn apply(&self, store: &mut ConfigStore) -> Result<()> {
        let kept: Vec<&str> = self.servers.iter().map(|s| s.server.id.as_str()).collect();
        let removed: Vec<String> = store
            .servers()
            .into_iter()
            .map(|s| s.server.id)
            .filter(|id| !kept.contains(&id.as_str()))
            .collect();
        for id in removed {
            store.delete_server(&id)?;
        }
        for resolved in &self.servers {
            store.upsert_server(resolved.server.clone(), resolved.shared)?;
        }
        let default_id = self
            .default_id
            .as_deref()
            .filter(|id| kept.contains(id))
            .or_else(|| kept.first().copied());
        store.set_default_server(default_id)?;
        if store.options() != &self.options {
            store.set_options(self.options.clone())?;
        }
        Ok(())
    }
}

/// Text fields of the Options page.
struct OptionsForm {
    exclude_names: Entity<InputField>,
    file_permissions: Entity<InputField>,
    folder_permissions: Entity<InputField>,
    concurrency: Entity<InputField>,
}

/// Text fields for the selected server.
struct Form {
    name: Entity<InputField>,
    host: Entity<InputField>,
    port: Entity<InputField>,
    username: Entity<InputField>,
    password: Entity<InputField>,
    key_path: Entity<InputField>,
    root_path: Entity<InputField>,
    web_url: Entity<InputField>,
    /// Excluded paths, each local (project) or on the server.
    excluded: Vec<(ExcludedSide, Entity<InputField>)>,
    mappings: Vec<[Entity<InputField>; 3]>,
    jump_host: Entity<InputField>,
    keep_alive_seconds: Entity<InputField>,
    keep_alive_command: Entity<InputField>,
    trusted_fingerprint: Entity<InputField>,
    max_connections: Entity<InputField>,
}

struct FolderPickerState {
    /// The dialog's title, as in PhpStorm ("Choose Root Path on Production (host)").
    title: SharedString,
    picker: Entity<RemoteFolderPicker>,
    _subscription: gpui::Subscription,
}

/// What a server folder picked in the chooser is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PickTarget {
    /// A mapping's Deployment path (relative to the root path).
    Mapping(usize),
    /// The Connection tab's Root path (absolute).
    RootPath,
    /// A new excluded deployment path (absolute).
    ExcludedRemote,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Connection,
    Mappings,
    Excluded,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ExcludedSide {
    Local,
    Deployment,
}

/// Width of the labels in front of the fields.
const LABEL_WIDTH: f32 = 7.5;

/// PhpStorm's dark-theme selection blue for list rows.
pub(crate) const PHPSTORM_SELECTION: u32 = 0x2e436e;

pub(crate) struct ServersModal {
    root: PathBuf,
    draft: Draft,
    selected: Option<usize>,
    form: Option<Form>,
    tab: Tab,
    engine: Option<Arc<Engine>>,
    prompter: Arc<dyn Prompter>,
    credentials: Arc<Credentials>,
    test_results: Option<Vec<TestStep>>,
    testing: Option<Task<()>>,
    /// Whether the keychain has the selected server's password (None while checking).
    password_saved: Option<bool>,
    /// PhpStorm's "Save password": a typed password is kept in the keychain
    /// for good; otherwise only until VEGA quits.
    save_password: bool,
    /// The SFTP server's "SSH Configuration" dialog is open.
    ssh_dialog_open: bool,
    /// The selected row of the Excluded Paths list.
    excluded_selected: Option<usize>,
    /// The selected row of the Mappings table (several mappings).
    mapping_selected: Option<usize>,
    advanced_open: bool,
    /// Shown in the Deployment window rather than as a modal.
    hosted: bool,
    context_menu: Option<(Entity<ContextMenu>, gpui::Point<Pixels>, gpui::Subscription)>,
    /// The Options page is shown instead of a server.
    showing_options: bool,
    /// Opened as Tools › Deployment › Options…: PhpStorm's separate "Options"
    /// dialog, without the server list.
    options_only: bool,
    /// The server list row being renamed in place (PhpStorm's Rename, and the
    /// name of a server just added).
    renaming: Option<(usize, Entity<InputField>)>,
    options_form: Option<OptionsForm>,
    /// Engine for Test Connection and Autodetect (see [`Self::test_engine`]).
    tester: Option<Arc<Engine>>,
    /// The Deployment path picker, for a mapping of a server (shown in place
    /// of the Mappings tab).
    folder_picker: Option<FolderPickerState>,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
    /// Focus of the server list, for PhpStorm's speed search (type to jump).
    list_focus: FocusHandle,
    /// Typed so far in the server list, and when the last key came.
    speed_search: Option<(String, std::time::Instant)>,
    _tasks: Vec<Task<()>>,
}

impl ServersModal {
    pub(crate) fn new(
        root: PathBuf,
        engine: Option<Arc<Engine>>,
        prompter: Arc<dyn Prompter>,
        credentials: Arc<Credentials>,
        hosted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let draft = Draft::load(&ConfigStore::load(&root));
        let mut this = Self {
            root,
            draft,
            selected: None,
            form: None,
            tab: Tab::Connection,
            engine,
            prompter,
            credentials,
            test_results: None,
            testing: None,
            password_saved: None,
            save_password: false,
            ssh_dialog_open: false,
            excluded_selected: None,
            mapping_selected: None,
            advanced_open: true,
            hosted,
            context_menu: None,
            showing_options: false,
            options_only: false,
            renaming: None,
            options_form: None,
            tester: None,
            folder_picker: None,
            error: None,
            focus_handle: cx.focus_handle(),
            list_focus: cx.focus_handle(),
            speed_search: None,
            _tasks: Vec::new(),
        };
        if !this.draft.servers.is_empty() {
            this.select(0, window, cx);
        }
        this
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_form(cx);
        self.excluded_selected = None;
        self.mapping_selected = None;
        // PhpStorm opens Advanced for SFTP servers and closes it for the others.
        self.advanced_open = self
            .draft
            .servers
            .get(index)
            .is_some_and(|resolved| resolved.server.kind == ServerType::Sftp);
        self.showing_options = false;
        self.selected = Some(index);
        self.test_results = None;
        self.form = self
            .draft
            .servers
            .get(index)
            .map(|resolved| new_form(&resolved.server, &self.root, window, cx));
        self.check_saved_password(cx);
        cx.notify();
    }

    /// Speed search: typing in the server list selects the first server whose
    /// name contains what was typed; a pause of over a second starts over,
    /// Escape and Backspace edit the query.
    fn speed_search_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.renaming.is_some() {
            return;
        }
        let keystroke = &event.keystroke;
        // The list's context menu keys, as in PhpStorm.
        let modifiers = &keystroke.modifiers;
        let key = keystroke.key.as_str();
        if self.selected.is_some() && !self.showing_options {
            let handled = if modifiers.control && !modifiers.platform && key == "d" {
                self.duplicate_selected(window, cx);
                true
            } else if modifiers.shift && !modifiers.platform && key == "f6" {
                self.rename_selected(window, cx);
                true
            } else if modifiers.platform && (key == "backspace" || key == "delete") {
                self.remove_selected(window, cx);
                true
            } else {
                false
            };
            if handled {
                self.speed_search = None;
                cx.stop_propagation();
                return;
            }
        }
        if modifiers.platform || modifiers.control {
            return;
        }
        let mut query = match self.speed_search.take() {
            Some((query, at)) if at.elapsed() < std::time::Duration::from_millis(1500) => query,
            _ => String::new(),
        };
        match keystroke.key.as_str() {
            "escape" if !query.is_empty() => {
                cx.stop_propagation();
                cx.notify();
                return;
            }
            "backspace" if !query.is_empty() => {
                query.pop();
            }
            _ => match keystroke.key_char.as_deref() {
                Some(typed) if !typed.chars().any(char::is_control) => query.push_str(typed),
                _ => {
                    if !query.is_empty() {
                        self.speed_search = Some((query, std::time::Instant::now()));
                    }
                    return;
                }
            },
        }
        cx.stop_propagation();
        if query.is_empty() {
            cx.notify();
            return;
        }
        let needle = query.to_lowercase();
        let found = self
            .draft
            .servers
            .iter()
            .position(|resolved| resolved.server.name.to_lowercase().contains(&needle));
        self.speed_search = Some((query, std::time::Instant::now()));
        match found {
            Some(index) if self.selected != Some(index) || self.showing_options => {
                self.select(index, window, cx);
                window.focus(&self.list_focus, cx);
            }
            _ => cx.notify(),
        }
    }

    fn check_saved_password(&mut self, cx: &mut Context<Self>) {
        self.password_saved = None;
        let Some(account) = self.selected_server().map(password_account) else {
            return;
        };
        let credentials = self.credentials.clone();
        let lookup = Tokio::spawn(cx, async move { credentials.get(&account).await.is_some() });
        self._tasks.push(cx.spawn(async move |this, cx| {
            let saved = lookup.await.unwrap_or(false);
            this.update(cx, |this, cx| {
                this.password_saved = Some(saved);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Forgets the saved password, so the next connection asks again.
    fn reset_password(&mut self, cx: &mut Context<Self>) {
        let Some(account) = self.selected_server().map(password_account) else {
            return;
        };
        let credentials = self.credentials.clone();
        Tokio::spawn(cx, async move { credentials.delete(&account).await }).detach();
        self.password_saved = Some(false);
        cx.notify();
    }

    /// Asks the server for its home folder and puts it in Root path.
    fn autodetect_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_form(cx);
        let Some(server) = self.selected_server().cloned() else {
            return;
        };
        let password = self.take_password(cx);
        let credentials = self.credentials.clone();
        let engine = self.test_engine(cx);
        let detect = Tokio::spawn(cx, async move {
            if let Some((account, password)) = password {
                credentials.set(&account, &password, false).await;
            }
            engine.detect_root(&server).await
        });
        self._tasks.push(cx.spawn_in(window, async move |this, cx| {
            let result = detect.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(Ok(root)) => {
                        if let Some(form) = &this.form {
                            form.root_path
                                .update(cx, |field, cx| field.set_text(&root, window, cx));
                        }
                        this.error = None;
                    }
                    Ok(Err(error)) => this.error = Some(format!("Autodetect: {error}").into()),
                    Err(error) => this.error = Some(format!("Autodetect: {error}").into()),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Picks the folder of a "Local or mounted folder" server.
    fn browse_root_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        self._tasks.push(cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                if let Some(form) = &this.form {
                    form.root_path.update(cx, |field, cx| {
                        field.set_text(&path.to_string_lossy(), window, cx)
                    });
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn open_web_url(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.form else {
            return;
        };
        let url = form.web_url.read(cx).text(cx);
        if url.starts_with("http://") || url.starts_with("https://") {
            cx.open_url(url.trim());
        }
    }

    /// Opens the server folder picker for the deployment path of mapping `index`.
    fn browse_deployment_path(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_remote_chooser(PickTarget::Mapping(index), window, cx);
    }

    /// PhpStorm's server folder chooser ("Choose Root Path on …", "Choose
    /// Deployment Path on …", "Choose Remote Excluded Path on …"), over the dialog.
    fn open_remote_chooser(
        &mut self,
        target: PickTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_form(cx);
        let Some(mut server) = self.selected_server().cloned() else {
            return;
        };
        let root = server.root_path.trim().to_string();
        // Root path and excluded paths are absolute, so those browse from "/".
        let current = match target {
            PickTarget::Mapping(index) => {
                let Some(current) = self
                    .form
                    .as_ref()
                    .and_then(|form| form.mappings.get(index))
                    .map(|[_, remote, _]| remote.read(cx).text(cx))
                else {
                    return;
                };
                current.trim().to_string()
            }
            PickTarget::RootPath | PickTarget::ExcludedRemote => {
                server.root_path = "/".into();
                root.trim_start_matches('/').to_string()
            }
        };
        let what = match target {
            PickTarget::Mapping(_) => "Deployment Path",
            PickTarget::RootPath => "Root Path",
            PickTarget::ExcludedRemote => "Remote Excluded Path",
        };
        let title: SharedString = if server.host.is_empty() {
            format!("Choose {what} on {}", server.name).into()
        } else {
            format!("Choose {what} on {} ({})", server.name, server.host).into()
        };
        let password = self.take_password(cx);
        let engine = self.test_engine(cx);
        let credentials = self.credentials.clone();
        let picker = cx
            .new(|cx| RemoteFolderPicker::new(engine, server, password, credentials, &current, cx));
        let subscription = cx.subscribe_in(
            &picker,
            window,
            move |this, _, event: &FolderPickerEvent, window, cx| {
                if let FolderPickerEvent::Chosen(path) = event {
                    let absolute = if path == "/" {
                        "/".to_string()
                    } else {
                        format!("/{}", path.trim_start_matches('/'))
                    };
                    match target {
                        PickTarget::Mapping(index) => {
                            if let Some([_, remote, _]) =
                                this.form.as_ref().and_then(|form| form.mappings.get(index))
                            {
                                remote.update(cx, |field, cx| field.set_text(path, window, cx));
                            }
                        }
                        PickTarget::RootPath => {
                            if let Some(form) = &this.form {
                                form.root_path
                                    .update(cx, |field, cx| field.set_text(&absolute, window, cx));
                            }
                            this.commit_form(cx);
                        }
                        PickTarget::ExcludedRemote => {
                            if let Some(form) = &mut this.form {
                                let field = input("", &absolute, window, cx);
                                form.excluded.push((ExcludedSide::Deployment, field));
                            }
                        }
                    }
                }
                this.folder_picker = None;
                cx.notify();
            },
        );
        self.folder_picker = Some(FolderPickerState {
            title,
            picker,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn render_folder_chooser(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.folder_picker.as_ref()?;
        let card = v_flex()
            .id("remote-folder-chooser")
            .occlude()
            .w(rems(36.))
            .h(rems(30.))
            .p_3()
            .gap_2()
            .rounded_lg()
            .elevation_3(cx)
            .child(Label::new(state.title.clone()).weight(gpui::FontWeight::SEMIBOLD))
            .child(div().flex_1().min_h_0().child(state.picker.clone()));
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(card)
                .into_any_element(),
        )
    }

    /// Picks the local folder of mapping `index` (stored relative to the project).
    fn browse_local_path(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        self._tasks.push(cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let absolute = path.to_string_lossy().into_owned();
            this.update_in(cx, |this, window, cx| {
                if let Some([local, _, _]) =
                    this.form.as_ref().and_then(|form| form.mappings.get(index))
                {
                    local.update(cx, |field, cx| field.set_text(&absolute, window, cx));
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Adds an excluded path the PhpStorm way: a local folder from the system
    /// chooser, or a server folder from the server chooser.
    fn add_excluded(&mut self, side: ExcludedSide, window: &mut Window, cx: &mut Context<Self>) {
        match side {
            ExcludedSide::Deployment => {
                self.open_remote_chooser(PickTarget::ExcludedRemote, window, cx)
            }
            ExcludedSide::Local => {
                let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: true,
                    directories: true,
                    multiple: false,
                    prompt: Some("Exclude".into()),
                });
                let root = self.root.clone();
                self._tasks.push(cx.spawn_in(window, async move |this, cx| {
                    let Ok(Ok(Some(paths))) = paths.await else {
                        return;
                    };
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    let relative = path
                        .strip_prefix(&root)
                        .map(|relative| relative.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| path.to_string_lossy().into_owned());
                    this.update_in(cx, |this, window, cx| {
                        if let Some(form) = &mut this.form {
                            let field = input("", &relative, window, cx);
                            form.excluded.push((ExcludedSide::Local, field));
                        }
                        cx.notify();
                    })
                    .ok();
                }));
            }
        }
    }

    fn remove_excluded(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form
            && index < form.excluded.len()
        {
            form.excluded.remove(index);
        }
        cx.notify();
    }

    fn selected_server(&self) -> Option<&Server> {
        self.draft.servers.get(self.selected?).map(|s| &s.server)
    }

    fn selected_server_mut(&mut self) -> Option<&mut Server> {
        let index = self.selected?;
        self.draft.servers.get_mut(index).map(|s| &mut s.server)
    }

    /// Copies the form's text into the draft.
    fn commit_form(&mut self, cx: &App) {
        self.commit_options(cx);
        let Some(form) = &self.form else {
            return;
        };
        let text = |field: &Entity<InputField>| field.read(cx).text(cx).trim().to_string();
        let name = text(&form.name);
        let host = text(&form.host);
        let port = text(&form.port).parse::<u16>().ok();
        let username = text(&form.username);
        let key_path = text(&form.key_path);
        let root_path = text(&form.root_path);
        let web_url = text(&form.web_url);
        let excluded = |side: ExcludedSide| {
            form.excluded
                .iter()
                .filter(|(field_side, _)| *field_side == side)
                .map(|(_, field)| text(field))
                .filter(|path| !path.is_empty())
                .collect::<Vec<_>>()
        };
        let excluded_local = excluded(ExcludedSide::Local);
        let excluded_remote = excluded(ExcludedSide::Deployment);
        let mappings: Vec<Mapping> = form
            .mappings
            .iter()
            .map(|[local, remote, web]| Mapping {
                local: relative_local(&text(local), &self.root),
                remote: text(remote),
                web: text(web),
            })
            // An empty mapping is valid: the project root ↔ the server's root path.
            .collect();
        let jump_host = optional_text(text(&form.jump_host));
        let keep_alive_seconds = optional_count(&text(&form.keep_alive_seconds));
        let keep_alive_command = optional_text(text(&form.keep_alive_command));
        let trusted_fingerprint = optional_text(text(&form.trusted_fingerprint));
        let max_connections = optional_count(&text(&form.max_connections));

        let Some(server) = self.selected_server_mut() else {
            return;
        };
        if !name.is_empty() {
            server.name = name;
        }
        server.host = host;
        server.port = port;
        server.username = username;
        server.private_key_path = (!key_path.is_empty()).then_some(key_path);
        server.root_path = root_path;
        server.web_url = web_url;
        server.excluded_local = excluded_local;
        server.excluded_remote = excluded_remote;
        server.mappings = mappings;
        server.jump_host = jump_host;
        server.keep_alive_seconds = keep_alive_seconds;
        server.keep_alive_command = keep_alive_command;
        server.trusted_certificate_fingerprint = trusted_fingerprint;
        server.max_connections = max_connections;
    }

    /// Shows the Options dialog (Tools › Deployment › Options…).
    pub(crate) fn show_options_only(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.options_only = true;
        self.show_options(window, cx);
    }

    /// Back to the server list (Tools › Deployment › Configuration…).
    pub(crate) fn show_servers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.options_only && !self.showing_options {
            return;
        }
        self.commit_options(cx);
        self.options_only = false;
        self.showing_options = false;
        if let Some(index) = self
            .selected
            .or((!self.draft.servers.is_empty()).then_some(0))
        {
            self.form = None;
            self.select(index, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn show_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_form(cx);
        self.showing_options = true;
        if self.options_form.is_none() {
            let options = &self.draft.options;
            self.options_form = Some(OptionsForm {
                exclude_names: input(
                    ".git;node_modules",
                    &options.exclude_names.join(";"),
                    window,
                    cx,
                ),
                file_permissions: input("644", &options.file_permissions, window, cx),
                folder_permissions: input("755", &options.folder_permissions, window, cx),
                concurrency: input("4", &options.concurrency.to_string(), window, cx),
            });
        }
        cx.notify();
    }

    fn commit_options(&mut self, cx: &App) {
        let Some(form) = &self.options_form else {
            return;
        };
        let text = |field: &Entity<InputField>| field.read(cx).text(cx).trim().to_string();
        let options = &mut self.draft.options;
        options.exclude_names = text(&form.exclude_names)
            .split(';')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
        options.file_permissions = text(&form.file_permissions);
        options.folder_permissions = text(&form.folder_permissions);
        if let Some(count) = optional_count(&text(&form.concurrency)) {
            options.concurrency = count.min(16);
        }
    }

    fn update_options(&mut self, cx: &mut Context<Self>, update: impl FnOnce(&mut Options)) {
        self.commit_options(cx);
        update(&mut self.draft.options);
        cx.notify();
    }

    /// Turns a permission override on (with a usual default) or off.
    fn set_permission_override(
        &mut self,
        folders: bool,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = &self.options_form else {
            return;
        };
        let field = if folders {
            form.folder_permissions.clone()
        } else {
            form.file_permissions.clone()
        };
        let text = if !on {
            ""
        } else if folders {
            "755"
        } else {
            "644"
        };
        field.update(cx, |field, cx| field.set_text(text, window, cx));
        self.commit_options(cx);
        cx.notify();
    }

    /// Changes the selected server from a toggle or dropdown.
    fn update_server(&mut self, cx: &mut Context<Self>, update: impl FnOnce(&mut Server)) {
        self.commit_form(cx);
        if let Some(server) = self.selected_server_mut() {
            update(server);
        }
        cx.notify();
    }

    fn add_server(&mut self, kind: ServerType, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_form(cx);
        let name = match kind {
            ServerType::Group => "New group".to_string(),
            _ => format!("New {} server", kind.label()),
        };
        let id = self.unique_id(&name);
        let mut server = Server::new(id.clone(), name, kind);
        server.mappings = vec![Mapping {
            local: String::new(),
            remote: String::new(),
            web: String::new(),
        }];
        self.draft.servers.push(ResolvedServer {
            server,
            shared: false,
        });
        if self.draft.default_id.is_none() {
            self.draft.default_id = Some(id);
        }
        let index = self.draft.servers.len() - 1;
        self.form = None;
        self.select(index, window, cx);
        self.rename_selected(window, cx);
    }

    fn remove_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.selected else {
            return;
        };
        self.form = None;
        let removed = self.draft.servers.remove(index);
        if self.draft.default_id.as_deref() == Some(removed.server.id.as_str()) {
            self.draft.default_id = self.draft.servers.first().map(|s| s.server.id.clone());
        }
        self.selected = None;
        if !self.draft.servers.is_empty() {
            self.select(index.min(self.draft.servers.len() - 1), window, cx);
        }
        cx.notify();
    }

    fn make_default(&mut self, cx: &mut Context<Self>) {
        if let Some(server) = self.selected_server() {
            self.draft.default_id = Some(server.id.clone());
            cx.notify();
        }
    }

    fn set_kind(&mut self, kind: ServerType, cx: &mut Context<Self>) {
        self.commit_form(cx);
        if let Some(server) = self.selected_server_mut() {
            if server.port == server.kind.default_port() {
                server.port = kind.default_port();
            }
            server.kind = kind;
            if kind == ServerType::Sftp && server.auth.is_none() {
                server.auth = Some(SftpAuth::Password);
            }
        }
        cx.notify();
    }

    fn set_auth(&mut self, auth: SftpAuth, cx: &mut Context<Self>) {
        self.commit_form(cx);
        if let Some(server) = self.selected_server_mut() {
            server.auth = Some(auth);
        }
        cx.notify();
    }

    fn add_mapping(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form {
            // PhpStorm starts a new mapping with every field empty.
            form.mappings
                .push(mapping_fields(&Mapping::default(), &self.root, window, cx));
            if let Some([local, _, _]) = form.mappings.last() {
                local.update(cx, |field, cx| field.set_text("", window, cx));
            }
        }
        cx.notify();
    }

    fn remove_mapping(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form
            && index < form.mappings.len()
        {
            form.mappings.remove(index);
        }
        cx.notify();
    }

    /// The password typed into the form, stored for this session (and in the
    /// keychain on Save) so a connection test can use it.
    fn take_password(&self, cx: &App) -> Option<(String, String)> {
        let form = self.form.as_ref()?;
        let password = form.password.read(cx).text(cx);
        let server = self.selected_server()?;
        (!password.is_empty()).then(|| (password_account(server), password))
    }

    fn test_connection(&mut self, cx: &mut Context<Self>) {
        self.commit_form(cx);
        let Some(server) = self.selected_server().cloned() else {
            return;
        };
        let password = self.take_password(cx);
        let credentials = self.credentials.clone();
        let engine = self.test_engine(cx);
        self.test_results = None;
        let task = Tokio::spawn(cx, async move {
            if let Some((account, password)) = password {
                credentials.set(&account, &password, false).await;
            }
            engine.test_connection(&server).await
        });
        self.testing = Some(cx.spawn(async move |this, cx| {
            let steps = task.await.log_err();
            this.update(cx, |this, cx| {
                this.testing = None;
                this.test_results = steps;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// The engine that tests connections and detects the root path. In the
    /// Deployment window it is a separate engine whose questions (passwords,
    /// host keys) are asked in that window.
    fn test_engine(&mut self, cx: &App) -> Arc<Engine> {
        if !self.hosted
            && let Some(engine) = &self.engine
        {
            return engine.clone();
        }
        self.tester
            .get_or_insert_with(|| {
                // `Engine::new` starts its housekeeping task with `tokio::spawn`.
                let _runtime = Tokio::handle(cx).enter();
                Engine::new(&self.root, self.prompter.clone(), self.credentials.clone())
            })
            .clone()
    }

    /// Import from PhpStorm: saves the dialog, then adds PhpStorm's servers
    /// and this project's mappings from its `.idea` folder.
    fn import_from_phpstorm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.apply(window, cx) {
            return;
        }
        let root = self.root.clone();
        let load = cx.background_spawn(async move {
            let setup = deployment::config::phpstorm::load(&root).ok_or_else(|| {
                anyhow::anyhow!("PhpStorm has no deployment servers on this Mac.")
            })?;
            let mut store = ConfigStore::load(&root);
            let total = setup.servers.len();
            let added = store.import_phpstorm(setup)?;
            anyhow::Ok((added, total))
        });
        self._tasks.push(cx.spawn_in(window, async move |this, cx| {
            let result = load.await;
            this.update_in(cx, |this, window, cx| {
                let message = match result {
                    Ok((added, total)) => {
                        this.draft = Draft::load(&ConfigStore::load(&this.root));
                        let index = this
                            .draft
                            .default_id
                            .as_ref()
                            .and_then(|id| {
                                this.draft.servers.iter().position(|r| &r.server.id == id)
                            })
                            .unwrap_or(0);
                        if !this.draft.servers.is_empty() {
                            this.form = None;
                            this.selected = None;
                            this.select(index, window, cx);
                        }
                        if let Some(engine) = &this.engine {
                            engine.reload_config();
                        }
                        if let Some(tester) = &this.tester {
                            tester.reload_config();
                        }
                        let kept = total - added;
                        format!(
                            "Imported {added} of PhpStorm's {total} servers{}. Passwords aren't imported: VEGA asks for each one on the first connection.",
                            if kept > 0 {
                                format!(" ({kept} were already here)")
                            } else {
                                String::new()
                            }
                        )
                    }
                    Err(error) => format!("Couldn't import from PhpStorm: {error}"),
                };
                this.prompter.notify(Level::Info, &message);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Writes the draft to the config (and a typed password to the keychain).
    /// Returns whether it worked.
    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.commit_form(cx);
        let mut store = ConfigStore::load(&self.root);
        if let Err(error) = self.draft.apply(&mut store) {
            self.error = Some(format!("Couldn't save: {error}").into());
            cx.notify();
            return false;
        }
        self.error = None;
        if let Some((account, password)) = self.take_password(cx) {
            let credentials = self.credentials.clone();
            // Without "Save password" it lasts until VEGA quits, as in PhpStorm.
            let remember = self.save_password;
            Tokio::spawn(cx, async move {
                credentials.set(&account, &password, remember).await;
            })
            .detach();
            if remember {
                if let Some(form) = &self.form {
                    form.password
                        .update(cx, |field, cx| field.clear(window, cx));
                }
                self.password_saved = Some(true);
            }
        }
        if let Some(engine) = &self.engine {
            engine.reload_config();
        }
        if let Some(tester) = &self.tester {
            tester.reload_config();
        }
        cx.notify();
        true
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.apply(window, cx) {
            cx.emit(DismissEvent);
        }
    }

    /// Right-click on a server: Add ▸, Delete, Duplicate, Rename, Use as Default.
    fn deploy_server_menu(
        &mut self,
        position: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let is_default = self
            .selected_server()
            .is_some_and(|server| self.draft.default_id.as_deref() == Some(server.id.as_str()));
        let menu = ContextMenu::build(window, cx, move |menu, _, _| {
            let action = |label: &'static str,
                          icon: Option<(IconName, Color)>,
                          run: fn(&mut ServersModal, &mut Window, &mut Context<ServersModal>)| {
                let this = this.clone();
                let entry = ContextMenuEntry::new(label).handler(move |window, cx| {
                    this.update(cx, |modal, cx| run(modal, window, cx)).ok();
                });
                match icon {
                    Some((icon, color)) => entry
                        .icon(icon)
                        .icon_color(color)
                        .icon_position(IconPosition::Start),
                    None => entry,
                }
            };
            let add_this = this.clone();
            menu.submenu_with_icon("Add", IconName::Plus, move |mut menu, _, _| {
                for kind in ADDABLE_TYPES {
                    let this = add_this.clone();
                    let (icon, color) = server_type_icon(kind);
                    if kind == ServerType::Group {
                        menu = menu.separator();
                    }
                    menu = menu.item(
                        ContextMenuEntry::new(kind.label())
                            .icon(icon)
                            .icon_color(color)
                            .icon_position(IconPosition::Start)
                            .handler(move |window, cx| {
                                this.update(cx, |this, cx| this.add_server(kind, window, cx))
                                    .ok();
                            }),
                    );
                }
                menu
            })
            .item(action(
                "Delete",
                Some((IconName::Dash, Color::Error)),
                |modal, window, cx| modal.remove_selected(window, cx),
            ))
            .item(action(
                "Duplicate",
                Some((IconName::Copy, Color::Success)),
                |modal, window, cx| modal.duplicate_selected(window, cx),
            ))
            .item(action("Rename", None, |modal, window, cx| {
                modal.rename_selected(window, cx)
            }))
            .item(
                action("Use as Default", None, |modal, _, cx| {
                    modal.make_default(cx)
                })
                .disabled(is_default),
            )
        });
        window.focus(&menu.focus_handle(cx), cx);
        let subscription = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.context_menu.take();
            cx.notify();
        });
        self.context_menu = Some((menu, position, subscription));
        cx.notify();
    }

    /// Adds a copy of the selected server ("… copy"), selected.
    fn duplicate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_form(cx);
        let Some(resolved) = self
            .selected
            .and_then(|index| self.draft.servers.get(index))
            .cloned()
        else {
            return;
        };
        let mut server = resolved.server;
        server.name = format!("{} copy", server.name);
        server.id = self.unique_id(&server.name);
        self.draft.servers.push(ResolvedServer {
            server,
            shared: resolved.shared,
        });
        let index = self.draft.servers.len() - 1;
        self.form = None;
        self.select(index, window, cx);
    }

    /// PhpStorm's Rename: edits the selected server's name in the list.
    fn rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.selected else {
            return;
        };
        let Some(name) = self.draft.servers.get(index).map(|r| r.server.name.clone()) else {
            return;
        };
        let field = input("Server name", &name, window, cx);
        let focus = field.read(cx).editor().focus_handle(cx);
        let editor = field.read(cx).editor().clone();
        editor.select_all(window, cx);
        window.focus(&focus, cx);
        self.renaming = Some((index, field));
        cx.notify();
    }

    fn finish_rename(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((index, field)) = self.renaming.take() else {
            return;
        };
        let name = field.read(cx).text(cx).trim().to_string();
        if keep && !name.is_empty() {
            if let Some(resolved) = self.draft.servers.get_mut(index) {
                resolved.server.name = name.clone();
            }
            if self.selected == Some(index)
                && let Some(form) = &self.form
            {
                form.name
                    .update(cx, |field, cx| field.set_text(&name, window, cx));
            }
        }
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    fn unique_id(&self, name: &str) -> String {
        let store = ConfigStore::load(&self.root);
        let mut id = store.new_server_id(name);
        while self.draft.servers.iter().any(|s| s.server.id == id) {
            id.push_str("-1");
        }
        id
    }

    fn toggle_member(&mut self, member: String, cx: &mut Context<Self>) {
        self.update_server(cx, |server| {
            if let Some(index) = server.members.iter().position(|id| *id == member) {
                server.members.remove(index);
            } else {
                server.members.push(member);
            }
        });
    }

    fn render_server_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let selected_is_default = self
            .selected_server()
            .is_some_and(|server| self.draft.default_id.as_deref() == Some(server.id.as_str()));
        // PhpStorm: a teal +, a red − and a green ✓ in a circle at the top left, no heading.
        let teal = Color::Custom(gpui::rgb(0x3fb7a9).into());
        let red = Color::Custom(gpui::rgb(0xe06c6c).into());
        let green: gpui::Hsla = gpui::rgb(0xa9c23f).into();
        let can_default = self.selected.is_some() && !selected_is_default;
        let circle_check = div()
            .size(px(15.))
            .rounded_full()
            .border_1()
            .border_color(if can_default {
                green
            } else {
                green.opacity(0.4)
            })
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::new(IconName::Check)
                    .size(IconSize::XSmall)
                    .color(Color::Custom(if can_default {
                        green
                    } else {
                        green.opacity(0.4)
                    })),
            );
        let toolbar = h_flex()
            .gap_1()
            .px_1p5()
            .py_1()
            .child(
                PopoverMenu::new("add-server-menu")
                    .trigger_with_tooltip(
                        IconButton::new("add-server", IconName::Plus)
                            .icon_size(IconSize::Small)
                            .icon_color(teal),
                        Tooltip::text("Add Server"),
                    )
                    .anchor(gpui::Anchor::TopLeft)
                    .menu(move |window, cx| {
                        let this = this.clone();
                        Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                            for kind in ADDABLE_TYPES {
                                let this = this.clone();
                                let (icon, color) = server_type_icon(kind);
                                if kind == ServerType::Group {
                                    menu = menu.separator();
                                }
                                menu = menu.item(
                                    ContextMenuEntry::new(kind.label())
                                        .icon(icon)
                                        .icon_color(color)
                                        .icon_position(IconPosition::Start)
                                        .handler(move |window, cx| {
                                            this.update(cx, |this, cx| {
                                                this.add_server(kind, window, cx)
                                            })
                                            .ok();
                                        }),
                                );
                            }
                            menu.separator().item(
                                ContextMenuEntry::new("Import from PhpStorm…")
                                    .icon(IconName::Download)
                                    .icon_color(Color::Muted)
                                    .icon_position(IconPosition::Start)
                                    .handler(move |window, cx| {
                                        this.update(cx, |this, cx| {
                                            this.import_from_phpstorm(window, cx)
                                        })
                                        .ok();
                                    }),
                            )
                        }))
                    }),
            )
            .child(
                IconButton::new("remove-server", IconName::Dash)
                    .icon_size(IconSize::Small)
                    .icon_color(red)
                    .tooltip(Tooltip::text("Remove Server"))
                    .disabled(self.selected.is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.remove_selected(window, cx))),
            )
            .child(
                ButtonLike::new("default-server")
                    .child(div().p_0p5().child(circle_check))
                    .tooltip(Tooltip::text("Use as Default"))
                    .disabled(!can_default)
                    .on_click(cx.listener(|this, _, _, cx| this.make_default(cx))),
            );

        v_flex()
            .w(rems(17.))
            .h_full()
            .flex_none()
            .border_r_1()
            .border_color(cx.theme().colors().border_variant)
            .child(toolbar)
            .when_some(self.speed_search.as_ref(), |column, (query, _)| {
                let found = self.selected_server().is_some_and(|server| {
                    server.name.to_lowercase().contains(&query.to_lowercase())
                });
                column.child(
                    h_flex()
                        .mx_2()
                        .mb_1()
                        .px_1()
                        .gap_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(cx.theme().colors().border_focused)
                        .child(
                            Icon::new(IconName::MagnifyingGlass)
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                        )
                        .child(
                            Label::new(query.clone())
                                .size(LabelSize::Small)
                                .color(if found { Color::Default } else { Color::Error }),
                        ),
                )
            })
            .child(
                v_flex()
                    .id("deployment-server-list")
                    .track_focus(&self.list_focus)
                    .on_key_down(cx.listener(Self::speed_search_key))
                    .flex_1()
                    .overflow_y_scroll()
                    .pr_1()
                    .children(
                        self.draft
                            .servers
                            .iter()
                            .enumerate()
                            .map(|(index, resolved)| {
                                let server = &resolved.server;
                                if let Some((_, field)) = self
                                    .renaming
                                    .as_ref()
                                    .filter(|(renamed, _)| *renamed == index)
                                {
                                    let (icon, color) = server_type_icon(server.kind);
                                    return h_flex()
                                        .px_2()
                                        .py_0p5()
                                        .gap_1p5()
                                        .child(Icon::new(icon).size(IconSize::Small).color(color))
                                        .child(
                                            div()
                                                .flex_1()
                                                .on_action(cx.listener(
                                                    |this, _: &menu::Confirm, window, cx| {
                                                        this.finish_rename(true, window, cx)
                                                    },
                                                ))
                                                .on_action(cx.listener(
                                                    |this, _: &menu::Cancel, window, cx| {
                                                        this.finish_rename(false, window, cx)
                                                    },
                                                ))
                                                .child(field.clone()),
                                        )
                                        .into_any_element();
                                }
                                let is_default =
                                    self.draft.default_id.as_deref() == Some(server.id.as_str());
                                ListItemButton::new(
                                    index,
                                    server.name.clone(),
                                    server.kind,
                                    is_default,
                                )
                                .markers(
                                    !resolved.shared,
                                    Self::validation_message(server).is_some(),
                                )
                                .selected(!self.showing_options && self.selected == Some(index))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.speed_search = None;
                                    this.select(index, window, cx);
                                    window.focus(&this.list_focus, cx);
                                }))
                                .on_secondary_mouse_down(cx.listener(
                                    move |this, event: &gpui::MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        this.select(index, window, cx);
                                        this.deploy_server_menu(event.position, window, cx);
                                    },
                                ))
                                .into_any_element()
                            }),
                    ),
            )
    }

    fn render_connection(
        &self,
        server: &Server,
        form: &Form,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if server.kind == ServerType::Group {
            return self.render_group(server, form, cx);
        }
        let this = cx.weak_entity();
        let kind_menu = {
            move |window: &mut Window, cx: &mut App| {
                let this = this.clone();
                ContextMenu::build(window, cx, move |mut menu, _, _| {
                    for kind in SWITCHABLE_TYPES {
                        let this = this.clone();
                        let (icon, color) = server_type_icon(kind);
                        menu = menu.item(
                            ContextMenuEntry::new(kind.label())
                                .icon(icon)
                                .icon_color(color)
                                .icon_position(IconPosition::Start)
                                .handler(move |_, cx| {
                                    this.update(cx, |this, cx| this.set_kind(kind, cx)).ok();
                                }),
                        );
                    }
                    menu
                })
            }
        };
        let is_remote = !matches!(server.kind, ServerType::Local | ServerType::InPlace);
        let in_place = server.kind == ServerType::InPlace;
        let is_sftp = server.kind == ServerType::Sftp;
        let is_ftp = server.kind.is_ftp();
        let auth = server.auth.unwrap_or_default();
        let needs_password = !(is_sftp && auth != SftpAuth::Password) && !server.anonymous;
        let shared = self
            .selected
            .and_then(|index| self.draft.servers.get(index))
            .is_some_and(|resolved| resolved.shared);
        let (kind_icon, kind_color) = server_type_icon(server.kind);

        v_flex()
            .w_full()
            .gap_2()
            .child(
                Checkbox::new("visible-only-here", ToggleState::from(!shared))
                    .label("Visible only for this project")
                    .on_click(cx.listener(|this, state: &ToggleState, _, cx| {
                        let only_here = state.selected();
                        if let Some(resolved) = this
                            .selected
                            .and_then(|index| this.draft.servers.get_mut(index))
                        {
                            resolved.shared = !only_here;
                        }
                        cx.notify();
                    })),
            )
            .child(field_row(
                "Type:",
                dialog::combo_box(
                    "server-type",
                    Some((kind_icon, kind_color)),
                    server.kind.label(),
                    Some(rems(16.)),
                    kind_menu, cx),
            ))
            // PhpStorm keeps an SFTP server's host, user and authentication in its
            // SSH configuration: one summary row here, edited in its own dialog.
            .when(is_remote && is_sftp, |column| {
                let summary = if server.host.is_empty() {
                    String::new()
                } else {
                    format!(
                        "{}{}:{}",
                        if server.username.is_empty() {
                            String::new()
                        } else {
                            format!("{}@", server.username)
                        },
                        server.host,
                        server.port.unwrap_or(22)
                    )
                };
                let auth_word = match auth {
                    SftpAuth::Password => "password",
                    SftpAuth::Key => "key",
                    SftpAuth::Agent => "agent",
                    SftpAuth::Openssh => "OpenSSH config",
                };
                let colors = cx.theme().colors();
                column.child(field_row(
                    "SSH configuration:",
                    h_flex()
                        .gap_1()
                        .child(
                            h_flex()
                                .id("ssh-configuration")
                                .flex_1()
                                .min_w_0()
                                .h(px(28.))
                                .px_2()
                                .gap_1p5()
                                .rounded_md()
                                .border_1()
                                .border_color(colors.border)
                                .bg(colors.editor_background)
                                .cursor_pointer()
                                .child(if summary.is_empty() {
                                    Label::new("<none>").color(Color::Muted)
                                } else {
                                    Label::new(summary).truncate()
                                })
                                .child(
                                    Label::new(auth_word)
                                        .size(LabelSize::XSmall)
                                        .color(Color::Muted),
                                )
                                .child(div().flex_1())
                                .child(
                                    Icon::new(IconName::ChevronDown)
                                        .size(IconSize::Small)
                                        .color(Color::Muted),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.ssh_dialog_open = true;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("edit-ssh-configuration", "…")
                                .style(ButtonStyle::Outlined)
                                .tooltip(Tooltip::text("SSH Configuration"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.ssh_dialog_open = true;
                                    cx.notify();
                                })),
                        ),
                ))
            })
            .when(is_remote && !is_sftp, |column| {
                column
                    .child(field_row(
                        "Host:",
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(form.host.clone()))
                            .child(Label::new("Port:"))
                            .child(div().w(rems(5.5)).flex_none().child(form.port.clone())),
                    ))
                    .child(field_row(
                        "Username:",
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .max_w(rems(18.))
                                    .child(form.username.clone()),
                            )
                            .when(is_ftp || server.kind == ServerType::Webdav, |row| {
                                row.child(
                                    Checkbox::new(
                                        "ftp-anonymous",
                                        ToggleState::from(server.anonymous),
                                    )
                                    .label("Login as anonymous")
                                    .on_click(cx.listener(
                                        |this, state: &ToggleState, _, cx| {
                                            let checked = state.selected();
                                            this.update_server(cx, |server| {
                                                server.anonymous = checked
                                            });
                                        },
                                    )),
                                )
                            }),
                    ))
                    .when(needs_password, |column| {
                        column.child(self.render_password_row(form, cx))
                    })
            })
            .when(!in_place, |column| {
                column
                    // PhpStorm has no Test Connection for a local or mounted folder.
                    .when(is_remote, |column| column.child(field_row(
                        "",
                        v_flex()
                            .gap_1()
                            .items_start()
                            .child(
                                dialog::secondary_button(
                                    "test-connection",
                                    if self.testing.is_some() {
                                        "Testing…"
                                    } else {
                                        "Test Connection"
                                    },
                                    cx,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if this.testing.is_none() {
                                        this.test_connection(cx)
                                    }
                                })),
                            ),
                    )))
                    .child(div().h_2())
                    .child(field_row(
                        if is_remote { "Root path:" } else { "Folder:" },
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(form.root_path.clone()))
                            .child(
                                IconButton::new("browse-root", IconName::Folder)
                                    .icon_size(IconSize::Small)
                                    .tooltip(Tooltip::text(if is_remote {
                                        "Choose Root Path…"
                                    } else {
                                        "Choose Folder…"
                                    }))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if is_remote {
                                            this.open_remote_chooser(
                                                PickTarget::RootPath,
                                                window,
                                                cx,
                                            )
                                        } else {
                                            this.browse_root_folder(window, cx)
                                        }
                                    })),
                            )
                            .when(is_remote, |row| {
                                row.child(
                                    IconButton::new("root-path-help", IconName::CircleHelp)
                                        .icon_size(IconSize::Small)
                                        .icon_color(Color::Error)
                                        .tooltip(Tooltip::text(
                                            "The server folder that deployment paths in Mappings start from.",
                                        )),
                                )
                            })
                            .when(is_remote && server.kind != ServerType::Webdav, |row| {
                                row.child(
                                    dialog::secondary_button("autodetect-root", "Autodetect", cx)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.autodetect_root(window, cx)
                                        })),
                                )
                            }),
                    ))
            })
            .child(field_row(
                "Web server URL:",
                h_flex()
                    .gap_1()
                    .child(div().flex_1().child(form.web_url.clone()))
                    .child(
                        IconButton::new("open-web-url", IconName::ArrowUpRight)
                            .icon_size(IconSize::Small)
                            .tooltip(Tooltip::text("Open in Browser"))
                            .on_click(cx.listener(|this, _, _, cx| this.open_web_url(cx))),
                    ),
            ))
            // PhpStorm's two SFTP options; VEGA's engine has neither yet, so they
            // show greyed out rather than pretend to work.
            .when(is_sftp, |column| {
                column
                    .child(div().h_1())
                    .child(
                        h_flex()
                            .id("sftp-rsync")
                            .gap_2()
                            .child(
                                Checkbox::new("sftp-use-rsync", ToggleState::Unselected)
                                    .label("Use rsync for download/upload/sync")
                                    .disabled(true),
                            )
                            .child(Label::new("Rsync Settings").color(Color::Disabled))
                            .tooltip(Tooltip::text("VEGA doesn't transfer with rsync yet.")),
                    )
                    .child(
                        div()
                            .id("sftp-sudo")
                            .child(
                                Checkbox::new("sftp-use-sudo", ToggleState::Unselected)
                                    .label("Use sudo to run SFTP server")
                                    .disabled(true),
                            )
                            .tooltip(Tooltip::text("VEGA can't run the SFTP server with sudo yet.")),
                    )
            })
            .when_some(Self::validation_message(server), |column, message| {
                column.child(
                    h_flex()
                        .pt_2()
                        .gap_1p5()
                        .child(
                            Icon::new(IconName::Warning)
                                .size(IconSize::Small)
                                .color(Color::Warning),
                        )
                        .child(Label::new(message)),
                )
            })
            .when(server.kind != ServerType::Local, |column| {
                column
                    .child(
                        h_flex()
                            .id("advanced-toggle")
                            .pt_4()
                            .gap_1()
                            .cursor_pointer()
                            .child(
                                Disclosure::new("advanced-disclosure", self.advanced_open)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.advanced_open = !this.advanced_open;
                                        cx.notify();
                                    })),
                            )
                            .child(Label::new("Advanced"))
                            .child(div().flex_1().h_px().bg(cx.theme().colors().border_variant))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.advanced_open = !this.advanced_open;
                                cx.notify();
                            })),
                    )
                    .when(self.advanced_open, |column| {
                        column.child(self.render_advanced(server, form, cx))
                    })
            })
            .into_any_element()
    }

    /// Deployment › Options: settings for every server of this project.
    fn render_options(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = &self.options_form else {
            return div().into_any_element();
        };
        let options = &self.draft.options;
        let this = cx.weak_entity();
        fn menu<T: Copy + 'static>(
            this: WeakEntity<ServersModal>,
            choices: &'static [(T, &'static str)],
            set: fn(&mut Options, T),
            window: &mut Window,
            cx: &mut App,
        ) -> Entity<ContextMenu> {
            ContextMenu::build(window, cx, move |mut menu, _, _| {
                for (value, label) in choices {
                    let this = this.clone();
                    let value = *value;
                    menu = menu.entry(*label, None, move |_, cx| {
                        this.update(cx, |this, cx| {
                            this.update_options(cx, |options| set(options, value))
                        })
                        .ok();
                    });
                }
                menu
            })
        }
        let check = |id: &'static str,
                     label: &'static str,
                     checked: bool,
                     disabled: bool,
                     set: fn(&mut Options, bool),
                     cx: &mut Context<Self>| {
            Checkbox::new(id, ToggleState::from(checked))
                .label(label)
                .disabled(disabled)
                .on_click(cx.listener(move |this, state: &ToggleState, _, cx| {
                    let checked = state.selected();
                    this.update_options(cx, |options| set(options, checked));
                }))
        };
        let auto_off = options.auto_upload == AutoUpload::Never;
        let no_overwrite_check = options.warn_on_newer_remote == OverwriteCheck::None;
        let permission_row = |id: &'static str,
                              label: &'static str,
                              folders: bool,
                              field: &Entity<InputField>,
                              cx: &mut Context<Self>| {
            let text = field.read(cx).text(cx);
            let mode = deployment::config::parse_mode(&text);
            let on = !text.trim().is_empty();
            // PhpStorm: "☐ Override default permissions on files:" and the value
            // ("(none)" while off) on the right.
            let border = cx.theme().colors().border_variant;
            h_flex()
                .w_full()
                .gap_3()
                .child(
                    div().w(rems(17.)).flex_none().child(
                        Checkbox::new(id, ToggleState::from(on))
                            .label(label)
                            .on_click(cx.listener(move |this, state: &ToggleState, window, cx| {
                                this.set_permission_override(folders, state.selected(), window, cx)
                            })),
                    ),
                )
                .child(if on {
                    h_flex()
                        .gap_2()
                        .child(div().w(rems(5.)).child(field.clone()))
                        .child(
                            Label::new(
                                mode.map(crate::remote_host_panel::format_permissions)
                                    .unwrap_or_else(|| "invalid".into()),
                            )
                            .buffer_font(cx)
                            .color(if mode.is_some() {
                                Color::Muted
                            } else {
                                Color::Error
                            }),
                        )
                        .into_any_element()
                } else {
                    h_flex()
                        .w(rems(10.))
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .border_1()
                        .border_color(border)
                        .child(Label::new("(none)").color(Color::Disabled))
                        .child(div().flex_1())
                        .child(
                            Icon::new(IconName::Folder)
                                .size(IconSize::Small)
                                .color(Color::Disabled),
                        )
                        .into_any_element()
                })
        };

        let radio = |id: &'static str,
                     label: &'static str,
                     selected: bool,
                     value: bool,
                     cx: &mut Context<Self>| {
            let colors = cx.theme().colors();
            h_flex()
                .id(id)
                .gap_1p5()
                .cursor_pointer()
                .child(
                    div()
                        .size(px(14.))
                        .rounded_full()
                        .border_1()
                        .border_color(if selected {
                            colors.border_focused
                        } else {
                            colors.border
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(selected, |circle| {
                            circle.bg(colors.border_focused).child(
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(colors.editor_background),
                            )
                        }),
                )
                .child(Label::new(label))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.update_options(cx, |o| o.preserve_original_permissions = value)
                }))
        };
        let indented = |child: AnyElement| div().pl_5().child(child).into_any_element();

        // PhpStorm's Options dialog, row for row and in its order.
        v_flex()
            .w_full()
            .gap_2p5()
            .child(wide_row("Exclude items by name:", form.exclude_names.clone()))
            .child(
                div().pl(rems(17.75)).child(
                    Label::new("use ; as delimiter, * and ? as wildcards")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                ),
            )
            .child(wide_row(
                "Operations logging:",
                dialog::combo_box(
                    "logging",
                    None,
                    choice_label(&LOG_LEVELS, &options.logging),
                    Some(rems(8.)),
                    {
                        let this = this.clone();
                        move |window, cx| {
                            menu(this.clone(), &LOG_LEVELS, |o, v| o.logging = v, window, cx)
                        }
                    },
                    cx,
                ),
            ))
            .child(check(
                "overwrite-up-to-date",
                "Overwrite up-to-date files",
                options.overwrite_up_to_date,
                false,
                |o, v| o.overwrite_up_to_date = v,
                cx,
            ))
            .child(check(
                "temp-file",
                "Use a temporary file during upload",
                options.use_temp_file,
                false,
                |o, v| o.use_temp_file = v,
                cx,
            ))
            .child(check(
                "preserve-timestamps",
                "Preserve file timestamps",
                options.preserve_timestamps,
                false,
                |o, v| o.preserve_timestamps = v,
                cx,
            ))
            .child(check(
                "delete-missing",
                "Delete target items when source ones do not exist (when transferring from Project view or Remote Host view)",
                options.delete_missing_target,
                false,
                |o, v| o.delete_missing_target = v,
                cx,
            ))
            .child(check(
                "confirm-remote-delete",
                "Confirm deleting remote files (except rsync)",
                options.confirm_remote_delete,
                false,
                |o, v| o.confirm_remote_delete = v,
                cx,
            ))
            .child(check(
                "empty-dirs",
                "Create empty directories",
                options.create_empty_directories,
                false,
                |o, v| o.create_empty_directories = v,
                cx,
            ))
            .child(check(
                "prompt-local",
                "Prompt when overwriting or deleting local items",
                options.prompt_overwrite_local,
                false,
                |o, v| o.prompt_overwrite_local = v,
                cx,
            ))
            .child(check(
                "confirm-upload",
                "Confirm uploading files",
                options.confirm_upload,
                false,
                |o, v| o.confirm_upload = v,
                cx,
            ))
            .child(long_row(
                "Upload changed files automatically to the default server",
                dialog::combo_box(
                    "auto-upload",
                    None,
                    choice_label(&AUTO_UPLOAD, &options.auto_upload),
                    Some(rems(17.)),
                    {
                        let this = this.clone();
                        move |window, cx| {
                            menu(
                                this.clone(),
                                &AUTO_UPLOAD,
                                |o, v| o.auto_upload = v,
                                window,
                                cx,
                            )
                        }
                    },
                    cx,
                ),
            ))
            .child(indented(
                h_flex()
                    .gap_1()
                    .child(check(
                        "skip-external",
                        "Skip external changes",
                        options.skip_external_changes,
                        auto_off,
                        |o, v| o.skip_external_changes = v,
                        cx,
                    ))
                    .child(
                        IconButton::new("skip-external-help", IconName::CircleHelp)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Error)
                            .tooltip(Tooltip::text(
                                "Changes made outside the editor (VCS checkout, scripts, file watchers) aren't uploaded automatically.",
                            )),
                    )
                    .into_any_element(),
            ))
            .child(indented(
                check(
                    "delete-remote-on-delete",
                    "Delete remote files when local are deleted",
                    options.delete_remote_on_local_delete,
                    auto_off,
                    |o, v| o.delete_remote_on_local_delete = v,
                    cx,
                )
                .into_any_element(),
            ))
            .child(long_row(
                "Preserve original file permissions",
                h_flex()
                    .gap_4()
                    .child(radio(
                        "preserve-permissions-no",
                        "No",
                        !options.preserve_original_permissions,
                        false,
                        cx,
                    ))
                    .child(radio(
                        "preserve-permissions-yes",
                        "Yes",
                        options.preserve_original_permissions,
                        true,
                        cx,
                    )),
            ))
            .child(permission_row(
                "override-file-permissions",
                "Override default permissions on files:",
                false,
                &form.file_permissions,
                cx,
            ))
            .child(permission_row(
                "override-folder-permissions",
                "Override default permissions on folders:",
                true,
                &form.folder_permissions,
                cx,
            ))
            .child(long_row(
                "Warn when uploading over newer file:",
                dialog::combo_box(
                    "warn-newer",
                    None,
                    choice_label(&OVERWRITE_CHECKS, &options.warn_on_newer_remote),
                    Some(rems(17.)),
                    {
                        let this = this.clone();
                        move |window, cx| {
                            menu(
                                this.clone(),
                                &OVERWRITE_CHECKS,
                                |o, v| o.warn_on_newer_remote = v,
                                window,
                                cx,
                            )
                        }
                    },
                    cx,
                ),
            ))
            .child(indented(
                check(
                    "notify-remote",
                    "Notify of remote changes",
                    options.notify_remote_changes,
                    no_overwrite_check,
                    |o, v| o.notify_remote_changes = v,
                    cx,
                )
                .into_any_element(),
            ))
            // VEGA's own options, after PhpStorm's.
            .child(div().h_2())
            .child(wide_row(
                "After commit, upload changed files to:",
                dialog::combo_box(
                    "upload-after-commit",
                    None,
                    options
                        .upload_after_commit
                        .as_ref()
                        .map(|id| {
                            self.draft
                                .servers
                                .iter()
                                .find(|resolved| resolved.server.id == *id)
                                .map_or_else(|| id.clone(), |resolved| resolved.server.name.clone())
                        })
                        .unwrap_or_else(|| "Don't upload".to_string()),
                    Some(rems(16.)),
                    {
                        let servers: Vec<(String, String)> = self
                            .draft
                            .servers
                            .iter()
                            .map(|resolved| &resolved.server)
                            .filter(|server| {
                                server.kind.transfers() || server.kind == ServerType::Group
                            })
                            .map(|server| (server.id.clone(), server.name.clone()))
                            .collect();
                        move |window, cx| {
                            let this = this.clone();
                            let servers = servers.clone();
                            ContextMenu::build(window, cx, move |mut menu, _, _| {
                                let choices = std::iter::once((None, "Don't upload".to_string()))
                                    .chain(
                                        servers
                                            .iter()
                                            .map(|(id, name)| (Some(id.clone()), name.clone())),
                                    );
                                for (id, label) in choices {
                                    let this = this.clone();
                                    menu = menu.entry(label, None, move |_, cx| {
                                        let id = id.clone();
                                        this.update(cx, |this, cx| {
                                            this.update_options(cx, |options| {
                                                options.upload_after_commit = id
                                            })
                                        })
                                        .ok();
                                    });
                                }
                                menu
                            })
                        }
                    },
                    cx,
                ),
            ))
            .child(wide_row(
                "Parallel transfers (1–16):",
                div().w(rems(5.)).child(form.concurrency.clone()),
            ))
            .into_any_element()
    }

    /// A server group: its name and which servers it deploys to.
    fn render_group(&self, server: &Server, _form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let candidates: Vec<(String, String, ServerType)> = self
            .draft
            .servers
            .iter()
            .map(|resolved| &resolved.server)
            .filter(|candidate| candidate.kind != ServerType::Group)
            .map(|candidate| (candidate.id.clone(), candidate.name.clone(), candidate.kind))
            .collect();
        let (icon, color) = server_type_icon(ServerType::Group);
        v_flex()
            .gap_2()
            .child(field_row(
                "Type:",
                h_flex()
                    .gap_1p5()
                    .child(Icon::new(icon).size(IconSize::Small).color(color))
                    .child(Label::new("Server Group")),
            ))
            .child(
                Label::new("Uploads and downloads to this group go to every server checked below.")
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            )
            .child(
                v_flex()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().colors().border_variant)
                    .when(candidates.is_empty(), |list| {
                        list.child(Label::new("Add servers first.").color(Color::Muted))
                    })
                    .children(candidates.into_iter().enumerate().map(
                        |(index, (id, name, kind))| {
                            let (icon, color) = server_type_icon(kind);
                            let checked = server.members.contains(&id);
                            h_flex()
                                .gap_1p5()
                                .child(
                                    Checkbox::new(
                                        ("group-member", index),
                                        ToggleState::from(checked),
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| this.toggle_member(id.clone(), cx),
                                    )),
                                )
                                .child(Icon::new(icon).size(IconSize::Small).color(color))
                                .child(Label::new(name))
                        },
                    )),
            )
            .into_any_element()
    }

    /// PhpStorm's Mappings tab: three fields for one mapping; a table with
    /// + and − once there are several.
    fn render_mappings(&self, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let server = self.selected_server();
        let root = server
            .map(|server| server.root_path.clone())
            .filter(|root| !root.is_empty())
            .unwrap_or_else(|| "/".into());
        let web = server
            .map(|server| server.web_url.clone())
            .unwrap_or_default();
        let help = v_flex()
            .child(
                Label::new(format!(
                    "Local path is absolute. Deployment path is relative to the server root path ({root})."
                ))
                .size(LabelSize::Small)
                .color(Color::Muted),
            )
            .when(!web.is_empty(), |notes| {
                notes.child(
                    Label::new(format!("Web path is relative to the web server URL ({web})."))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
            });
        let path_field = |id: (&'static str, usize),
                          field: &Entity<InputField>,
                          tooltip: &'static str,
                          on_browse: Box<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)>,
                          cx: &mut Context<Self>| {
            h_flex()
                .gap_1()
                .child(div().flex_1().min_w_0().child(field.clone()))
                .child(
                    IconButton::new(id, IconName::Folder)
                        .icon_size(IconSize::Small)
                        .tooltip(Tooltip::text(tooltip))
                        .on_click(
                            cx.listener(move |this, _, window, cx| on_browse(this, window, cx)),
                        ),
                )
        };

        if form.mappings.len() <= 1 {
            let Some([local, remote, web_field]) = form.mappings.first() else {
                return v_flex()
                    .pt_1()
                    .gap_2()
                    .child(help)
                    .child(
                        h_flex().child(
                            Button::new("add-mapping", "Add New Mapping")
                                .style(ButtonStyle::Outlined)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.add_mapping(window, cx)),
                                ),
                        ),
                    )
                    .into_any_element();
            };
            return v_flex()
                .pt_1()
                .gap_2()
                .child(field_row(
                    "Local path:",
                    path_field(
                        ("browse-local", 0),
                        local,
                        "Choose Local Path",
                        Box::new(|this, window, cx| this.browse_local_path(0, window, cx)),
                        cx,
                    ),
                ))
                .child(field_row(
                    "Deployment path:",
                    path_field(
                        ("browse-remote", 0),
                        remote,
                        "Choose Deployment Path",
                        Box::new(|this, window, cx| this.browse_deployment_path(0, window, cx)),
                        cx,
                    ),
                ))
                .child(field_row("Web path:", web_field.clone()))
                .child(help)
                .child(
                    h_flex().child(
                        Button::new("add-mapping", "Add New Mapping")
                            .style(ButtonStyle::Outlined)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_mapping(window, cx)),
                            ),
                    ),
                )
                .into_any_element();
        }

        let colors = cx.theme().colors();
        let teal = Color::Custom(gpui::rgb(0x3fb7a9).into());
        let selected_bg: gpui::Hsla = gpui::rgb(PHPSTORM_SELECTION).into();
        let missing_local = form
            .mappings
            .iter()
            .any(|[local, _, _]| local.read(cx).text(cx).trim().is_empty());
        let header = |label: &'static str| {
            div()
                .flex_1()
                .min_w_0()
                .px_1()
                .child(Label::new(label).size(LabelSize::Small).color(Color::Muted))
        };
        v_flex()
            .pt_1()
            .gap_1()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        IconButton::new("add-mapping", IconName::Plus)
                            .icon_size(IconSize::Small)
                            .icon_color(teal)
                            .tooltip(Tooltip::text("Add New Mapping"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_mapping(window, cx)),
                            ),
                    )
                    .child(
                        IconButton::new("remove-mapping", IconName::Dash)
                            .icon_size(IconSize::Small)
                            .disabled(self.mapping_selected.is_none())
                            .tooltip(Tooltip::text("Remove Mapping"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(index) = this.mapping_selected.take() {
                                    this.remove_mapping(index, cx);
                                }
                            })),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .pl_6()
                    .py_0p5()
                    .border_b_1()
                    .border_color(colors.border_variant)
                    .child(header("Local Path"))
                    .child(header("Deployment Path"))
                    .child(header("Web Path")),
            )
            .children(
                form.mappings
                    .iter()
                    .enumerate()
                    .map(|(index, [local, remote, web])| {
                        let incomplete = local.read(cx).text(cx).trim().is_empty();
                        h_flex()
                            .id(("mapping-row", index))
                            .gap_1()
                            .py_0p5()
                            .rounded_sm()
                            .when(self.mapping_selected == Some(index), |row| {
                                row.bg(selected_bg)
                            })
                            .child(div().w_5().flex_none().flex().justify_center().when(
                                incomplete,
                                |cell| {
                                    cell.child(
                                        Icon::new(IconName::Warning)
                                            .size(IconSize::Small)
                                            .color(Color::Warning),
                                    )
                                },
                            ))
                            .child(div().flex_1().min_w_0().child(local.clone()))
                            .child(div().flex_1().min_w_0().child(remote.clone()))
                            .child(div().flex_1().min_w_0().child(web.clone()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.mapping_selected = Some(index);
                                cx.notify();
                            }))
                    }),
            )
            .child(div().h_2())
            .child(help)
            .when(missing_local, |column| {
                column.child(
                    h_flex()
                        .pt_2()
                        .gap_1p5()
                        .child(
                            Icon::new(IconName::Warning)
                                .size(IconSize::Small)
                                .color(Color::Warning),
                        )
                        .child(Label::new("Local path is not specified.")),
                )
            })
            .into_any_element()
    }

    /// PhpStorm's Excluded Paths tab: + (Deployment Path, Local Path) and −
    /// above a read-only list of folders with their icons.
    fn render_excluded(&self, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.weak_entity();
        let teal = Color::Custom(gpui::rgb(0x3fb7a9).into());
        let server_kind = self.selected_server().map(|server| server.kind);
        let toolbar = h_flex()
            .gap_1()
            .child(
                PopoverMenu::new("add-excluded-menu")
                    .trigger_with_tooltip(
                        IconButton::new("add-excluded", IconName::Plus)
                            .icon_size(IconSize::Small)
                            .icon_color(teal),
                        Tooltip::text("Add"),
                    )
                    .anchor(gpui::Anchor::TopLeft)
                    .menu(move |window, cx| {
                        let this = this.clone();
                        let (server_icon, server_color) =
                            server_type_icon(server_kind.unwrap_or_default());
                        Some(ContextMenu::build(window, cx, move |menu, _, _| {
                            let add = |side: ExcludedSide| {
                                let this = this.clone();
                                move |window: &mut Window, cx: &mut App| {
                                    this.update(cx, |this, cx| this.add_excluded(side, window, cx))
                                        .ok();
                                }
                            };
                            menu.item(
                                ContextMenuEntry::new("Deployment Path")
                                    .icon(server_icon)
                                    .icon_color(server_color)
                                    .icon_position(IconPosition::Start)
                                    .handler(add(ExcludedSide::Deployment)),
                            )
                            .item(
                                ContextMenuEntry::new("Local Path")
                                    .icon(IconName::Folder)
                                    .icon_color(Color::Muted)
                                    .icon_position(IconPosition::Start)
                                    .handler(add(ExcludedSide::Local)),
                            )
                        }))
                    }),
            )
            .child(
                IconButton::new("remove-excluded", IconName::Dash)
                    .icon_size(IconSize::Small)
                    .disabled(self.excluded_selected.is_none())
                    .tooltip(Tooltip::text("Remove"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(index) = this.excluded_selected.take() {
                            this.remove_excluded(index, cx);
                        }
                    })),
            );
        let colors = cx.theme().colors();
        let selected_bg: gpui::Hsla = gpui::rgb(PHPSTORM_SELECTION).into();
        let list = if form.excluded.is_empty() {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_1()
                .py_8()
                .child(Label::new("No excluded paths added.").color(Color::Muted))
                .child(
                    Button::new("add-first-excluded", "Add excluded path")
                        .style(ButtonStyle::Transparent)
                        .color(Color::Accent)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.add_excluded(ExcludedSide::Local, window, cx)
                        })),
                )
                .into_any_element()
        } else {
            v_flex()
                .children(
                    form.excluded
                        .iter()
                        .enumerate()
                        .map(|(index, (side, field))| {
                            let text = field.read(cx).text(cx);
                            let shown = match side {
                                ExcludedSide::Local if !text.starts_with('/') => {
                                    self.root.join(&text).to_string_lossy().into_owned()
                                }
                                _ => text,
                            };
                            let (icon, color) = match side {
                                ExcludedSide::Local => (IconName::Folder, Color::Muted),
                                ExcludedSide::Deployment => {
                                    server_type_icon(server_kind.unwrap_or_default())
                                }
                            };
                            h_flex()
                                .id(("excluded-row", index))
                                .px_1p5()
                                .py_0p5()
                                .gap_1p5()
                                .rounded_sm()
                                .when(self.excluded_selected == Some(index), |row| {
                                    row.bg(selected_bg)
                                })
                                .child(Icon::new(icon).size(IconSize::Small).color(color))
                                .child(Label::new(shown).truncate())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.excluded_selected = Some(index);
                                    cx.notify();
                                }))
                        }),
                )
                .into_any_element()
        };
        v_flex()
            .gap_1()
            .min_h(rems(20.))
            .child(toolbar)
            .child(div().h_px().bg(colors.border_variant))
            .child(div().flex_1().child(list))
            .child(
                Label::new(
                    "Any matching file, directory or its child are excluded from download and upload",
                )
                .size(LabelSize::Small)
                .color(Color::Muted),
            )
            .into_any_element()
    }

    fn render_advanced(&self, server: &Server, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let kind = server.kind;
        let is_sftp = kind == ServerType::Sftp;
        let is_ftp = kind.is_ftp();
        let is_ftps = matches!(kind, ServerType::Ftps | ServerType::FtpsImplicit);
        let is_webdav = kind == ServerType::Webdav;
        let uses_tls = is_ftps || is_webdav;

        let this = cx.weak_entity();
        fn menu<T: Copy + 'static>(
            this: WeakEntity<ServersModal>,
            options: &'static [(T, &'static str)],
            set: fn(&mut Server, T),
            window: &mut Window,
            cx: &mut App,
        ) -> Entity<ContextMenu> {
            ContextMenu::build(window, cx, move |mut menu, _, _| {
                for (value, label) in options {
                    let this = this.clone();
                    let value = *value;
                    menu = menu.entry(*label, None, move |_, cx| {
                        this.update(cx, |this, cx| {
                            this.update_server(cx, |server| set(server, value))
                        })
                        .ok();
                    });
                }
                menu
            })
        }
        let checkbox = |id: &'static str,
                        label: &'static str,
                        checked: bool,
                        set: fn(&mut Server, bool),
                        cx: &mut Context<Self>| {
            Checkbox::new(id, ToggleState::from(checked))
                .label(label)
                .on_click(cx.listener(move |this, state: &ToggleState, _, cx| {
                    let checked = state.selected();
                    this.update_server(cx, |server| set(server, checked));
                }))
        };

        v_flex()
            .gap_2()
            .pl_1()
            // PhpStorm's SFTP Advanced: connections, keep-alive (set in the SSH
            // configuration, so greyed out here) and encoding; hidden files is VEGA's.
            .when(is_sftp, |column| {
                column
                    .child(wide_row(
                        "Number of connections:",
                        div().w(rems(6.)).child(form.max_connections.clone()),
                    ))
                    .child(
                        h_flex()
                            .id("sftp-keep-alive")
                            .gap_2()
                            .child(
                                div().w(rems(17.)).flex_none().child(
                                    Checkbox::new("sftp-keep-alive-check", ToggleState::Unselected)
                                        .label("Send keep-alive messages each")
                                        .disabled(true),
                                ),
                            )
                            .child(Label::new("seconds").color(Color::Disabled))
                            .tooltip(Tooltip::text("Set it in the SSH configuration.")),
                    )
                    .child(wide_row(
                        "Encoding for client-server communication:",
                        Label::new("UTF-8").color(Color::Muted),
                    ))
                    .child(checkbox(
                        "sftp-hidden-files",
                        "Show and process hidden files",
                        server.show_hidden_files,
                        |server, checked| server.show_hidden_files = checked,
                        cx,
                    ))
            })
            .when(is_ftp, |column| {
                column
                    .child(checkbox(
                        "ftp-passive",
                        "Passive mode",
                        server.passive,
                        |server, checked| server.passive = checked,
                        cx,
                    ))
                    .child(checkbox(
                        "ftp-hidden-files",
                        "Show and process hidden files",
                        server.show_hidden_files,
                        |server, checked| server.show_hidden_files = checked,
                        cx,
                    ))
                    .child(Label::new("Use LIST command:"))
                    .child(div().pl_4().child(checkbox(
                        "ftp-use-list",
                        "Instead of MLSD",
                        server.use_list,
                        |server, checked| server.use_list = checked,
                        cx,
                    )))
                    .child(wide_row(
                        "Number of connections:",
                        div().w(rems(6.)).child(form.max_connections.clone()),
                    ))
                    .child(wide_row(
                        "Encoding for client-server communication:",
                        dialog::combo_box(
                            "ftp-encoding",
                            None,
                            choice_label(&ENCODINGS, &encoding_choice(server.encoding.as_deref())),
                            Some(rems(16.)),
                            {
                                let this = this.clone();
                                move |window, cx| {
                                    menu(
                                        this.clone(),
                                        &ENCODINGS,
                                        |server, encoding| {
                                            server.encoding = encoding.map(str::to_string)
                                        },
                                        window,
                                        cx,
                                    )
                                }
                            },
                            cx,
                        ),
                    ))
                    .child(wide_row(
                        "Keep-alive command:",
                        form.keep_alive_command.clone(),
                    ))
            })
            .when(is_ftps, |column| {
                let protection = server.data_protection.unwrap_or_default();
                let implicit = kind == ServerType::FtpsImplicit;
                column
                    .child(wide_row(
                        "TLS:",
                        dialog::combo_box(
                            "ftps-tls",
                            None,
                            if implicit { "Implicit" } else { "Explicit" },
                            Some(rems(16.)),
                            {
                                let this = this.clone();
                                move |window, cx| {
                                    let this = this.clone();
                                    ContextMenu::build(window, cx, move |menu, _, _| {
                                        let pick = |kind: ServerType| {
                                            let this = this.clone();
                                            move |_: &mut Window, cx: &mut App| {
                                                this.update(cx, |this, cx| this.set_kind(kind, cx))
                                                    .ok();
                                            }
                                        };
                                        menu.entry("Explicit", None, pick(ServerType::Ftps)).entry(
                                            "Implicit (deprecated)",
                                            None,
                                            pick(ServerType::FtpsImplicit),
                                        )
                                    })
                                }
                            },
                            cx,
                        ),
                    ))
                    .child(wide_row(
                        "Data channel protection level:",
                        dialog::combo_box(
                            "data-protection",
                            None,
                            choice_label(&DATA_PROTECTION, &protection),
                            Some(rems(16.)),
                            {
                                let this = this.clone();
                                move |window, cx| {
                                    menu(
                                        this.clone(),
                                        &DATA_PROTECTION,
                                        |server, protection| {
                                            server.data_protection = Some(protection)
                                        },
                                        window,
                                        cx,
                                    )
                                }
                            },
                            cx,
                        ),
                    ))
            })
            .when(is_webdav, |column| {
                let auth = server.webdav_auth.unwrap_or_default();
                column.child(wide_row(
                    "Authentication:",
                    dialog::combo_box(
                        "webdav-auth",
                        None,
                        choice_label(&WEBDAV_AUTH, &auth),
                        Some(rems(16.)),
                        {
                            let this = this.clone();
                            move |window, cx| {
                                menu(
                                    this.clone(),
                                    &WEBDAV_AUTH,
                                    |server, auth| server.webdav_auth = Some(auth),
                                    window,
                                    cx,
                                )
                            }
                        },
                        cx,
                    ),
                ))
            })
            .when(uses_tls, |column| {
                column
                    .child(checkbox(
                        "disable-tls13",
                        "Disable TLS 1.3 (for servers that fail the handshake)",
                        server.disable_tls13,
                        |server, checked| server.disable_tls13 = checked,
                        cx,
                    ))
                    .child(checkbox(
                        "allow-untrusted-certificate",
                        "Ask to trust certificates that aren't signed by a known authority",
                        server.allow_untrusted_certificate,
                        |server, checked| server.allow_untrusted_certificate = checked,
                        cx,
                    ))
                    .child(wide_row(
                        "Trusted certificate:",
                        form.trusted_fingerprint.clone(),
                    ))
            })
            .when(!is_sftp && !is_ftp, |column| {
                column.child(wide_row(
                    "Number of connections:",
                    div().w(rems(6.)).child(form.max_connections.clone()),
                ))
            })
            .into_any_element()
    }

    /// PhpStorm's password row: the field and "Save password", or "Password
    /// saved permanently · Reset" once it is in the keychain.
    fn render_password_row(&self, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        if self.password_saved == Some(true) {
            return field_row(
                "",
                h_flex()
                    .gap_2()
                    .child(Label::new("Password saved permanently"))
                    .child(
                        Button::new("reset-password", "Reset")
                            .style(ButtonStyle::Transparent)
                            .color(Color::Accent)
                            .on_click(cx.listener(|this, _, _, cx| this.reset_password(cx))),
                    ),
            )
            .into_any_element();
        }
        field_row(
            "Password:",
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_w(rems(18.))
                        .child(form.password.clone()),
                )
                .child(
                    Checkbox::new("save-password", ToggleState::from(self.save_password))
                        .label("Save password")
                        .on_click(cx.listener(|this, state: &ToggleState, _, cx| {
                            this.save_password = state.selected();
                            cx.notify();
                        })),
                )
                .child(
                    IconButton::new("save-password-help", IconName::CircleHelp)
                        .icon_size(IconSize::Small)
                        .icon_color(Color::Error)
                        .tooltip(Tooltip::text(
                            "Saved passwords are kept in the macOS keychain. Otherwise VEGA forgets the password when it quits.",
                        )),
                ),
        )
        .into_any_element()
    }

    /// What PhpStorm warns about under the fields ("Username is not specified").
    fn validation_message(server: &Server) -> Option<&'static str> {
        match server.kind {
            ServerType::Sftp if server.host.is_empty() => {
                Some("SSH configuration is not specified")
            }
            ServerType::Ftp | ServerType::Ftps | ServerType::FtpsImplicit | ServerType::Webdav
                if server.host.is_empty() =>
            {
                Some("Host is not specified")
            }
            ServerType::Ftp | ServerType::Ftps | ServerType::FtpsImplicit
                if server.username.is_empty() && !server.anonymous =>
            {
                Some("Username is not specified")
            }
            ServerType::Webdav if server.username.is_empty() && !server.anonymous => {
                Some("Username is not specified")
            }
            ServerType::Local if server.root_path.is_empty() => Some("Folder is not specified"),
            _ => None,
        }
    }

    /// PhpStorm's "SSH Configuration" dialog for an SFTP server: host, port,
    /// user and authentication.
    fn render_ssh_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.ssh_dialog_open {
            return None;
        }
        let server = self.selected_server()?;
        let form = self.form.as_ref()?;
        let auth = server.auth.unwrap_or_default();
        let policy = server.strict_host_key_checking.unwrap_or_default();
        let backend = server.ssh_backend.unwrap_or_default();
        let auth_label = SFTP_AUTH
            .iter()
            .find(|(value, _)| *value == auth)
            .map_or("Password", |(_, label)| label);
        let this = cx.weak_entity();
        let auth_menu = move |window: &mut Window, cx: &mut App| {
            let this = this.clone();
            ContextMenu::build(window, cx, move |mut menu, _, _| {
                for (value, label) in SFTP_AUTH {
                    let this = this.clone();
                    menu = menu.entry(label, None, move |_, cx| {
                        this.update(cx, |this, cx| this.set_auth(value, cx)).ok();
                    });
                }
                menu
            })
        };
        let card = v_flex()
            .id("ssh-configuration-dialog")
            .occlude()
            .w(rems(32.))
            .p_4()
            .gap_2()
            .rounded_lg()
            .elevation_3(cx)
            .child(Label::new("SSH Configuration").weight(gpui::FontWeight::SEMIBOLD))
            .child(div().h_1())
            .child(field_row(
                "Host:",
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(form.host.clone()))
                    .child(Label::new("Port:"))
                    .child(div().w(rems(5.5)).flex_none().child(form.port.clone())),
            ))
            .child(field_row("Username:", form.username.clone()))
            .child(field_row(
                "Authentication type:",
                dialog::combo_box(
                    "ssh-auth-type",
                    None,
                    auth_label,
                    Some(rems(16.)),
                    auth_menu,
                    cx,
                ),
            ))
            .when(auth == SftpAuth::Key, |column| {
                column.child(field_row("Private key file:", form.key_path.clone()))
            })
            .when(auth == SftpAuth::Password, |column| {
                column.child(self.render_password_row(form, cx))
            })
            .child(div().h_1())
            .child(Label::new("Connection Parameters").color(Color::Muted))
            .child(field_row(
                "Strict host key checking:",
                dialog::combo_box(
                    "ssh-host-key-policy",
                    None,
                    choice_label(&HOST_KEY_POLICIES, &policy),
                    Some(rems(16.)),
                    {
                        let this = cx.weak_entity();
                        move |window: &mut Window, cx: &mut App| {
                            let this = this.clone();
                            ContextMenu::build(window, cx, move |mut menu, _, _| {
                                for (value, label) in HOST_KEY_POLICIES {
                                    let this = this.clone();
                                    menu = menu.entry(label, None, move |_, cx| {
                                        this.update(cx, |this, cx| {
                                            this.update_server(cx, |server| {
                                                server.strict_host_key_checking = Some(value)
                                            })
                                        })
                                        .ok();
                                    });
                                }
                                menu
                            })
                        }
                    },
                    cx,
                ),
            ))
            .child(field_row(
                "Keep-alive:",
                h_flex()
                    .gap_2()
                    .child(Label::new("Send keep-alive messages every"))
                    .child(div().w(rems(5.)).child(form.keep_alive_seconds.clone()))
                    .child(Label::new("seconds")),
            ))
            .child(field_row(
                "SSH session backend:",
                dialog::combo_box(
                    "ssh-session-backend",
                    None,
                    choice_label(&SSH_BACKENDS, &backend),
                    Some(rems(16.)),
                    {
                        let this = cx.weak_entity();
                        move |window: &mut Window, cx: &mut App| {
                            let this = this.clone();
                            ContextMenu::build(window, cx, move |mut menu, _, _| {
                                for (value, label) in SSH_BACKENDS {
                                    let this = this.clone();
                                    menu = menu.entry(label, None, move |_, cx| {
                                        this.update(cx, |this, cx| {
                                            this.update_server(cx, |server| {
                                                server.ssh_backend = Some(value)
                                            })
                                        })
                                        .ok();
                                    });
                                }
                                menu
                            })
                        }
                    },
                    cx,
                ),
            ))
            .child(field_row("Jump host:", form.jump_host.clone()))
            .child(
                h_flex().pt_2().justify_end().child(
                    Button::new("ssh-configuration-ok", "OK")
                        .style(ButtonStyle::Filled)
                        .on_click(cx.listener(|this, _, _, cx| this.close_ssh_dialog(cx))),
                ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(card)
                .into_any_element(),
        )
    }

    fn close_ssh_dialog(&mut self, cx: &mut Context<Self>) {
        self.commit_form(cx);
        self.ssh_dialog_open = false;
        cx.notify();
    }

    /// PhpStorm's "Test … Connection" dialog over the Deployment window: a
    /// spinner while connecting, then the result and OK.
    fn render_test_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.testing.is_none() && self.test_results.is_none() {
            return None;
        }
        let server = self.selected_server()?;
        let protocol = match server.kind {
            ServerType::Sftp => "SFTP",
            ServerType::Ftp => "FTP",
            ServerType::Ftps | ServerType::FtpsImplicit => "FTPS",
            ServerType::Webdav => "WebDAV",
            ServerType::Local | ServerType::InPlace | ServerType::Group => "",
        };
        let title = if protocol.is_empty() {
            "Test Connection".to_string()
        } else {
            format!("Test {protocol} Connection")
        };
        let host = if server.host.is_empty() {
            server.root_path.clone()
        } else {
            server.host.clone()
        };
        let status = cx.theme().status();

        let (icon, message, details): (AnyElement, String, Vec<String>) = match &self.test_results {
            None => (
                Icon::new(IconName::ArrowCircle)
                    .size(IconSize::Medium)
                    .color(Color::Muted)
                    .with_rotate_animation(2)
                    .into_any_element(),
                format!("Connecting to {host}…"),
                Vec::new(),
            ),
            Some(steps) => {
                let failed: Vec<&TestStep> = steps
                    .iter()
                    .filter(|step| step.state == StepState::Failed)
                    .collect();
                let warnings: Vec<&TestStep> = steps
                    .iter()
                    .filter(|step| step.state == StepState::Warning)
                    .collect();
                let describe = |step: &&TestStep| {
                    if step.detail.is_empty() {
                        step.label.clone()
                    } else {
                        format!("{}: {}", step.label, step.detail)
                    }
                };
                let badge = |background: gpui::Hsla, icon: IconName| {
                    div()
                        .size(px(22.))
                        .flex_none()
                        .rounded_full()
                        .bg(background)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(icon)
                                .size(IconSize::Small)
                                .color(Color::Custom(cx.theme().colors().editor_background)),
                        )
                        .into_any_element()
                };
                if !failed.is_empty() {
                    (
                        badge(status.error, IconName::Close),
                        format!("Cannot connect to {host}."),
                        failed.iter().map(describe).collect(),
                    )
                } else if !warnings.is_empty() {
                    (
                        badge(status.warning, IconName::Warning),
                        format!("Connected to {host}, with warnings."),
                        warnings.iter().map(describe).collect(),
                    )
                } else {
                    (
                        badge(status.success, IconName::Check),
                        format!("Successfully connected to {host}."),
                        Vec::new(),
                    )
                }
            }
        };
        let done = self.test_results.is_some();
        let card = v_flex()
            .id("test-connection-dialog")
            .occlude()
            .w(rems(22.))
            .p_4()
            .gap_4()
            .rounded_lg()
            .elevation_3(cx)
            .child(
                h_flex().items_start().gap_3().child(icon).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(Label::new(title).weight(gpui::FontWeight::SEMIBOLD))
                        .child(Label::new(message))
                        .children(details.into_iter().map(|detail| {
                            Label::new(detail)
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                        })),
                ),
            )
            .child(h_flex().justify_end().child(if done {
                Button::new("test-connection-ok", "OK")
                    .style(ButtonStyle::Filled)
                    .on_click(cx.listener(|this, _, _, cx| this.close_test_dialog(cx)))
            } else {
                Button::new("test-connection-cancel", "Cancel")
                    .style(ButtonStyle::Outlined)
                    .on_click(cx.listener(|this, _, _, cx| this.close_test_dialog(cx)))
            }));
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(card)
                .into_any_element(),
        )
    }

    /// OK, Cancel, Enter or Escape on the test dialog. Cancelling drops the test.
    fn close_test_dialog(&mut self, cx: &mut Context<Self>) {
        self.testing = None;
        self.test_results = None;
        cx.notify();
    }

    fn test_dialog_open(&self) -> bool {
        self.testing.is_some() || self.test_results.is_some()
    }
}

fn input(placeholder: &str, text: &str, window: &mut Window, cx: &mut App) -> Entity<InputField> {
    cx.new(|cx| {
        // Sized by the form layout, not a built-in minimum (narrow fields like Port).
        let field = InputField::new(window, cx, placeholder).label_min_width(px(40.));
        field.set_text(text, window, cx);
        field
    })
}

/// A PhpStorm-style form row: the label on the left, the field filling the rest.
fn field_row(label: &'static str, field: impl IntoElement) -> impl IntoElement {
    h_flex()
        .w_full()
        .gap_3()
        .child(
            div()
                .w(rems(LABEL_WIDTH))
                .flex_none()
                .child(Label::new(label)),
        )
        .child(div().flex_1().min_w_0().child(field))
}

/// Like [`field_row`], with room for a long label (Options page).
fn wide_row(label: &'static str, field: impl IntoElement) -> impl IntoElement {
    h_flex()
        .w_full()
        .gap_3()
        .child(
            div()
                .w(rems(17.))
                .flex_none()
                .child(Label::new(label).color(Color::Muted)),
        )
        .child(div().flex_1().min_w_0().child(field))
}

/// An Options row whose label needs one long line ("Upload changed files
/// automatically to the default server"); the field follows it, as in PhpStorm.
fn long_row(label: &'static str, field: impl IntoElement) -> impl IntoElement {
    h_flex()
        .w_full()
        .gap_3()
        .child(
            div()
                .w(rems(23.))
                .flex_none()
                .child(Label::new(label).single_line()),
        )
        .child(div().flex_1().min_w_0().child(field))
}

/// The icon and color a server type gets in lists and menus.
pub(crate) fn server_type_icon(kind: ServerType) -> (IconName, Color) {
    match kind {
        // PhpStorm's colours: orange SFTP, teal FTP, blue FTPS, yellow WebDAV and
        // local folder, green in place, blue group.
        ServerType::Sftp => (IconName::Send, Color::Warning),
        ServerType::Ftp => (IconName::Send, Color::Custom(gpui::rgb(0x3fb7a9).into())),
        ServerType::Ftps | ServerType::FtpsImplicit => (IconName::Send, Color::Accent),
        ServerType::Webdav => (IconName::CloudDownload, Color::Warning),
        ServerType::Local => (IconName::Screen, Color::Warning),
        ServerType::InPlace => (IconName::Folder, Color::Created),
        ServerType::Group => (IconName::Server, Color::Accent),
    }
}

/// A mapping's fields. Like PhpStorm the local path is shown in full; it is
/// stored relative to the project (see `relative_local`).
fn mapping_fields(
    mapping: &Mapping,
    root: &Path,
    window: &mut Window,
    cx: &mut App,
) -> [Entity<InputField>; 3] {
    let local = if mapping.local.starts_with('/') {
        mapping.local.clone()
    } else {
        root.join(&mapping.local)
            .to_string_lossy()
            .trim_end_matches('/')
            .to_string()
    };
    [
        input("Project root", &local, window, cx),
        input("Server root path", &mapping.remote, window, cx),
        input("Web server URL", &mapping.web, window, cx),
    ]
}

/// `path` relative to the project `root` ("" for the root itself); other paths stay as typed.
fn relative_local(path: &str, root: &Path) -> String {
    let path = path.trim();
    match Path::new(path).strip_prefix(root) {
        Ok(relative) => relative.to_string_lossy().into_owned(),
        Err(_) => path.to_string(),
    }
}

fn new_form(server: &Server, root: &Path, window: &mut Window, cx: &mut App) -> Form {
    let port = server.port.map(|port| port.to_string()).unwrap_or_default();
    Form {
        name: input("My server", &server.name, window, cx),
        host: input("example.com", &server.host, window, cx),
        port: input(
            &server
                .kind
                .default_port()
                .map(|p| p.to_string())
                .unwrap_or_default(),
            &port,
            window,
            cx,
        ),
        username: input("deploy", &server.username, window, cx),
        password: cx
            .new(|cx| InputField::new(window, cx, "Saved in the keychain on OK").masked(true)),
        key_path: input(
            "~/.ssh/id_ed25519",
            server.private_key_path.as_deref().unwrap_or_default(),
            window,
            cx,
        ),
        root_path: input("/var/www", &server.root_path, window, cx),
        web_url: input("https://example.com", &server.web_url, window, cx),
        excluded: server
            .excluded_local
            .iter()
            .map(|path| (ExcludedSide::Local, path))
            .chain(
                server
                    .excluded_remote
                    .iter()
                    .map(|path| (ExcludedSide::Deployment, path)),
            )
            .map(|(side, path)| (side, input("", path, window, cx)))
            .collect(),
        mappings: server
            .mappings
            .iter()
            .map(|mapping| mapping_fields(mapping, root, window, cx))
            .collect(),
        jump_host: input(
            "user@bastion.example.com:22",
            server.jump_host.as_deref().unwrap_or_default(),
            window,
            cx,
        ),
        keep_alive_seconds: input(
            "30",
            &server
                .keep_alive_seconds
                .map(|seconds| seconds.to_string())
                .unwrap_or_default(),
            window,
            cx,
        ),
        keep_alive_command: input(
            "NOOP",
            server.keep_alive_command.as_deref().unwrap_or_default(),
            window,
            cx,
        ),
        trusted_fingerprint: input(
            "SHA-256 fingerprint",
            server
                .trusted_certificate_fingerprint
                .as_deref()
                .unwrap_or_default(),
            window,
            cx,
        ),
        max_connections: input(
            &server.max_connections_or_default().to_string(),
            &server
                .max_connections
                .map(|count| count.to_string())
                .unwrap_or_default(),
            window,
            cx,
        ),
    }
}

/// A server row in the list: type icon and name, in bold for the default.
#[derive(IntoElement)]
struct ListItemButton {
    index: usize,
    name: String,
    kind: ServerType,
    is_default: bool,
    /// PhpStorm marks servers visible only in this project on their icon…
    project_only: bool,
    /// …and servers whose settings are incomplete with a small ⚠.
    has_problem: bool,
    selected: bool,
    on_click: Option<Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static>>,
    on_secondary_mouse_down:
        Option<Box<dyn Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static>>,
}

impl ListItemButton {
    fn new(index: usize, name: String, kind: ServerType, is_default: bool) -> Self {
        Self {
            index,
            name,
            kind,
            is_default,
            project_only: false,
            has_problem: false,
            selected: false,
            on_click: None,
            on_secondary_mouse_down: None,
        }
    }

    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn markers(mut self, project_only: bool, has_problem: bool) -> Self {
        self.project_only = project_only;
        self.has_problem = has_problem;
        self
    }

    fn on_click(
        mut self,
        handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    fn on_secondary_mouse_down(
        mut self,
        handler: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_secondary_mouse_down = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for ListItemButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (icon, color) = server_type_icon(self.kind);
        let colors = cx.theme().colors();
        // PhpStorm marks the selected server with an accent-blue fill.
        let selected_bg: gpui::Hsla = gpui::rgb(PHPSTORM_SELECTION).into();
        let hover_bg = colors.ghost_element_hover;
        h_flex()
            .id(("deployment-server", self.index))
            .mx_1()
            .px_1p5()
            .py_0p5()
            .gap_1p5()
            .rounded_sm()
            .cursor_pointer()
            .map(|row| {
                if self.selected {
                    row.bg(selected_bg)
                } else {
                    row.hover(move |style| style.bg(hover_bg))
                }
            })
            .when_some(self.on_click, |row, on_click| row.on_click(on_click))
            .when_some(self.on_secondary_mouse_down, |row, handler| {
                row.on_mouse_down(gpui::MouseButton::Right, handler)
            })
            .child(
                div()
                    .relative()
                    .child(Icon::new(icon).size(IconSize::Small).color(color))
                    .when(self.has_problem, |icon| {
                        icon.child(
                            div().absolute().bottom(px(-3.)).right(px(-3.)).child(
                                Icon::new(IconName::Warning)
                                    .size(IconSize::XSmall)
                                    .color(Color::Warning),
                            ),
                        )
                    })
                    .when(self.project_only && !self.has_problem, |icon| {
                        icon.child(
                            div()
                                .absolute()
                                .bottom(px(-1.))
                                .right(px(-1.))
                                .size(px(5.))
                                .rounded_full()
                                .bg(gpui::rgb(0x3d8fe0)),
                        )
                    }),
            )
            .child(
                Label::new(self.name)
                    .truncate()
                    .when(self.is_default, |label| {
                        label.weight(gpui::FontWeight::BOLD)
                    }),
            )
            .when(self.is_default, |row| {
                row.tooltip(Tooltip::text("Default server"))
            })
    }
}

impl Focusable for ServersModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<DismissEvent> for ServersModal {}
impl ModalView for ServersModal {}

impl Render for ServersModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let server = self.selected_server().cloned();
        let focus = self.focus_handle.clone();
        let colors = cx.theme().colors();
        let (tab_selected, tab_border) = (colors.element_selected, colors.border_focused);
        // PhpStorm's tabs: the selected one is a rounded, filled box.
        let tab_button =
            |id: &'static str, label: &'static str, tab: Tab, cx: &mut Context<Self>| {
                let active = self.tab == tab;
                div()
                    .id(id)
                    .cursor_pointer()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .when(active, |tab| tab.bg(tab_selected).border_color(tab_border))
                    .child(Label::new(label).size(LabelSize::Small))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = tab;
                        cx.notify();
                    }))
            };
        let tabs = h_flex()
            .px_3()
            .pt_2()
            .pb_1()
            .gap_1()
            .child(tab_button(
                "tab-connection",
                "Connection",
                Tab::Connection,
                cx,
            ))
            .child(tab_button("tab-mappings", "Mappings", Tab::Mappings, cx))
            .child(tab_button(
                "tab-excluded",
                "Excluded Paths",
                Tab::Excluded,
                cx,
            ));

        let body = if self.showing_options {
            self.render_options(cx)
        } else {
            match (&server, self.form.take()) {
                (Some(server), Some(form)) => {
                    let tab = if server.kind == ServerType::Group {
                        Tab::Connection
                    } else {
                        self.tab
                    };
                    let body = match tab {
                        Tab::Connection => self.render_connection(server, &form, cx),
                        Tab::Mappings => self.render_mappings(&form, cx),
                        Tab::Excluded => self.render_excluded(&form, cx),
                    };
                    self.form = Some(form);
                    body
                }
                _ => v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .py_12()
                    .child(Label::new("Nothing to show").color(Color::Muted))
                    .into_any_element(),
            }
        };
        let details = div()
            .id("server-details")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .px_4()
            .pt_2()
            .pb_4()
            .child(div().w_full().max_w(rems(46.)).child(body));
        let title = if self.options_only {
            "Options"
        } else {
            "Deployment"
        };

        v_flex()
            .key_context("DeploymentServers")
            .track_focus(&self.focus_handle)
            .map(|frame| {
                if self.hosted {
                    frame.size_full()
                } else {
                    frame.w(rems(56.)).h(rems(38.)).elevation_3(cx)
                }
            })
            .on_action(cx.listener(|this, _: &menu::Cancel, _, cx| {
                if this.folder_picker.is_some() {
                    this.folder_picker = None;
                    cx.notify();
                } else if this.ssh_dialog_open {
                    this.close_ssh_dialog(cx);
                } else if this.test_dialog_open() {
                    this.close_test_dialog(cx);
                } else {
                    cx.emit(DismissEvent);
                }
            }))
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| {
                if this.ssh_dialog_open {
                    this.close_ssh_dialog(cx);
                } else if this.test_dialog_open() {
                    this.close_test_dialog(cx);
                } else {
                    this.save(window, cx);
                }
            }))
            .bg(cx.theme().colors().panel_background)
            .child(
                h_flex()
                    .map(|header| {
                        // In its own window on macOS this row is the title bar: the
                        // title sits after the traffic lights, as in PhpStorm.
                        if self.hosted && cfg!(target_os = "macos") {
                            header.h(px(38.)).pl(px(84.))
                        } else {
                            header.px_3().py_2()
                        }
                    })
                    .child(Label::new(title).weight(gpui::FontWeight::SEMIBOLD)),
            )
            .map(|frame| {
                if self.options_only {
                    frame.child(details)
                } else {
                    frame.child(
                        h_flex()
                            .flex_1()
                            .min_h_0()
                            .items_start()
                            .child(self.render_server_list(cx))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .h_full()
                                    .min_w_0()
                                    .when(
                                        !self.showing_options
                                            && server.as_ref().is_some_and(|server| {
                                                server.kind != ServerType::Group
                                            }),
                                        |column| column.child(tabs),
                                    )
                                    .child(details),
                            ),
                    )
                }
            })
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .border_t_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(
                        dialog::help_button("deployment-help", cx)
                            .tooltip(Tooltip::text("Deployment help"))
                            .on_click(|_, _, cx| {
                                cx.open_url(
                                    "https://github.com/mahbubur001/vega/blob/vega/vega/DEPLOYMENT.md",
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when_some(self.error.clone(), |row, error| {
                                row.child(Label::new(error).color(Color::Error).truncate())
                            }),
                    )
                    .child(
                        dialog::cancel_button("cancel-servers", &focus, cx)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                    )
                    .child(
                        dialog::primary_button("save-servers", "OK", &focus, cx)
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
            .relative()
            .children(self.render_ssh_dialog(cx))
            .children(self.render_folder_chooser(cx))
            .children(self.render_test_dialog(cx))
            .children(self.context_menu.as_ref().map(|(menu, position, _)| {
                gpui::deferred(
                    gpui::anchored()
                        .position(*position)
                        .anchor(gpui::Anchor::TopLeft)
                        .child(menu.clone()),
                )
                .with_priority(1)
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_name_used_by_the_settings_page() {
        use gpui::Action as _;
        assert_eq!(
            zed_actions::deployment::OpenDeploymentServers.name(),
            "deployment::OpenDeploymentServers"
        );
    }

    #[test]
    fn empty_or_invalid_advanced_fields_mean_the_default() {
        assert_eq!(optional_text(String::new()), None);
        assert_eq!(optional_text("NOOP".into()), Some("NOOP".into()));
        assert_eq!(optional_count(""), None);
        assert_eq!(optional_count("0"), None);
        assert_eq!(optional_count("four"), None);
        assert_eq!(optional_count("4"), Some(4));
    }

    #[test]
    fn every_choice_has_a_label() {
        for (value, _) in HOST_KEY_POLICIES {
            assert!(!choice_label(&HOST_KEY_POLICIES, &value).is_empty());
        }
        assert_eq!(
            choice_label(&HOST_KEY_POLICIES, &HostKeyPolicy::default()),
            "Ask"
        );
        assert_eq!(
            choice_label(&SSH_BACKENDS, &SshBackend::default()),
            "Built-in"
        );
        assert_eq!(
            choice_label(&DATA_PROTECTION, &DataProtection::default()),
            "Private"
        );
        assert!(!choice_label(&WEBDAV_AUTH, &WebdavAuth::default()).is_empty());
        assert_eq!(choice_label(&ENCODINGS, &encoding_choice(None)), "UTF-8");
        assert_eq!(
            choice_label(&ENCODINGS, &encoding_choice(Some("latin1"))),
            "ISO-8859-1 (Latin-1)"
        );
    }

    fn store(dir: &std::path::Path) -> ConfigStore {
        ConfigStore::load_with(dir, dir.join("servers.json"))
    }

    fn server(id: &str) -> ResolvedServer {
        let mut server = Server::new(id, id.to_uppercase(), ServerType::Sftp);
        server.host = format!("{id}.example.com");
        ResolvedServer {
            server,
            shared: false,
        }
    }

    #[test]
    fn saving_a_draft_adds_edits_removes_and_sets_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = store(dir.path());
        config.upsert_server(server("a").server, false).unwrap();
        config.upsert_server(server("b").server, false).unwrap();
        config.set_default_server(Some("a")).unwrap();

        let mut draft = Draft::load(&config);
        draft.servers.retain(|s| s.server.id != "a");
        draft.servers[0].server.host = "changed.example.com".into();
        draft.servers.push(server("c"));
        draft.default_id = Some("c".into());
        draft.apply(&mut config).unwrap();

        let reloaded = store(dir.path());
        let ids: Vec<_> = reloaded
            .servers()
            .into_iter()
            .map(|s| s.server.id)
            .collect();
        assert_eq!(ids, ["b", "c"]);
        assert_eq!(
            reloaded.server("b").unwrap().server.host,
            "changed.example.com"
        );
        assert_eq!(reloaded.default_server_id(), Some("c"));
    }

    #[test]
    fn saving_a_draft_writes_changed_options() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = store(dir.path());
        let mut draft = Draft::load(&config);
        draft.options.auto_upload = AutoUpload::OnExplicitSave;
        draft.options.file_permissions = "640".into();
        draft.apply(&mut config).unwrap();
        let reloaded = store(dir.path());
        assert_eq!(reloaded.options().auto_upload, AutoUpload::OnExplicitSave);
        assert_eq!(reloaded.options().file_mode(), Some(0o640));
    }

    #[test]
    fn removing_the_default_picks_another() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = store(dir.path());
        config.upsert_server(server("a").server, false).unwrap();
        config.upsert_server(server("b").server, false).unwrap();
        config.set_default_server(Some("a")).unwrap();

        let mut draft = Draft::load(&config);
        draft.servers.retain(|s| s.server.id != "a");
        draft.apply(&mut config).unwrap();

        assert_eq!(store(dir.path()).default_server_id(), Some("b"));
    }
}
