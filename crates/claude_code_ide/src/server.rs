//! The local WebSocket server Claude Code connects to.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result};
use async_tungstenite::tungstenite::Message;
use async_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use async_tungstenite::tungstenite::http::{HeaderValue, StatusCode};
use futures::channel::{mpsc, oneshot};
use futures::stream::FuturesUnordered;
use futures::{FutureExt as _, StreamExt as _, select_biased};
use parking_lot::Mutex;
use serde_json::Value;
use smol::net::{TcpListener, TcpStream};

use crate::protocol::{self, Incoming, Selection};

#[derive(Default)]
struct Shared {
    /// One sender per connected Claude Code.
    clients: Vec<mpsc::UnboundedSender<String>>,
    selection: Option<Selection>,
}

/// Names one tool call: the connection it came over and its request id.
pub(crate) type CallKey = (u64, String);

/// What the editor answers a tool call with: text items, or why it failed.
pub(crate) type ToolResult = Result<Vec<String>, String>;

/// What a connection asks of the editor.
pub(crate) enum ServerEvent {
    ToolCall {
        key: CallKey,
        name: String,
        arguments: Value,
        respond: oneshot::Sender<ToolResult>,
    },
    /// The answer to this call is no longer wanted: Claude Code cancelled it
    /// or went away.
    Cancelled { key: CallKey },
}

/// The handle the app keeps: it publishes the selection and owns the lock file.
pub(crate) struct Server {
    port: u16,
    auth_token: String,
    shared: Arc<Mutex<Shared>>,
    events: mpsc::UnboundedSender<ServerEvent>,
    /// Set at quit: closing the windows then must not write the lock file again.
    lock_file_removed: AtomicBool,
}

impl Server {
    /// Binds a free local port. `serve` must then be run to accept connections.
    pub(crate) async fn bind() -> Result<(Self, TcpListener, mpsc::UnboundedReceiver<ServerEvent>)>
    {
        // Port 0 lets the system choose; VS Code picks from the same range by hand.
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .context("binding a local port for Claude Code")?;
        let port = listener.local_addr()?.port();
        let (events, received_events) = mpsc::unbounded();
        let server = Self {
            port,
            auth_token: uuid::Uuid::new_v4().to_string(),
            shared: Arc::default(),
            events,
            lock_file_removed: AtomicBool::new(false),
        };
        Ok((server, listener, received_events))
    }

    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    fn lock_path(&self) -> PathBuf {
        paths::home_dir()
            .join(".claude")
            .join("ide")
            .join(format!("{}.lock", self.port))
    }

    /// Writes the lock file Claude Code finds this editor by. Only the user
    /// may read it: it holds the token a connection must present.
    pub(crate) fn write_lock_file(&self, workspace_folders: &[PathBuf]) -> Result<()> {
        if self.lock_file_removed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let path = self.lock_path();
        let folder = path.parent().context("lock file has no folder")?;
        std::fs::create_dir_all(folder)?;
        let lock = protocol::lock_file(std::process::id(), workspace_folders, &self.auth_token);
        #[cfg(unix)]
        {
            use std::io::Write as _;
            use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&path)?;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            file.write_all(lock.to_string().as_bytes())?;
        }
        #[cfg(not(unix))]
        std::fs::write(&path, lock.to_string())?;
        // A write that raced with quitting must not leave the file behind.
        if self.lock_file_removed.load(Ordering::SeqCst) {
            std::fs::remove_file(&path).ok();
        }
        Ok(())
    }

    pub(crate) fn remove_lock_file(&self) {
        self.lock_file_removed.store(true, Ordering::SeqCst);
        if let Err(error) = std::fs::remove_file(self.lock_path())
            && error.kind() != std::io::ErrorKind::NotFound
        {
            log::warn!("couldn't remove Claude Code's lock file: {error}");
        }
    }

    /// Sends the selection to every connected Claude Code, and keeps it for
    /// those that connect later.
    pub(crate) fn set_selection(&self, selection: Selection) {
        let mut shared = self.shared.lock();
        if shared.selection.as_ref() == Some(&selection) {
            return;
        }
        let message = selection.notification().to_string();
        shared.selection = Some(selection);
        shared
            .clients
            .retain(|client| client.unbounded_send(message.clone()).is_ok());
    }

    /// Accepts connections until the listener fails.
    pub(crate) fn serve(&self, listener: TcpListener) -> impl Future<Output = ()> + use<> {
        let shared = self.shared.clone();
        let auth_token = self.auth_token.clone();
        let events = self.events.clone();
        async move {
            let mut next_connection_id = 0;
            loop {
                let stream = match listener.accept().await {
                    Ok((stream, _)) => stream,
                    Err(error) => {
                        log::error!("Claude Code server stopped accepting connections: {error}");
                        return;
                    }
                };
                next_connection_id += 1;
                smol::spawn(connection(
                    next_connection_id,
                    stream,
                    shared.clone(),
                    auth_token.clone(),
                    events.clone(),
                ))
                .detach();
            }
        }
    }
}

/// Removes the lock files of VEGA processes that are gone (a crash skips the
/// cleanup at quit): those named VEGA whose port nothing listens on.
pub(crate) async fn remove_stale_lock_files() {
    let folder = paths::home_dir().join(".claude").join("ide");
    let Ok(entries) = std::fs::read_dir(&folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let port = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".lock"))
            .and_then(|port| port.parse::<u16>().ok());
        let is_vega = std::fs::read_to_string(&path)
            .ok()
            .and_then(|lock| serde_json::from_str::<serde_json::Value>(&lock).ok())
            .is_some_and(|lock| lock["ideName"] == "VEGA");
        let Some(port) = port.filter(|_| is_vega) else {
            continue;
        };
        if TcpStream::connect(("127.0.0.1", port)).await.is_err() {
            std::fs::remove_file(&path).ok();
        }
    }
}

#[expect(
    clippy::result_large_err,
    reason = "the handshake callback's signature is tungstenite's"
)]
async fn connection(
    connection_id: u64,
    stream: TcpStream,
    shared: Arc<Mutex<Shared>>,
    auth_token: String,
    events: mpsc::UnboundedSender<ServerEvent>,
) {
    let authorize = |request: &Request, mut response: Response| {
        let token = request
            .headers()
            .get(protocol::AUTHORIZATION_HEADER)
            .and_then(|value| value.to_str().ok());
        if token != Some(auth_token.as_str()) {
            let mut refusal = ErrorResponse::new(Some("Unauthorized".to_string()));
            *refusal.status_mut() = StatusCode::UNAUTHORIZED;
            return Err(refusal);
        }
        // A client that asks for the "mcp" subprotocol expects it confirmed.
        let asks_for_mcp = request
            .headers()
            .get("sec-websocket-protocol")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|protocols| protocols.split(',').any(|name| name.trim() == "mcp"));
        if asks_for_mcp {
            response
                .headers_mut()
                .insert("sec-websocket-protocol", HeaderValue::from_static("mcp"));
        }
        Ok(response)
    };
    let socket = match async_tungstenite::accept_hdr_async(stream, authorize).await {
        Ok(socket) => socket,
        Err(error) => {
            log::warn!("refused a connection to the Claude Code server: {error}");
            return;
        }
    };
    log::info!("Claude Code connected");
    let (mut outgoing, mut incoming) = socket.split();
    let (sender, mut notifications) = mpsc::unbounded();
    {
        let mut shared = shared.lock();
        if let Some(selection) = &shared.selection {
            sender
                .unbounded_send(selection.notification().to_string())
                .ok();
        }
        shared.clients.push(sender);
    }
    // Tool calls the editor hasn't answered yet (a diff waits for the user).
    let mut pending_calls = FuturesUnordered::new();
    let mut pending_keys: Vec<CallKey> = Vec::new();
    loop {
        let to_send = select_biased! {
            message = incoming.next().fuse() => match message {
                Some(Ok(Message::Text(text))) => match protocol::incoming(text.as_str()) {
                    Incoming::Reply(reply) => Some(Message::text(reply.to_string())),
                    Incoming::ToolCall { id, name, arguments } => {
                        let key = (connection_id, id.to_string());
                        let (respond, response) = oneshot::channel();
                        let event = ServerEvent::ToolCall {
                            key: key.clone(),
                            name,
                            arguments,
                            respond,
                        };
                        if events.unbounded_send(event).is_ok() {
                            pending_keys.push(key.clone());
                            pending_calls.push(async move { (id, key, response.await) });
                        }
                        None
                    }
                    Incoming::Cancelled { id } => {
                        let key = (connection_id, id.to_string());
                        events.unbounded_send(ServerEvent::Cancelled { key }).ok();
                        None
                    }
                    Incoming::Ignored => None,
                },
                Some(Ok(Message::Ping(payload))) => Some(Message::Pong(payload)),
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => None,
            },
            notification = notifications.next().fuse() => match notification {
                Some(notification) => Some(Message::text(notification)),
                None => break,
            },
            answered = pending_calls.select_next_some() => {
                let (id, key, result) = answered;
                pending_keys.retain(|pending| pending != &key);
                let result = result.unwrap_or_else(|_| Err("VEGA dropped the request".to_string()));
                Some(Message::text(protocol::tool_reply(id, result).to_string()))
            },
        };
        if let Some(message) = to_send
            && outgoing.send(message).await.is_err()
        {
            break;
        }
    }
    // Whatever was still open (a diff tab) is of no use without its asker.
    for key in pending_keys {
        events.unbounded_send(ServerEvent::Cancelled { key }).ok();
    }
    log::info!("Claude Code disconnected");
}
