//! Where VEGA's own builds are: the releases of its GitHub repository.
//!
//! A release is tagged `v1.2.3` for the stable channel and `v1.2.3-pre` for
//! preview, and holds the files named by [`file_name`]. They are made by
//! `.github/workflows/vega_release.yml`. The repository has other releases,
//! such as the extension catalogue's; those are skipped.

use std::sync::Arc;

use anyhow::{Context as _, Result, bail, ensure};
use http_client::{AsyncBody, HttpClient, HttpClientWithUrl};
use release_channel::{ReleaseChannel, vega_docs::VEGA_REPO_URL};
use semver::Version;
use serde::Deserialize;
use smol::io::AsyncReadExt as _;

use crate::ReleaseAsset;

const REPO: &str = "mahbubur001/vega";
const API_URL: &str = "https://api.github.com/repos/mahbubur001/vega/releases?per_page=50";
/// The ten newest releases, drafts left out.
const FEED_URL: &str = "https://github.com/mahbubur001/vega/releases.atom";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

fn tag_suffix(channel: ReleaseChannel) -> Result<&'static str> {
    match channel {
        ReleaseChannel::Stable => Ok(""),
        ReleaseChannel::Preview => Ok("-pre"),
        ReleaseChannel::Nightly | ReleaseChannel::Dev => {
            bail!("VEGA has no {} releases", channel.dev_name())
        }
    }
}

fn tag(channel: ReleaseChannel, version: &Version) -> Result<String> {
    let suffix = tag_suffix(channel)?;
    Ok(format!(
        "v{}.{}.{}{suffix}",
        version.major, version.minor, version.patch
    ))
}

/// The version `tag` is a release of, when it is one of `channel`.
fn version_of(tag: &str, channel: ReleaseChannel) -> Option<Version> {
    let version = tag
        .strip_prefix('v')?
        .strip_suffix(tag_suffix(channel).ok()?)?
        .parse::<Version>()
        .ok()?;
    (version.pre.is_empty() && version.build.is_empty()).then_some(version)
}

/// `asset` is the name upstream's server uses: `zed` or `zed-remote-server`.
fn file_name(asset: &str, os: &str, arch: &str) -> Result<String> {
    Ok(match (asset, os) {
        ("zed", "macos") => format!("VEGA-{arch}.dmg"),
        ("zed", "linux") => format!("vega-linux-{arch}.tar.gz"),
        ("zed", "windows") => format!("VEGA-{arch}.exe"),
        ("zed-remote-server", _) => format!("vega-remote-server-{os}-{arch}.gz"),
        _ => bail!("VEGA has no {asset} for {os}"),
    })
}

pub(crate) fn page_url(channel: ReleaseChannel, version: &Version) -> Option<String> {
    let tag = tag(channel, version).ok()?;
    Some(format!("{VEGA_REPO_URL}/releases/tag/{tag}"))
}

/// The file of that version, or of the newest release that has it.
pub(crate) async fn find(
    channel: ReleaseChannel,
    version: Option<&Version>,
    asset: &str,
    os: &str,
    arch: &str,
    http_client: Arc<HttpClientWithUrl>,
) -> Result<Option<ReleaseAsset>> {
    let file = file_name(asset, os, arch)?;
    if let Some(version) = version {
        // Its address is known, so GitHub's API, which limits how often it is
        // asked, isn't needed.
        let tag = tag(channel, version)?;
        return Ok(Some(ReleaseAsset {
            version: format!("{}.{}.{}", version.major, version.minor, version.patch),
            url: format!("{VEGA_REPO_URL}/releases/download/{tag}/{file}"),
        }));
    }
    tag_suffix(channel)?;
    match newest_from_api(channel, &file, &http_client).await {
        Ok(found) => Ok(found),
        // GitHub answers 60 anonymous requests an hour for an internet
        // address, which others may share. Its web pages have no such limit.
        Err(api_error) => {
            log::warn!("{api_error:#}; reading VEGA's releases from github.com");
            newest_from_web(channel, &file, http_client)
                .await
                .map_err(|web_error| {
                    api_error.context(format!("github.com didn't help either: {web_error:#}"))
                })
        }
    }
}

async fn newest_from_api(
    channel: ReleaseChannel,
    file: &str,
    http_client: &HttpClientWithUrl,
) -> Result<Option<ReleaseAsset>> {
    let body = get(API_URL, http_client).await?;
    let releases: Vec<Release> =
        serde_json::from_slice(&body).context("reading the list of VEGA's releases")?;
    Ok(newest(releases, channel, file))
}

async fn newest_from_web(
    channel: ReleaseChannel,
    file: &str,
    http_client: Arc<HttpClientWithUrl>,
) -> Result<Option<ReleaseAsset>> {
    let feed = get(FEED_URL, &http_client).await?;
    let feed = String::from_utf8_lossy(&feed);
    ensure!(
        feed.contains("<feed"),
        "{FEED_URL} isn't a list of releases"
    );
    for (version, tag) in releases_in_feed(&feed, channel) {
        let release = github_releases::release_from_web(REPO, &tag, http_client.clone()).await?;
        if let Some(asset) = release.assets.into_iter().find(|asset| asset.name == file) {
            return Ok(Some(ReleaseAsset {
                version: version.to_string(),
                url: asset.browser_download_url,
            }));
        }
    }
    Ok(None)
}

/// The versions of `channel` in the feed with their tags, newest first. Only
/// the feed's own links count: release notes are escaped, so a link in them
/// has no plain quotes.
fn releases_in_feed(feed: &str, channel: ReleaseChannel) -> Vec<(Version, String)> {
    let link = format!("href=\"{VEGA_REPO_URL}/releases/tag/");
    let mut releases: Vec<_> = feed
        .split(&link)
        .skip(1)
        .filter_map(|rest| {
            let (tag, _) = rest.split_once('"')?;
            Some((version_of(tag, channel)?, tag.to_string()))
        })
        .collect();
    releases.sort_by(|(a, _), (b, _)| b.cmp(a));
    releases
}

async fn get(url: &str, http_client: &HttpClientWithUrl) -> Result<Vec<u8>> {
    let mut response = http_client
        .get(url, AsyncBody::default(), true)
        .await
        .context("asking GitHub for VEGA's releases")?;
    let mut body = Vec::new();
    response.body_mut().read_to_end(&mut body).await?;
    ensure!(
        response.status().is_success(),
        "GitHub answered {} when asked for VEGA's releases",
        response.status().as_u16()
    );
    Ok(body)
}

fn newest(releases: Vec<Release>, channel: ReleaseChannel, file: &str) -> Option<ReleaseAsset> {
    releases
        .into_iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            let version = version_of(&release.tag_name, channel)?;
            let asset = release
                .assets
                .into_iter()
                .find(|asset| asset.name == file)?;
            Some((version, asset.browser_download_url))
        })
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(version, url)| ReleaseAsset {
            version: version.to_string(),
            url,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_newest_release_of_the_channel() {
        let releases = || -> Vec<Release> {
            let release = |tag: &str, draft: bool, file: &str| {
                serde_json::json!({
                    "tag_name": tag,
                    "draft": draft,
                    "assets": [{"name": file, "browser_download_url": format!("u/{tag}")}],
                })
            };
            serde_json::from_value(serde_json::json!([
                release("extensions", false, "VEGA-aarch64.dmg"),
                release("v1.40.0", true, "VEGA-aarch64.dmg"),
                release("v1.39.0", false, "other"),
                release("v1.9.0", false, "VEGA-aarch64.dmg"),
                release("v1.38.0-pre", false, "VEGA-aarch64.dmg"),
                release("v1.36.0", false, "VEGA-aarch64.dmg"),
            ]))
            .unwrap()
        };
        let newest = |channel| {
            newest(releases(), channel, "VEGA-aarch64.dmg").map(|found| (found.version, found.url))
        };
        assert_eq!(
            newest(ReleaseChannel::Stable),
            Some(("1.36.0".into(), "u/v1.36.0".into()))
        );
        assert_eq!(
            newest(ReleaseChannel::Preview),
            Some(("1.38.0".into(), "u/v1.38.0-pre".into()))
        );
        assert_eq!(newest(ReleaseChannel::Dev), None);
    }

    const FEED: &str = r#"<feed>
        <link type="text/html" rel="alternate" href="https://github.com/mahbubur001/vega/releases"/>
        <link rel="alternate" href="https://github.com/mahbubur001/vega/releases/tag/extensions"/>
        <link rel="alternate" href="https://github.com/mahbubur001/vega/releases/tag/v1.9.0-pre"/>
        <content>&lt;a href=&quot;https://github.com/mahbubur001/vega/releases/tag/v9.0.0-pre&quot;&gt;</content>
        <link rel="alternate" href="https://github.com/mahbubur001/vega/releases/tag/v1.38.0-pre"/>
        <link rel="alternate" href="https://github.com/mahbubur001/vega/releases/tag/v1.37.0-pre"/>
        <link rel="alternate" href="https://github.com/mahbubur001/vega/releases/tag/v1.39.0"/>
    </feed>"#;

    #[test]
    fn reads_the_versions_in_the_feed() {
        let tags = |channel| -> Vec<String> {
            releases_in_feed(FEED, channel)
                .into_iter()
                .map(|(_, tag)| tag)
                .collect()
        };
        assert_eq!(
            tags(ReleaseChannel::Preview),
            ["v1.38.0-pre", "v1.37.0-pre", "v1.9.0-pre"]
        );
        assert_eq!(tags(ReleaseChannel::Stable), ["v1.39.0"]);
    }

    /// GitHub's API refuses. `has_pages` is whether github.com still answers.
    async fn find_without_api(
        channel: ReleaseChannel,
        has_pages: bool,
    ) -> Result<Option<(String, String)>> {
        let client = http_client::FakeHttpClient::create(move |request| async move {
            let uri = request.uri().to_string();
            let (status, body) = match uri.as_str() {
                API_URL => (403, "rate limit exceeded"),
                _ if !has_pages => (500, ""),
                FEED_URL => (200, FEED),
                // The newest version has no file for this computer.
                "https://github.com/mahbubur001/vega/releases/expanded_assets/v1.38.0-pre" => {
                    (200, "<ul></ul>")
                }
                "https://github.com/mahbubur001/vega/releases/expanded_assets/v1.37.0-pre" => (
                    200,
                    r#"<a href="/mahbubur001/vega/releases/download/v1.37.0-pre/VEGA-aarch64.dmg">"#,
                ),
                _ => (404, ""),
            };
            Ok(http_client::Response::builder()
                .status(status)
                .body(body.to_string().into())?)
        });
        let found = find(channel, None, "zed", "macos", "aarch64", client).await?;
        Ok(found.map(|found| (found.version, found.url)))
    }

    #[gpui::test]
    async fn reads_the_web_pages_when_the_api_refuses() {
        assert_eq!(
            find_without_api(ReleaseChannel::Preview, true)
                .await
                .unwrap(),
            Some((
                "1.37.0".into(),
                "https://github.com/mahbubur001/vega/releases/download/v1.37.0-pre/VEGA-aarch64.dmg"
                    .into()
            ))
        );
        // Not "up to date" when the list can't be read.
        let error = find_without_api(ReleaseChannel::Preview, false)
            .await
            .unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains("403") && error.contains("500"), "{error}");
        assert!(
            find_without_api(ReleaseChannel::Stable, true)
                .await
                .is_err()
        );
    }
}
