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

fn file_url(path: &Path) -> String {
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

/// The reply to a message from Claude Code, or `None` for a notification
/// (a message without an id) and for anything that isn't JSON-RPC.
pub(crate) fn reply(message: &str) -> Option<Value> {
    let message: Value = serde_json::from_str(message).ok()?;
    let id = message.get("id")?.clone();
    let method = message.get("method")?.as_str()?;
    let result = match method {
        "initialize" => json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "VEGA", "version": env!("CARGO_PKG_VERSION") },
        }),
        "ping" => json!({}),
        // VEGA offers no tools yet (VS Code's are openDiff, getDiagnostics…):
        // it only reports the selection.
        "tools/list" => json!({ "tools": [] }),
        "resources/list" => json!({ "resources": [] }),
        "prompts/list" => json!({ "prompts": [] }),
        _ => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") },
            }));
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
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
    fn replies_to_the_handshake() {
        let initialize =
            reply(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#).unwrap();
        assert_eq!(initialize["id"], 1);
        assert_eq!(initialize["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert!(initialize["result"]["capabilities"]["tools"].is_object());

        let tools = reply(r#"{"jsonrpc":"2.0","id":"a","method":"tools/list"}"#).unwrap();
        assert_eq!(tools["id"], "a");
        assert_eq!(tools["result"]["tools"], json!([]));

        let unknown =
            reply(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{}}"#).unwrap();
        assert_eq!(unknown["error"]["code"], -32601);

        assert_eq!(
            reply(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
            None
        );
        assert_eq!(reply("not json"), None);
    }
}
