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

const API_URL: &str = "https://api.github.com/repos/mahbubur001/vega/releases?per_page=50";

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
    let mut response = http_client
        .get(API_URL, AsyncBody::default(), true)
        .await
        .context("asking GitHub for VEGA's releases")?;
    let mut body = Vec::new();
    response.body_mut().read_to_end(&mut body).await?;
    ensure!(
        response.status().is_success(),
        "GitHub answered {} when asked for VEGA's releases",
        response.status().as_u16()
    );
    let releases: Vec<Release> =
        serde_json::from_slice(&body).context("reading the list of VEGA's releases")?;
    Ok(newest(releases, channel, &file))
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
}
