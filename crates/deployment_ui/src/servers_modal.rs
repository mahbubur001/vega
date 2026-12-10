//! Deployment Servers (D2): a PhpStorm-style "Deployment" dialog to add, edit,
//! test and remove deployment servers without editing JSON. The server list is
//! on the left (+ / − / ✓ default, which shows in bold); the selected server's
//! Connection (with a collapsible Advanced section), Mappings and Excluded
//! Paths tabs are on the right.
//!
//! Edits stay in a draft until Save, which writes them through the
//! deployment `ConfigStore`. The `DeploymentStore` notices the config file
//! change and (re)loads the project's engine.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use deployment::config::{
    AutoUpload, ConfigStore, DataProtection, HostKeyPolicy, LogLevel, Mapping, Options,
    OverwriteCheck, ResolvedServer, Server, ServerType, SftpAuth, SshBackend, WebdavAuth,
};
use deployment::credentials::{Credentials, password_account};
use deployment::engine::Engine;
use deployment::manager::{StepState, TestStep};
use deployment::prompt::Prompter;
use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Render, Task,
    WeakEntity, Window,
};
use gpui_tokio::Tokio;
use ui::{
    Callout, Checkbox, CommonAnimationExt as _, ContextMenu, ContextMenuEntry, Disclosure,
    IconPosition, ListItem, ListItemSpacing, PopoverMenu, Severity, ToggleState, Tooltip,
    prelude::*,
};
use ui_input::InputField;
use util::ResultExt as _;
use workspace::ModalView;

use crate::dialog;
use crate::folder_picker::{FolderPickerEvent, RemoteFolderPicker};

/// The server types offered when adding a server, in PhpStorm's order.
const ADDABLE_TYPES: [ServerType; 8] = [
    ServerType::Sftp,
    ServerType::Ftp,
    ServerType::Ftps,
    ServerType::FtpsImplicit,
    ServerType::Webdav,
    ServerType::Local,
    ServerType::InPlace,
    ServerType::Group,
];

/// The types a server's Type dropdown can switch between (groups stay groups).
const SWITCHABLE_TYPES: [ServerType; 7] = [
    ServerType::Sftp,
    ServerType::Ftp,
    ServerType::Ftps,
    ServerType::FtpsImplicit,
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

const HOST_KEY_POLICIES: [(HostKeyPolicy, &str); 4] = [
    (HostKeyPolicy::Ask, "Ask for unknown hosts"),
    (HostKeyPolicy::AcceptNew, "Accept new hosts"),
    (HostKeyPolicy::Yes, "Only known hosts"),
    (HostKeyPolicy::No, "Don't check (unsafe)"),
];

const SSH_BACKENDS: [(SshBackend, &str); 2] = [
    (SshBackend::Builtin, "Built-in"),
    (SshBackend::Openssh, "System OpenSSH"),
];

const DATA_PROTECTION: [(DataProtection, &str); 2] = [
    (DataProtection::Private, "Private (encrypted)"),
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
    server_id: String,
    picker: Entity<RemoteFolderPicker>,
    _subscription: gpui::Subscription,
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

impl ExcludedSide {
    fn label(self) -> &'static str {
        match self {
            ExcludedSide::Local => "Local path",
            ExcludedSide::Deployment => "Deployment path",
        }
    }
}

/// Width of the labels in front of the fields.
const LABEL_WIDTH: f32 = 8.5;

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
    advanced_open: bool,
    /// Shown in the Deployment window rather than as a modal.
    hosted: bool,
    context_menu: Option<(Entity<ContextMenu>, gpui::Point<Pixels>, gpui::Subscription)>,
    /// The Options page is shown instead of a server.
    showing_options: bool,
    options_form: Option<OptionsForm>,
    /// Engine for Test Connection and Autodetect (see [`Self::test_engine`]).
    tester: Option<Arc<Engine>>,
    /// The Deployment path picker, for a mapping of a server (shown in place
    /// of the Mappings tab).
    folder_picker: Option<FolderPickerState>,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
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
            advanced_open: false,
            hosted,
            context_menu: None,
            showing_options: false,
            options_form: None,
            tester: None,
            folder_picker: None,
            error: None,
            focus_handle: cx.focus_handle(),
            _tasks: Vec::new(),
        };
        if !this.draft.servers.is_empty() {
            this.select(0, window, cx);
        }
        this
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_form(cx);
        self.showing_options = false;
        self.selected = Some(index);
        self.test_results = None;
        self.form = self
            .draft
            .servers
            .get(index)
            .map(|resolved| new_form(&resolved.server, window, cx));
        self.check_saved_password(cx);
        cx.notify();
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
        self.commit_form(cx);
        let Some(server) = self.selected_server().cloned() else {
            return;
        };
        let Some(current) = self
            .form
            .as_ref()
            .and_then(|form| form.mappings.get(index))
            .map(|[_, remote, _]| remote.read(cx).text(cx))
        else {
            return;
        };
        let password = self.take_password(cx);
        let engine = self.test_engine(cx);
        let credentials = self.credentials.clone();
        let server_id = server.id.clone();
        let picker = cx.new(|cx| {
            RemoteFolderPicker::new(engine, server, password, credentials, current.trim(), cx)
        });
        let subscription = cx.subscribe_in(
            &picker,
            window,
            move |this, _, event: &FolderPickerEvent, window, cx| {
                if let FolderPickerEvent::Chosen(path) = event
                    && let Some([_, remote, _]) =
                        this.form.as_ref().and_then(|form| form.mappings.get(index))
                {
                    remote.update(cx, |field, cx| field.set_text(path, window, cx));
                }
                this.folder_picker = None;
                cx.notify();
            },
        );
        self.folder_picker = Some(FolderPickerState {
            server_id,
            picker,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// Picks the local folder of mapping `index` (stored relative to the project).
    fn browse_local_path(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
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
                if let Some([local, _, _]) =
                    this.form.as_ref().and_then(|form| form.mappings.get(index))
                {
                    local.update(cx, |field, cx| field.set_text(&relative, window, cx));
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn add_excluded(&mut self, side: ExcludedSide, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form {
            let placeholder = match side {
                ExcludedSide::Local => "storage/logs",
                ExcludedSide::Deployment => "/var/www/site/cache",
            };
            let field = input(placeholder, "", window, cx);
            window.focus(&field.focus_handle(cx), cx);
            form.excluded.push((side, field));
        }
        cx.notify();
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
                local: text(local),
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
            form.mappings
                .push(mapping_fields(&Mapping::default(), window, cx));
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
            Tokio::spawn(cx, async move {
                credentials.set(&account, &password, true).await;
            })
            .detach();
            if let Some(form) = &self.form {
                form.password
                    .update(cx, |field, cx| field.clear(window, cx));
            }
            self.password_saved = Some(true);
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

    /// Focuses the Name field (PhpStorm's Rename).
    fn rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = Tab::Connection;
        if let Some(form) = &self.form {
            let focus = form.name.focus_handle(cx);
            window.focus(&focus, cx);
        }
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

    /// Above the tabs: the selected server's icon, name and a one-line summary.
    fn render_content_header(&self, server: Option<&Server>, cx: &App) -> AnyElement {
        let (icon, color, title, summary): (IconName, Color, SharedString, SharedString) =
            if self.showing_options {
                (
                    IconName::Settings,
                    Color::Muted,
                    "Options".into(),
                    "Settings for every deployment server of this project.".into(),
                )
            } else if let Some(server) = server {
                let (icon, color) = server_type_icon(server.kind);
                let summary = match server.kind {
                    ServerType::Group => format!("Server group · {} servers", server.members.len()),
                    ServerType::Local | ServerType::InPlace => {
                        format!("{} · {}", server.kind.label(), server.root_path)
                    }
                    _ => {
                        let user = if server.username.is_empty() {
                            String::new()
                        } else {
                            format!("{}@", server.username)
                        };
                        let port = server
                            .port
                            .map(|port| format!(":{port}"))
                            .unwrap_or_default();
                        format!("{} · {user}{}{port}", server.kind.label(), server.host)
                    }
                };
                (icon, color, server.name.clone().into(), summary.into())
            } else {
                return div().into_any_element();
            };
        let is_default = server.is_some_and(|server| {
            !self.showing_options && self.draft.default_id.as_deref() == Some(server.id.as_str())
        });
        h_flex()
            .px_6()
            .pt_5()
            .pb_3()
            .gap_3()
            .child(
                div()
                    .size_9()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_lg()
                    .bg(cx.theme().colors().element_background)
                    .child(Icon::new(icon).size(IconSize::Medium).color(color)),
            )
            .child(
                v_flex()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Headline::new(title).size(HeadlineSize::Small))
                            .when(is_default, |row| {
                                row.child(
                                    div()
                                        .px_1p5()
                                        .rounded_full()
                                        .border_1()
                                        .border_color(cx.theme().status().success_border)
                                        .child(
                                            Label::new("default")
                                                .size(LabelSize::XSmall)
                                                .color(Color::Success),
                                        ),
                                )
                            }),
                    )
                    .child(
                        Label::new(summary)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate(),
                    ),
            )
            .into_any_element()
    }

    fn render_server_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let selected_is_default = self
            .selected_server()
            .is_some_and(|server| self.draft.default_id.as_deref() == Some(server.id.as_str()));
        let toolbar = h_flex()
            .gap_0p5()
            .px_2()
            .py_1p5()
            .child(
                Label::new("SERVERS")
                    .size(LabelSize::XSmall)
                    .weight(gpui::FontWeight::SEMIBOLD)
                    .color(Color::Muted),
            )
            .child(div().flex_1())
            .child(
                PopoverMenu::new("add-server-menu")
                    .trigger_with_tooltip(
                        IconButton::new("add-server", IconName::Plus)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Accent),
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
                            menu
                        }))
                    }),
            )
            .child(
                IconButton::new("remove-server", IconName::Dash)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Error)
                    .tooltip(Tooltip::text("Remove Server"))
                    .disabled(self.selected.is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.remove_selected(window, cx))),
            )
            .child(
                IconButton::new("default-server", IconName::Check)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Success)
                    .tooltip(Tooltip::text("Use as Default"))
                    .disabled(self.selected.is_none() || selected_is_default)
                    .on_click(cx.listener(|this, _, _, cx| this.make_default(cx))),
            );

        v_flex()
            .w(rems(16.))
            .h_full()
            .flex_none()
            .bg(cx.theme().colors().panel_background)
            .border_r_1()
            .border_color(cx.theme().colors().border_variant)
            .child(toolbar)
            .child(
                v_flex()
                    .id("deployment-server-list")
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
                                let is_default =
                                    self.draft.default_id.as_deref() == Some(server.id.as_str());
                                ListItemButton::new(
                                    index,
                                    server.name.clone(),
                                    server.kind,
                                    is_default,
                                )
                                .selected(!self.showing_options && self.selected == Some(index))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.select(index, window, cx)
                                }))
                                .on_secondary_mouse_down(
                                    cx.listener(
                                        move |this, event: &gpui::MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            this.select(index, window, cx);
                                            this.deploy_server_menu(event.position, window, cx);
                                        },
                                    ),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .p_1()
                    .border_t_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(
                        ListItem::new("deployment-options")
                            .inset(true)
                            .spacing(ListItemSpacing::Dense)
                            .toggle_state(self.showing_options)
                            .start_slot(
                                Icon::new(IconName::Settings)
                                    .size(IconSize::Small)
                                    .color(Color::Muted),
                            )
                            .child(Label::new("Options"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.show_options(window, cx)),
                            ),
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
        let rule = cx.theme().colors().border_variant;
        let kind_menu = {
            let this = this.clone();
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
        let auth_label = SFTP_AUTH
            .iter()
            .find(|(value, _)| *value == auth)
            .map_or("Password", |(_, label)| label);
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
        let needs_password = !(is_sftp && auth != SftpAuth::Password) && !server.anonymous;
        let shared = self
            .selected
            .and_then(|index| self.draft.servers.get(index))
            .is_some_and(|resolved| resolved.shared);
        let (kind_icon, kind_color) = server_type_icon(server.kind);

        v_flex()
            .w_full()
            .gap_3()
            .child(section_title("General", rule))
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
            .child(field_row("Name:", form.name.clone()))
            .child(field_row(
                "Type:",
                dialog::combo_box(
                    "server-type",
                    Some((kind_icon, kind_color)),
                    server.kind.label(),
                    Some(rems(16.)),
                    kind_menu, cx),
            ))
            .when(is_remote, |column| {
                column
                    .child(section_title("Connection", rule))
                    .child(field_row(
                        "Host:",
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(form.host.clone()))
                            .child(Label::new("Port:").color(Color::Muted))
                            .child(div().w(rems(5.5)).flex_none().child(form.port.clone())),
                    ))
                    .child(field_row(
                        "Username:",
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().min_w_0().max_w(rems(18.)).child(form.username.clone()))
                            .when(is_ftp, |row| {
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
                    .when(is_sftp, |column| {
                        column.child(field_row(
                            "Authentication:",
                            dialog::combo_box(
                                "sftp-auth",
                                None,
                                auth_label,
                                Some(rems(16.)),
                                auth_menu, cx),
                        ))
                    })
                    .when(is_sftp && auth == SftpAuth::Key, |column| {
                        column.child(field_row("Private key:", form.key_path.clone()))
                    })
                    .when(needs_password, |column| {
                        if self.password_saved == Some(true) {
                            column.child(field_row(
                                "",
                                h_flex()
                                    .gap_2()
                                    .child(Label::new("Password saved permanently"))
                                    .child(
                                        Button::new("reset-password", "Reset")
                                            .style(ButtonStyle::Transparent)
                                            .color(Color::Accent)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.reset_password(cx)
                                            })),
                                    ),
                            ))
                        } else {
                            column.child(field_row("Password:", form.password.clone()))
                        }
                    })
            })
            .when(!in_place, |column| {
                column
                    .child(field_row(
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
                            )
                            .children(self.render_test_results(&server.host)),
                    ))
                    .child(section_title("Paths", rule))
                    .child(field_row(
                        if is_remote { "Root path:" } else { "Folder:" },
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(form.root_path.clone()))
                            .when(!is_remote, |row| {
                                row.child(
                                    IconButton::new("browse-root", IconName::Folder)
                                        .icon_size(IconSize::Small)
                                        .tooltip(Tooltip::text("Choose Folder…"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.browse_root_folder(window, cx)
                                        })),
                                )
                            })
                            .when(is_remote, |row| {
                                row.child(
                                    IconButton::new("root-path-help", IconName::CircleHelp)
                                        .icon_size(IconSize::Small)
                                        .icon_color(Color::Muted)
                                        .tooltip(Tooltip::text(
                                            "The server folder that deployment paths in Mappings start from.",
                                        )),
                                )
                            })
                            .when(is_remote, |row| {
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
                            .child(
                                Label::new("ADVANCED")
                                    .size(LabelSize::XSmall)
                                    .weight(gpui::FontWeight::SEMIBOLD)
                                    .color(Color::Muted),
                            )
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
        let rule = cx.theme().colors().border_variant;
        let section = move |title: &'static str| section_title(title, rule);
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
            field_row(
                label,
                h_flex()
                    .gap_2()
                    .child(
                        Checkbox::new(id, ToggleState::from(on))
                            .label("Override")
                            .on_click(cx.listener(move |this, state: &ToggleState, window, cx| {
                                this.set_permission_override(folders, state.selected(), window, cx)
                            })),
                    )
                    .when(on, |row| {
                        row.child(div().w(rems(5.)).child(field.clone())).child(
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
                    }),
            )
        };

        v_flex()
            .w_full()
            .gap_3()
            .child(section("Automatic upload"))
            .child(wide_row(
                "Upload changed files to the default server:",
                dialog::combo_box(
                    "auto-upload",
                    None,
                    choice_label(&AUTO_UPLOAD, &options.auto_upload),
                    Some(rems(16.)),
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
            .child(check(
                "skip-external",
                "Skip external changes (git checkout, scripts, file watchers)",
                options.skip_external_changes,
                auto_off,
                |o, v| o.skip_external_changes = v,
                cx,
            ))
            .child(check(
                "delete-remote-on-delete",
                "Delete remote files when local ones are deleted",
                options.delete_remote_on_local_delete,
                auto_off,
                |o, v| o.delete_remote_on_local_delete = v,
                cx,
            ))
            .child(section("Transfers"))
            .child(wide_row(
                "Exclude items by name:",
                form.exclude_names.clone(),
            ))
            .child(
                Label::new("Separate names with ;  — * matches any characters, ? one character.")
                    .size(LabelSize::XSmall)
                    .color(Color::Muted),
            )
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
                "Delete target items when source ones do not exist",
                options.delete_missing_target,
                false,
                |o, v| o.delete_missing_target = v,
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
            .child(wide_row(
                "Parallel transfers (1–16):",
                div().w(rems(5.)).child(form.concurrency.clone()),
            ))
            .child(section("Safety"))
            .child(wide_row(
                "Warn when uploading over newer file:",
                dialog::combo_box(
                    "warn-newer",
                    None,
                    choice_label(&OVERWRITE_CHECKS, &options.warn_on_newer_remote),
                    Some(rems(16.)),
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
            .child(check(
                "notify-remote",
                "Notify of remote changes",
                options.notify_remote_changes,
                no_overwrite_check,
                |o, v| o.notify_remote_changes = v,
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
            .child(check(
                "confirm-remote-delete",
                "Confirm deleting on the server",
                options.confirm_remote_delete,
                false,
                |o, v| o.confirm_remote_delete = v,
                cx,
            ))
            .child(section("Permissions"))
            .child(check(
                "preserve-permissions",
                "Preserve original file permissions (FTP)",
                options.preserve_original_permissions,
                false,
                |o, v| o.preserve_original_permissions = v,
                cx,
            ))
            .child(permission_row(
                "override-file-permissions",
                "Files:",
                false,
                &form.file_permissions,
                cx,
            ))
            .child(permission_row(
                "override-folder-permissions",
                "Folders:",
                true,
                &form.folder_permissions,
                cx,
            ))
            .child(section("Log"))
            .child(wide_row(
                "Operations logging:",
                dialog::combo_box(
                    "logging",
                    None,
                    choice_label(&LOG_LEVELS, &options.logging),
                    Some(rems(16.)),
                    move |window, cx| {
                        menu(this.clone(), &LOG_LEVELS, |o, v| o.logging = v, window, cx)
                    },
                    cx,
                ),
            ))
            .into_any_element()
    }

    /// A server group: its name and which servers it deploys to.
    fn render_group(&self, server: &Server, form: &Form, cx: &mut Context<Self>) -> AnyElement {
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
            .child(field_row("Name:", form.name.clone()))
            .child(field_row(
                "Type:",
                h_flex()
                    .gap_1p5()
                    .child(Icon::new(icon).size(IconSize::Small).color(color))
                    .child(Label::new("Server group")),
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

    fn render_mappings(&self, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let server = self.selected_server();
        if let Some(state) = &self.folder_picker
            && server.is_some_and(|server| server.id == state.server_id)
        {
            return div().pt_3().child(state.picker.clone()).into_any_element();
        }
        let root = server
            .map(|server| server.root_path.clone())
            .filter(|root| !root.is_empty())
            .unwrap_or_else(|| "/".into());
        let web = server
            .map(|server| server.web_url.clone())
            .unwrap_or_default();
        let several = form.mappings.len() > 1;
        v_flex()
            .pt_3()
            .gap_3()
            .children(form.mappings.iter().enumerate().map(|(index, [local, remote, web])| {
                v_flex()
                    .gap_2()
                    .when(several, |block| {
                        block.child(
                            h_flex()
                                .justify_between()
                                .child(
                                    Label::new(format!("Mapping {}", index + 1))
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                )
                                .child(
                                    IconButton::new(("remove-mapping", index), IconName::Trash)
                                        .icon_size(IconSize::Small)
                                        .tooltip(Tooltip::text("Remove Mapping"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.remove_mapping(index, cx)
                                        })),
                                ),
                        )
                    })
                    .child(field_row(
                        "Local path:",
                        h_flex()
                            .gap_1()
                            .child(div().flex_1().child(local.clone()))
                            .child(
                                IconButton::new(("browse-local", index), IconName::Folder)
                                    .icon_size(IconSize::Small)
                                    .tooltip(Tooltip::text("Choose Folder…"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.browse_local_path(index, window, cx)
                                    })),
                            ),
                    ))
                    .child(field_row(
                        "Deployment path:",
                        h_flex()
                            .gap_1()
                            .child(div().flex_1().child(remote.clone()))
                            .child(
                                IconButton::new(("browse-remote", index), IconName::Folder)
                                    .icon_size(IconSize::Small)
                                    .tooltip(Tooltip::text("Choose Server Folder…"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.browse_deployment_path(index, window, cx)
                                    })),
                            ),
                    ))
                    .child(field_row("Web path:", web.clone()))
            }))
            .child(
                v_flex()
                    .child(
                        Label::new(format!(
                            "Local path is relative to the project. Deployment path is relative to the server root path ({root})."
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
                    }),
            )
            .child(
                h_flex().child(
                    Button::new("add-mapping", "Add New Mapping")
                        .style(ButtonStyle::Outlined)
                        .on_click(cx.listener(|this, _, window, cx| this.add_mapping(window, cx))),
                ),
            )
            .into_any_element()
    }

    fn render_excluded(&self, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.weak_entity();
        let toolbar = h_flex().gap_0p5().child(
            PopoverMenu::new("add-excluded-menu")
                .trigger_with_tooltip(
                    IconButton::new("add-excluded", IconName::Plus)
                        .icon_size(IconSize::Small)
                        .icon_color(Color::Accent),
                    Tooltip::text("Add Excluded Path"),
                )
                .anchor(gpui::Anchor::TopLeft)
                .menu(move |window, cx| {
                    let this = this.clone();
                    Some(ContextMenu::build(window, cx, move |menu, _, _| {
                        let add = |side: ExcludedSide| {
                            let this = this.clone();
                            move |window: &mut Window, cx: &mut App| {
                                this.update(cx, |this, cx| this.add_excluded(side, window, cx))
                                    .ok();
                            }
                        };
                        menu.entry("Local Path", None, add(ExcludedSide::Local))
                            .entry("Deployment Path", None, add(ExcludedSide::Deployment))
                    }))
                }),
        );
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
                .gap_2()
                .children(
                    form.excluded
                        .iter()
                        .enumerate()
                        .map(|(index, (side, field))| {
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .w(rems(LABEL_WIDTH))
                                        .flex_none()
                                        .child(Label::new(side.label()).color(Color::Muted)),
                                )
                                .child(div().flex_1().child(field.clone()))
                                .child(
                                    IconButton::new(("remove-excluded", index), IconName::Dash)
                                        .icon_size(IconSize::Small)
                                        .icon_color(Color::Error)
                                        .tooltip(Tooltip::text("Remove"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.remove_excluded(index, cx)
                                        })),
                                )
                        }),
                )
                .into_any_element()
        };
        v_flex()
            .gap_2()
            .min_h(rems(16.))
            .child(toolbar)
            .child(list)
            .child(
                Label::new("Any matching file, directory or its child is excluded from download and upload.")
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            )
            .into_any_element()
    }

    /// Options that apply to the selected server's type. FTP passive mode
    /// (always on) and rsync transfers aren't offered until the engine uses them.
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
            .when(is_sftp, |column| {
                let policy = server.strict_host_key_checking.unwrap_or_default();
                let backend = server.ssh_backend.unwrap_or_default();
                column
                    .child(field_row(
                        "Host keys:",
                        dialog::combo_box(
                            "host-key-policy",
                            None,
                            choice_label(&HOST_KEY_POLICIES, &policy),
                            Some(rems(16.)),
                            {
                                let this = this.clone();
                                move |window, cx| {
                                    menu(
                                        this.clone(),
                                        &HOST_KEY_POLICIES,
                                        |server, policy| {
                                            server.strict_host_key_checking = Some(policy)
                                        },
                                        window,
                                        cx,
                                    )
                                }
                            },
                            cx,
                        ),
                    ))
                    .child(field_row(
                        "SSH client:",
                        dialog::combo_box(
                            "ssh-backend",
                            None,
                            choice_label(&SSH_BACKENDS, &backend),
                            Some(rems(16.)),
                            {
                                let this = this.clone();
                                move |window, cx| {
                                    menu(
                                        this.clone(),
                                        &SSH_BACKENDS,
                                        |server, backend| server.ssh_backend = Some(backend),
                                        window,
                                        cx,
                                    )
                                }
                            },
                            cx,
                        ),
                    ))
                    .child(field_row("Jump host:", form.jump_host.clone()))
                    .child(field_row(
                        "Keep-alive:",
                        h_flex()
                            .gap_2()
                            .child(div().w(rems(6.)).child(form.keep_alive_seconds.clone()))
                            .child(Label::new("seconds").color(Color::Muted)),
                    ))
            })
            .when(is_ftp, |column| {
                column
                    .child(
                        Checkbox::new("ftp-passive", ToggleState::Selected)
                            .label("Passive mode")
                            .disabled(true),
                    )
                    .child(Label::new("Use LIST command:"))
                    .child(div().pl_4().child(checkbox(
                        "ftp-use-list",
                        "Instead of MLSD (for servers that list files wrongly)",
                        server.use_list,
                        |server, checked| server.use_list = checked,
                        cx,
                    )))
                    .child(field_row(
                        "File names:",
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
                    .child(field_row(
                        "Keep-alive command:",
                        form.keep_alive_command.clone(),
                    ))
            })
            .when(is_ftps, |column| {
                let protection = server.data_protection.unwrap_or_default();
                column.child(field_row(
                    "Data connection:",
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
                                    |server, protection| server.data_protection = Some(protection),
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
                column.child(field_row(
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
                    .child(field_row(
                        "Trusted certificate:",
                        form.trusted_fingerprint.clone(),
                    ))
            })
            .child(field_row(
                "Number of connections:",
                div().w(rems(6.)).child(form.max_connections.clone()),
            ))
            .into_any_element()
    }

    fn render_test_results(&self, host: &str) -> Option<AnyElement> {
        if self.testing.is_some() {
            return Some(
                h_flex()
                    .gap_2()
                    .child(
                        Icon::new(IconName::ArrowCircle)
                            .size(IconSize::Small)
                            .color(Color::Muted)
                            .with_rotate_animation(2),
                    )
                    .child(Label::new("Testing the connection…").color(Color::Muted))
                    .into_any_element(),
            );
        }
        let steps = self.test_results.as_ref()?;
        let worst = steps
            .iter()
            .map(|step| step.state)
            .fold(StepState::Ok, |worst, state| match (worst, state) {
                (StepState::Failed, _) | (_, StepState::Failed) => StepState::Failed,
                (StepState::Warning, _) | (_, StepState::Warning) => StepState::Warning,
                _ => StepState::Ok,
            });
        let (severity, title) = match worst {
            StepState::Failed => (Severity::Error, "Couldn't connect".to_string()),
            StepState::Warning => (
                Severity::Warning,
                format!("Connected to {host}, with warnings"),
            ),
            _ => (
                Severity::Success,
                format!("Successfully connected to {host}"),
            ),
        };
        let details = v_flex().gap_0p5().children(steps.iter().map(|step| {
            let (icon, color) = match step.state {
                StepState::Ok => (IconName::Check, Color::Success),
                StepState::Warning => (IconName::Warning, Color::Warning),
                StepState::Failed => (IconName::XCircle, Color::Error),
                StepState::Skipped => (IconName::Dash, Color::Muted),
            };
            h_flex()
                .gap_1p5()
                .items_start()
                .child(Icon::new(icon).size(IconSize::XSmall).color(color))
                .child(
                    v_flex()
                        .child(Label::new(step.label.clone()).size(LabelSize::Small))
                        .when(!step.detail.is_empty(), |column| {
                            column.child(
                                Label::new(step.detail.clone())
                                    .size(LabelSize::XSmall)
                                    .color(Color::Muted),
                            )
                        }),
                )
        }));
        Some(
            Callout::new()
                .severity(severity)
                .title(title)
                .description_slot(details)
                .into_any_element(),
        )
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

/// A section heading in a form: small caps title and a rule.
fn section_title(title: &'static str, rule: gpui::Hsla) -> impl IntoElement {
    h_flex()
        .pt_3()
        .gap_2()
        .child(
            Label::new(title.to_uppercase())
                .size(LabelSize::XSmall)
                .weight(gpui::FontWeight::SEMIBOLD)
                .color(Color::Muted),
        )
        .child(div().flex_1().h_px().bg(rule))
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
                .child(Label::new(label).color(Color::Muted)),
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

/// The icon and color a server type gets in lists and menus.
pub(crate) fn server_type_icon(kind: ServerType) -> (IconName, Color) {
    match kind {
        ServerType::Sftp => (IconName::Send, Color::Warning),
        ServerType::Ftp => (IconName::Send, Color::Created),
        ServerType::Ftps | ServerType::FtpsImplicit => (IconName::Send, Color::Accent),
        ServerType::Webdav => (IconName::CloudDownload, Color::Warning),
        ServerType::Local | ServerType::InPlace => (IconName::Folder, Color::Warning),
        ServerType::Group => (IconName::Server, Color::Accent),
    }
}

fn mapping_fields(mapping: &Mapping, window: &mut Window, cx: &mut App) -> [Entity<InputField>; 3] {
    [
        input("Project root", &mapping.local, window, cx),
        input("Server root path", &mapping.remote, window, cx),
        input("Web server URL", &mapping.web, window, cx),
    ]
}

fn new_form(server: &Server, window: &mut Window, cx: &mut App) -> Form {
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
            .map(|mapping| mapping_fields(mapping, window, cx))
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
            selected: false,
            on_click: None,
            on_secondary_mouse_down: None,
        }
    }

    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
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
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let (icon, color) = server_type_icon(self.kind);
        ListItem::new(("deployment-server", self.index))
            .inset(true)
            .spacing(ListItemSpacing::Dense)
            .toggle_state(self.selected)
            .when_some(self.on_click, |item, on_click| item.on_click(on_click))
            .when_some(self.on_secondary_mouse_down, |item, handler| {
                item.on_secondary_mouse_down(handler)
            })
            .start_slot(Icon::new(icon).size(IconSize::Small).color(color))
            .child(
                Label::new(self.name)
                    .truncate()
                    .when(self.is_default, |label| {
                        label.weight(gpui::FontWeight::BOLD)
                    }),
            )
            .when(self.is_default, |item| {
                item.tooltip(Tooltip::text("Default server"))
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
        let accent = cx.theme().colors().text_accent;
        let tab_button =
            |id: &'static str, label: &'static str, tab: Tab, cx: &mut Context<Self>| {
                let active = self.tab == tab;
                v_flex()
                    .id(id)
                    .cursor_pointer()
                    .gap_1()
                    .child(
                        Label::new(label)
                            .color(if active { Color::Default } else { Color::Muted })
                            .weight(if active {
                                gpui::FontWeight::SEMIBOLD
                            } else {
                                gpui::FontWeight::NORMAL
                            }),
                    )
                    .child(
                        div()
                            .h(px(2.))
                            .rounded_full()
                            .when(active, |bar| bar.bg(accent)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = tab;
                        cx.notify();
                    }))
            };
        let tabs = h_flex()
            .px_6()
            .gap_5()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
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
        let content_header = self.render_content_header(server.as_ref(), cx);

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
                    .child(Label::new("No servers yet.").color(Color::Muted))
                    .child(
                        Label::new("Click + to add one.")
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .into_any_element(),
            }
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
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| this.save(window, cx)))
            .bg(cx.theme().colors().panel_background)
            .child(
                h_flex()
                    .px_3()
                    .border_b_1()
                    .border_color(cx.theme().colors().border_variant)
                    .map(|header| {
                        // In its own window on macOS this row is the title bar, next to the
                        // traffic lights.
                        if self.hosted && cfg!(target_os = "macos") {
                            header.h(px(38.)).justify_center()
                        } else {
                            header.py_2()
                        }
                    })
                    .child(Label::new("Deployment").weight(gpui::FontWeight::SEMIBOLD)),
            )
            .child(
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
                            .bg(cx.theme().colors().editor_background)
                            .child(content_header)
                            .when(
                                !self.showing_options
                                    && server
                                        .as_ref()
                                        .is_some_and(|server| server.kind != ServerType::Group),
                                |column| column.child(tabs),
                            )
                            .child(
                                div()
                                    .id("server-details")
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .overflow_y_scroll()
                                    .px_6()
                                    .pt_2()
                                    .pb_6()
                                    .child(div().w_full().max_w(rems(46.)).child(body)),
                            ),
                    ),
            )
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
                        dialog::secondary_button("apply-servers", "Apply", cx)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.apply(window, cx);
                            })),
                    )
                    .child(
                        dialog::primary_button("save-servers", "OK", &focus, cx)
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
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
            "Ask for unknown hosts"
        );
        assert_eq!(
            choice_label(&SSH_BACKENDS, &SshBackend::default()),
            "Built-in"
        );
        assert_eq!(
            choice_label(&DATA_PROTECTION, &DataProtection::default()),
            "Private (encrypted)"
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
