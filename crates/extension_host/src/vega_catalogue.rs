//! VEGA's extension catalogue, in place of Zed's registry (`api.zed.dev`).
//!
//! The catalogue is a set of files on a GitHub release: `index.json` lists the
//! extensions, and each one's package is next to it. It is built by
//! `script/vega-extensions-catalogue` from the list in `vega/extensions.txt`.
//! There is no server, so VEGA searches the index itself, and there is one
//! version of each extension: the latest.

use std::sync::Arc;

use anyhow::{Context as _, Result, ensure};
use cloud_api_types::{ExtensionMetadata, ExtensionProvides};
use collections::BTreeSet;
use futures::AsyncReadExt as _;
use http_client::{AsyncBody, HttpClient};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

const CATALOGUE_URL: &str = "https://github.com/mahbubur001/vega/releases/download/extensions";
/// Set to use another catalogue, e.g. one served from a folder while testing.
const CATALOGUE_URL_VARIABLE: &str = "VEGA_EXTENSIONS_URL";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Catalogue {
    pub(crate) extensions: Vec<Entry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Entry {
    #[serde(flatten)]
    pub(crate) metadata: ExtensionMetadata,
    /// The package's file name, next to the index.
    archive: String,
    /// The package's SHA-256, in hex.
    sha256: String,
}

fn base_url() -> String {
    std::env::var(CATALOGUE_URL_VARIABLE)
        .ok()
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| CATALOGUE_URL.to_string())
        .trim_end_matches('/')
        .to_string()
}

async fn get(http_client: &dyn HttpClient, url: &str) -> Result<Vec<u8>> {
    let mut response = http_client
        .get(url, AsyncBody::empty(), true)
        .await
        .with_context(|| format!("downloading {url}"))?;
    ensure!(
        response.status().is_success(),
        "downloading {url}: status {}",
        response.status().as_u16()
    );
    let mut body = Vec::new();
    response
        .body_mut()
        .read_to_end(&mut body)
        .await
        .with_context(|| format!("downloading {url}"))?;
    Ok(body)
}

impl Catalogue {
    pub(crate) async fn fetch(http_client: &dyn HttpClient) -> Result<Self> {
        Self::fetch_from(http_client, &base_url()).await
    }

    async fn fetch_from(http_client: &dyn HttpClient, base_url: &str) -> Result<Self> {
        let index = get(http_client, &format!("{base_url}/index.json"))
            .await
            .context("couldn't load VEGA's extension catalogue")?;
        serde_json::from_slice(&index).context("VEGA's extension catalogue isn't valid")
    }

    /// The extensions with every word of `search` in the id, name or
    /// description that provide one of `provides`; name matches come first.
    pub(crate) fn search(
        self,
        search: Option<&str>,
        provides: Option<&BTreeSet<ExtensionProvides>>,
    ) -> Vec<ExtensionMetadata> {
        let words: Vec<String> = search
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let mut found: Vec<(bool, String, ExtensionMetadata)> = self
            .extensions
            .into_iter()
            .map(|entry| entry.metadata)
            .filter(|extension| {
                provides.is_none_or(|provides| {
                    provides.is_empty() || !provides.is_disjoint(&extension.manifest.provides)
                })
            })
            .filter_map(|extension| {
                let name = extension.manifest.name.to_lowercase();
                let title = format!("{} {name}", extension.id.to_lowercase());
                let description = extension
                    .manifest
                    .description
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase();
                words
                    .iter()
                    .all(|word| title.contains(word) || description.contains(word))
                    .then(|| {
                        let in_title = words.iter().all(|word| title.contains(word));
                        (!in_title, name, extension)
                    })
            })
            .collect();
        found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        found
            .into_iter()
            .map(|(_, _, extension)| extension)
            .collect()
    }

    pub(crate) fn with_ids(self, ids: &[Arc<str>]) -> Vec<ExtensionMetadata> {
        self.extensions
            .into_iter()
            .map(|entry| entry.metadata)
            .filter(|extension| ids.contains(&extension.id))
            .collect()
    }

    /// The entry to install. `version` is what the user picked, if they did.
    fn find(self, id: &str, version: Option<&str>) -> Result<Entry> {
        let entry = self
            .extensions
            .into_iter()
            .find(|entry| entry.metadata.id.as_ref() == id)
            .with_context(|| format!("\"{id}\" isn't in VEGA's extension catalogue"))?;
        let available = &entry.metadata.manifest.version;
        ensure!(
            version.is_none_or(|version| version == available.as_ref()),
            "VEGA's extension catalogue has {id} {available}, not {}",
            version.unwrap_or_default()
        );
        Ok(entry)
    }
}

/// Downloads an extension's package (a `.tar.gz`) and checks that it is the
/// one the index describes.
pub(crate) async fn download(
    http_client: &dyn HttpClient,
    id: &str,
    version: Option<&str>,
    is_compatible: impl FnOnce(&ExtensionMetadata) -> bool,
) -> Result<Vec<u8>> {
    download_from(http_client, &base_url(), id, version, is_compatible).await
}

async fn download_from(
    http_client: &dyn HttpClient,
    base_url: &str,
    id: &str,
    version: Option<&str>,
    is_compatible: impl FnOnce(&ExtensionMetadata) -> bool,
) -> Result<Vec<u8>> {
    let entry = Catalogue::fetch_from(http_client, base_url)
        .await?
        .find(id, version)?;
    ensure!(
        is_compatible(&entry.metadata),
        "{id} {} needs a newer VEGA",
        entry.metadata.manifest.version
    );
    ensure!(
        !entry.archive.contains(['/', '\\']),
        "{id}: unexpected package name {:?}",
        entry.archive
    );
    let package = get(http_client, &format!("{base_url}/{}", entry.archive)).await?;
    let actual = format!("{:x}", Sha256::digest(&package));
    ensure!(
        actual.eq_ignore_ascii_case(&entry.sha256),
        "{id}: the downloaded package doesn't match the catalogue (SHA-256 {actual}, expected {})",
        entry.sha256
    );
    Ok(package)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::executor::block_on;
    use http_client::{FakeHttpClient, Response};
    use serde_json::json;

    const BASE: &str = "https://example.com/catalogue";
    const PACKAGE: &[u8] = b"package";

    fn index() -> serde_json::Value {
        let entry = |id: &str, name: &str, description: &str, provides: &str| {
            json!({
                "id": id,
                "name": name,
                "version": "1.2.0",
                "description": description,
                "authors": ["Someone"],
                "repository": "https://example.com/repo",
                "schema_version": 1,
                "wasm_api_version": null,
                "provides": [provides],
                "published_at": "2026-12-24T00:00:00Z",
                "download_count": 0,
                "archive": format!("{id}-1.2.0.tar.gz"),
                "sha256": format!("{:x}", Sha256::digest(PACKAGE)),
            })
        };
        json!({ "extensions": [
            entry("toml", "TOML", "TOML support", "languages"),
            entry("nord", "Nord", "A theme that also colors TOML files", "themes"),
            entry("html", "HTML", "HTML support", "languages"),
        ]})
    }

    fn client(index: serde_json::Value) -> Arc<dyn HttpClient> {
        FakeHttpClient::create(move |request| {
            let index = index.to_string();
            async move {
                let (status, body) = match request.uri().path() {
                    "/catalogue/index.json" => (200, index.into_bytes()),
                    "/catalogue/toml-1.2.0.tar.gz" => (200, PACKAGE.to_vec()),
                    _ => (404, b"Not Found".to_vec()),
                };
                Ok(Response::builder().status(status).body(body.into())?)
            }
        })
    }

    fn catalogue() -> Catalogue {
        serde_json::from_value(index()).expect("valid index")
    }

    fn ids(extensions: Vec<ExtensionMetadata>) -> Vec<String> {
        extensions
            .into_iter()
            .map(|extension| extension.id.to_string())
            .collect()
    }

    fn install(
        index: serde_json::Value,
        id: &str,
        version: Option<&str>,
        compatible: bool,
    ) -> Result<Vec<u8>> {
        let client = client(index);
        block_on(download_from(client.as_ref(), BASE, id, version, |_| {
            compatible
        }))
    }

    #[test]
    fn searches_names_first_then_descriptions() {
        assert_eq!(
            ids(catalogue().search(None, None)),
            vec!["html", "nord", "toml"]
        );
        assert_eq!(
            ids(catalogue().search(Some("Toml"), None)),
            vec!["toml", "nord"]
        );
        assert_eq!(
            ids(catalogue().search(Some("toml theme"), None)),
            vec!["nord"]
        );
        let languages = BTreeSet::from_iter([ExtensionProvides::Languages]);
        assert_eq!(
            ids(catalogue().search(None, Some(&languages))),
            vec!["html", "toml"]
        );
        assert_eq!(
            ids(catalogue().search(None, Some(&BTreeSet::default()))).len(),
            3
        );
        assert_eq!(
            ids(catalogue().with_ids(&["html".into(), "gone".into()])),
            vec!["html"]
        );
    }

    #[test]
    fn downloads_a_package_and_explains_what_goes_wrong() {
        let message = |result: Result<Vec<u8>>| format!("{:#}", result.expect_err("fails"));

        assert_eq!(
            install(index(), "toml", None, true).expect("downloads"),
            PACKAGE
        );
        assert!(install(index(), "toml", Some("1.2.0"), true).is_ok());
        assert_eq!(
            message(install(index(), "archipelago-icons", None, true)),
            "\"archipelago-icons\" isn't in VEGA's extension catalogue"
        );
        assert!(
            message(install(index(), "toml", Some("1.0.0"), true)).contains("1.2.0, not 1.0.0")
        );
        assert!(message(install(index(), "toml", None, false)).contains("newer VEGA"));
        assert!(message(install(index(), "html", None, true)).contains("status 404"));

        let mut tampered = index();
        tampered["extensions"][0]["sha256"] = "00".into();
        assert!(message(install(tampered, "toml", None, true)).contains("doesn't match"));

        let mut outside = index();
        outside["extensions"][0]["archive"] = "../other/file.tar.gz".into();
        assert!(message(install(outside, "toml", None, true)).contains("unexpected package name"));
    }

    #[test]
    fn a_missing_catalogue_is_an_error() {
        let client = client(index());
        let error = block_on(Catalogue::fetch_from(
            client.as_ref(),
            "https://example.com/nowhere",
        ))
        .expect_err("no index there");
        assert!(format!("{error:#}").contains("couldn't load VEGA's extension catalogue"));
    }
}
