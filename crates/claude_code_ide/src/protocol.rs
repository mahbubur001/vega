//! The messages Claude Code and an editor exchange: JSON-RPC 2.0 in the shape
//! of the Model Context Protocol, over a WebSocket. Worked out from Claude
//! Code's VS Code extension (2.1.337); there is no public specification.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The header in which Claude Code sends the token from the lock file.
pub(crate) const AUTHORIZATION_HEADER: &str = "x-claude-code-ide-authorization";

const PROTOCOL_VERSION: &str = "2024-11-05";

/// What `~/.claude/ide/<port>.lock` holds. Claude Code reads it to find the
/// editor whose terminal it was started in.
pub(crate) fn lock_file(pid: u32, workspace_folders: &[PathBuf], auth_token: &str) -> Value {
    json!({
        "pid": pid,
        "workspaceFolders": workspace_folders,
        "ideName": "VEGA",
        "transport": "ws",
        "runningInWindows": cfg!(windows),
        "authToken": auth_token,
    })
}

/// The editor's selection, as Claude Code shows it below its prompt.
/// Lines and characters count from zero; characters are UTF-16 units.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Selection {
    pub path: PathBuf,
    pub text: String,
    pub start: (u32, u32),
    pub end: (u32, u32),
}

impl Selection {
    pub(crate) fn notification(&self) -> Value {
        let position =
            |(line, character): (u32, u32)| json!({ "line": line, "character": character });
        json!({
            "jsonrpc": "2.0",
            "method": "selection_changed",
            "params": {
                "text": self.text,
                "filePath": self.path,
                "fileUrl": file_url(&self.path),
                "selection": {
                    "start": position(self.start),
                    "end": position(self.end),
                    "isEmpty": self.start == self.end,
                },
            },
        })
    }
}

pub(crate) fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for byte in path.to_string_lossy().bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                url.push(byte as char)
            }
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

/// The path a `file://` URL or a plain path names.
pub(crate) fn path_from_uri(uri: &str) -> PathBuf {
    let Some(encoded) = uri.strip_prefix("file://") else {
        return PathBuf::from(uri);
    };
    let bytes = encoded.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escaped = (bytes[index] == b'%')
            .then(|| encoded.get(index + 1..index + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                decoded.push(byte);
                index += 3;
            }
            None => {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
    }
    PathBuf::from(String::from_utf8_lossy(&decoded).into_owned())
}

/// A message from Claude Code, sorted by what the server does with it.
#[derive(Debug, PartialEq)]
pub(crate) enum Incoming {
    /// Answered at once with this reply.
    Reply(Value),
    /// A tool call: the editor answers it, possibly much later (a diff waits
    /// for the user).
    ToolCall {
        id: Value,
        name: String,
        arguments: Value,
    },
    /// Claude Code no longer wants the answer to this request.
    Cancelled { id: Value },
    /// A notification that needs nothing, or not JSON-RPC at all.
    Ignored,
}

pub(crate) fn incoming(message: &str) -> Incoming {
    let Ok(message) = serde_json::from_str::<Value>(message) else {
        return Incoming::Ignored;
    };
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return Incoming::Ignored;
    };
    let params = message.get("params");
    let Some(id) = message.get("id").cloned() else {
        return match (method, params.and_then(|params| params.get("requestId"))) {
            ("notifications/cancelled", Some(id)) => Incoming::Cancelled { id: id.clone() },
            _ => Incoming::Ignored,
        };
    };
    let result = match method {
        "initialize" => json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "VEGA", "version": env!("CARGO_PKG_VERSION") },
        }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "resources/list" => json!({ "resources": [] }),
        "prompts/list" => json!({ "prompts": [] }),
        "tools/call" => {
            let name = params
                .and_then(|params| params.get("name"))
                .and_then(Value::as_str);
            return match name {
                Some(name) => Incoming::ToolCall {
                    id,
                    name: name.to_string(),
                    arguments: params
                        .and_then(|params| params.get("arguments"))
                        .cloned()
                        .unwrap_or_else(|| json!({})),
                },
                None => Incoming::Reply(error(id, -32602, "tools/call needs a tool name")),
            };
        }
        _ => {
            return Incoming::Reply(error(id, -32601, &format!("Method not found: {method}")));
        }
    };
    Incoming::Reply(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// The reply to a tool call: its result as text items, or the reason it failed.
pub(crate) fn tool_reply(id: Value, result: Result<Vec<String>, String>) -> Value {
    let (texts, is_error) = match result {
        Ok(texts) => (texts, false),
        Err(reason) => (vec![reason], true),
    };
    let content: Vec<Value> = texts
        .into_iter()
        .map(|text| json!({ "type": "text", "text": text }))
        .collect();
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": content, "isError": is_error },
    })
}

/// The tools VEGA offers, with the names and arguments of VS Code's.
fn tools() -> Value {
    let text = |description: &str| json!({ "type": "string", "description": description });
    json!([
        {
            "name": "openDiff",
            "description": "Open a git diff for the file",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "old_file_path": text("Path to the file to show diff for."),
                    "new_file_path": text("Path the new contents are for."),
                    "new_file_contents": text("Contents of the new file."),
                    "tab_name": text("Name of the diff tab."),
                },
                "required": ["old_file_path", "new_file_path", "new_file_contents", "tab_name"],
            },
        },
        {
            "name": "getDiagnostics",
            "description": "Get language diagnostics from VEGA",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "uri": text("Optional file URI to get diagnostics for. If not provided, gets diagnostics for all files."),
                },
            },
        },
        {
            "name": "close_tab",
            "description": "Close a diff tab by name",
            "inputSchema": {
                "type": "object",
                "properties": { "tab_name": text("Name of the tab to close.") },
                "required": ["tab_name"],
            },
        },
        {
            "name": "closeAllDiffTabs",
            "description": "Close all diff tabs in the editor",
            "inputSchema": { "type": "object", "properties": {} },
        },
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_file_has_what_claude_code_reads() {
        let lock = lock_file(42, &[PathBuf::from("/work/site")], "token");
        assert_eq!(lock["pid"], 42);
        assert_eq!(lock["workspaceFolders"], json!(["/work/site"]));
        assert_eq!(lock["transport"], "ws");
        assert_eq!(lock["authToken"], "token");
        assert_eq!(lock["ideName"], "VEGA");
    }

    #[test]
    fn selection_notification_matches_vs_code() {
        let selection = Selection {
            path: PathBuf::from("/work/my site/a b.php"),
            text: "echo 1;".into(),
            start: (2, 4),
            end: (2, 11),
        };
        assert_eq!(
            selection.notification(),
            json!({
                "jsonrpc": "2.0",
                "method": "selection_changed",
                "params": {
                    "text": "echo 1;",
                    "filePath": "/work/my site/a b.php",
                    "fileUrl": "file:///work/my%20site/a%20b.php",
                    "selection": {
                        "start": { "line": 2, "character": 4 },
                        "end": { "line": 2, "character": 11 },
                        "isEmpty": false,
                    },
                },
            })
        );
        let cursor = Selection {
            start: (5, 0),
            end: (5, 0),
            text: String::new(),
            ..selection
        };
        assert_eq!(
            cursor.notification()["params"]["selection"]["isEmpty"],
            true
        );
    }

    #[test]
    fn uris_and_paths_round_trip() {
        let path = PathBuf::from("/work/my site/ñ.php");
        assert_eq!(path_from_uri(&file_url(&path)), path);
        assert_eq!(
            path_from_uri("/plain/path.rs"),
            PathBuf::from("/plain/path.rs")
        );
        assert_eq!(
            path_from_uri("file:///a/100%.txt"),
            PathBuf::from("/a/100%.txt")
        );
    }

    fn reply(message: &str) -> Value {
        match incoming(message) {
            Incoming::Reply(reply) => reply,
            other => panic!("expected a reply, got {other:?}"),
        }
    }

    #[test]
    fn replies_to_the_handshake() {
        let initialize = reply(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
        assert_eq!(initialize["id"], 1);
        assert_eq!(initialize["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert!(initialize["result"]["capabilities"]["tools"].is_object());

        let tools = reply(r#"{"jsonrpc":"2.0","id":"a","method":"tools/list"}"#);
        assert_eq!(tools["id"], "a");
        let names: Vec<&str> = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "openDiff",
                "getDiagnostics",
                "close_tab",
                "closeAllDiffTabs"
            ]
        );

        let unknown = reply(r#"{"jsonrpc":"2.0","id":3,"method":"nope"}"#);
        assert_eq!(unknown["error"]["code"], -32601);

        assert_eq!(
            incoming(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
            Incoming::Ignored
        );
        assert_eq!(incoming("not json"), Incoming::Ignored);
    }

    #[test]
    fn tool_calls_and_cancellations_are_told_apart() {
        assert_eq!(
            incoming(
                r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"close_tab","arguments":{"tab_name":"x"}}}"#
            ),
            Incoming::ToolCall {
                id: json!(7),
                name: "close_tab".into(),
                arguments: json!({ "tab_name": "x" }),
            }
        );
        assert_eq!(
            incoming(
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":7}}"#
            ),
            Incoming::Cancelled { id: json!(7) }
        );
        let missing_name = reply(r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{}}"#);
        assert_eq!(missing_name["error"]["code"], -32602);
    }

    #[test]
    fn tool_replies_carry_text_items() {
        let accepted = tool_reply(json!(1), Ok(vec!["FILE_SAVED".into(), "new text".into()]));
        assert_eq!(
            accepted["result"]["content"],
            json!([
                { "type": "text", "text": "FILE_SAVED" },
                { "type": "text", "text": "new text" },
            ])
        );
        assert_eq!(accepted["result"]["isError"], false);
        let failed = tool_reply(json!(2), Err("no such tab".into()));
        assert_eq!(failed["result"]["isError"], true);
    }
}
