//! Browsing a server's folders with settings that may not be saved yet (the
//! Deployment path picker in the servers dialog).

use std::sync::Arc;

use tokio::sync::Mutex;

use super::Engine;
use crate::config::Server;
use crate::error::{ErrorCode, RemoteError, Result};
use crate::protocol::RemoteClient;

/// One connection to a server, kept open while a folder picker is shown.
pub struct FolderBrowser {
    client: Mutex<Option<Box<dyn RemoteClient>>>,
}

impl Engine {
    /// Connects to `server` (asking for a password or host key as needed) for
    /// browsing its folders.
    pub async fn browse_folders(self: &Arc<Self>, server: &Server) -> Result<FolderBrowser> {
        let client = crate::manager::connect_interactive(server, &self.manager.ctx).await?;
        Ok(FolderBrowser {
            client: Mutex::new(Some(client)),
        })
    }
}

impl FolderBrowser {
    /// Names of the folders in `path`, sorted case-insensitively. Symlinks to
    /// folders count as folders.
    pub async fn folders(&self, path: &str) -> Result<Vec<String>> {
        let mut client = self.client.lock().await;
        let client = client.as_mut().ok_or_else(closed)?;
        let mut names: Vec<String> = client
            .list(path)
            .await?
            .into_iter()
            .filter(|entry| entry.stat.is_dir())
            .map(|entry| entry.name)
            .collect();
        names.sort_by_key(|name| name.to_lowercase());
        Ok(names)
    }

    pub async fn close(&self) {
        if let Some(mut client) = self.client.lock().await.take() {
            client.close().await;
        }
    }
}

fn closed() -> RemoteError {
    RemoteError::new(ErrorCode::Connection, "The connection was closed.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ConfigStore, ServerType};
    use crate::credentials::Credentials;
    use crate::prompt::NoPrompt;

    #[tokio::test]
    async fn lists_only_folders_sorted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("server");
        std::fs::create_dir_all(root.join("www/Beta")).unwrap();
        std::fs::create_dir_all(root.join("www/alpha")).unwrap();
        std::fs::write(root.join("www/index.html"), "").unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = ConfigStore::load_with(&project, dir.path().join("servers.json"));
        let engine = Engine::with_parts(
            &project,
            Arc::new(NoPrompt),
            Arc::new(Credentials::memory()),
            store,
        );
        let mut server = Server::new("local", "Local", ServerType::Local);
        server.root_path = root.to_string_lossy().replace('\\', "/");
        let browser = engine.browse_folders(&server).await.unwrap();
        let www = format!("{}/www", server.root_path);
        assert_eq!(browser.folders(&www).await.unwrap(), ["alpha", "Beta"]);
        browser.close().await;
        assert!(browser.folders(&www).await.is_err());
    }
}
