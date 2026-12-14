//! Signed in-app updates. This module holds what every platform shares: the feed fetch with its
//! GitHub redirect binding, manifest validation, signature checks and version policy. The
//! platform modules install an archive the shared code has already proven authentic.

use std::io::{self, Read};
use std::time::Duration;

use minisign_verify::PublicKey;
use reqwest::{Url, blocking::Client};
use semver::Version;
use serde::Deserialize;

#[cfg(target_os = "linux")]
pub(crate) mod channel;
mod download;
pub(crate) mod feed;
#[cfg(target_os = "linux")]
pub(crate) mod linux;
pub(crate) mod signature;
#[cfg(windows)]
pub(crate) mod windows;

use signature::{MAX_SIGNATURE_BYTES, verify_manifest};

const MAX_FEED_BYTES: u64 = 16 * 1024;
// Match the packaging archive, aggregate uncompressed, and individual member limits.
const MAX_PACKAGE_BYTES: u64 = 771 * 1024 * 1024;

pub(crate) type UpdateResult<T> = Result<T, String>;

pub(crate) fn fail(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// What distinguishes one platform's feed: its files, the signed comment prefix and archive.
pub(crate) struct Spec {
    pub target: &'static str,
    pub feed_file: &'static str,
    pub signature_file: &'static str,
    pub comment_prefix: &'static str,
    pub extension: &'static str,
    /// Bounds the manifest, signature and archive requests together.
    pub timeout: Duration,
}

#[cfg(any(windows, test))]
pub(crate) const WINDOWS: Spec = Spec {
    target: "x86_64-pc-windows-msvc",
    feed_file: "windows-update.json",
    signature_file: "windows-update.json.minisig",
    comment_prefix: "voidview windows-update",
    extension: "zip",
    timeout: Duration::from_secs(75),
};

#[cfg(any(target_os = "linux", test))]
pub(crate) const LINUX: Spec = Spec {
    target: "x86_64-unknown-linux-gnu",
    feed_file: "linux-update.json",
    signature_file: "linux-update.json.minisig",
    comment_prefix: "voidview linux-update",
    extension: "tar.gz",
    timeout: Duration::from_secs(900),
};

impl Spec {
    pub(crate) fn archive_name(&self, version: &Version) -> String {
        format!("voidview-{version}-{}.{}", self.target, self.extension)
    }

    #[cfg(test)]
    pub(crate) fn trusted_comment(&self, version: &str, filename: &str) -> String {
        signature::trusted_comment(self.comment_prefix, version, filename)
    }
}

/// Why a feed check produced no update. An unverifiable manifest is reported on its own so the
/// UI can say the update was refused rather than that the check failed.
#[derive(Debug)]
pub(crate) enum CheckError {
    Unverified(String),
    Failed(String),
    /// The feed could not be reached or answered with an error status.
    Unreachable(String),
}

impl From<String> for CheckError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<&str> for CheckError {
    fn from(error: &str) -> Self {
        Self::Failed(error.to_owned())
    }
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unverified(error) | Self::Failed(error) | Self::Unreachable(error) => {
                f.write_str(error)
            }
        }
    }
}

pub(crate) fn read_capped(response: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    response.take(limit + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Downloads the detached signature that sits next to the manifest. Every failure is an
/// unverifiable update; there is no digest-only fallback.
fn fetch_signature(client: &Client, directory: &Url, file: &str) -> Result<Vec<u8>, CheckError> {
    let unverified = |reason: &str| CheckError::Unverified(reason.to_owned());
    let response = client
        .get(directory.join(file).map_err(fail)?)
        .send()
        .map_err(|error| CheckError::Unverified(fail(error.without_url())))?;
    if !response.status().is_success() {
        return Err(CheckError::Unverified(format!(
            "update signature request returned {}",
            response.status()
        )));
    }
    let bytes = read_capped(response, MAX_SIGNATURE_BYTES)
        .map_err(|_| unverified("failed to read the update signature"))?;
    if bytes.len() as u64 > MAX_SIGNATURE_BYTES {
        return Err(unverified("update signature is too large"));
    }
    Ok(bytes)
}

/// The release a signed manifest describes.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Asset {
    pub version: String,
    pub filename: String,
    pub sha256: String,
    pub size: u64,
}

impl Asset {
    fn parse(spec: &Spec, bytes: &[u8]) -> UpdateResult<Self> {
        if bytes.len() as u64 > MAX_FEED_BYTES {
            return Err("update feed is too large".into());
        }
        let asset: Self = serde_json::from_slice(bytes).map_err(fail)?;
        let version = Version::parse(&asset.version).map_err(fail)?;
        if !version.pre.is_empty()
            || !version.build.is_empty()
            || asset.filename != spec.archive_name(&version)
            || !(1..=MAX_PACKAGE_BYTES).contains(&asset.size)
            || asset.sha256.len() != 64
            || !asset.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("invalid update release metadata".into());
        }
        Ok(asset)
    }
}

/// A newer release whose manifest verified, with the client and directory to fetch it from.
#[derive(Debug)]
pub(crate) struct Checked {
    pub asset: Asset,
    pub client: Client,
    pub directory: Url,
}

impl Checked {
    pub(crate) fn archive_url(&self) -> UpdateResult<Url> {
        self.directory.join(&self.asset.filename).map_err(fail)
    }
}

fn builder(https_only: bool, timeout: Duration) -> reqwest::blocking::ClientBuilder {
    let builder = net::client_builder()
        .https_only(https_only)
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout);
    #[cfg(test)]
    let builder = if https_only {
        builder
    } else {
        builder.no_proxy()
    };
    builder
}

fn unreachable(error: impl std::fmt::Display) -> CheckError {
    CheckError::Unreachable(error.to_string())
}

fn asset_client(spec: &Spec, https_only: bool, github: bool) -> Result<Client, CheckError> {
    let policy = if github {
        reqwest::redirect::Policy::custom(|attempt| {
            if feed::github_asset_redirect(attempt.url(), attempt.previous().len()) {
                attempt.follow()
            } else {
                attempt.error("GitHub asset redirect refused")
            }
        })
    } else {
        reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() > feed::MAX_REDIRECTS {
                attempt.error("too many update redirects")
            } else if !feed::redirect_allowed(attempt.url(), https_only) {
                attempt.error("update redirect to a non-HTTPS URL refused")
            } else {
                attempt.follow()
            }
        })
    };
    builder(https_only || github, spec.timeout)
        .redirect(policy)
        .build()
        .map_err(fail)
        .map_err(Into::into)
}

/// Fetches the manifest, following up to `MAX_REDIRECTS` redirects by hand so every hop is
/// validated. Returns the manifest response, the directory its siblings live in (the last
/// non-CDN URL of the chain) and the release tag when the chain went through GitHub.
fn fetch_manifest(
    spec: &Spec,
    directory: &Url,
    https_only: bool,
) -> Result<(reqwest::blocking::Response, Url, Option<Version>), CheckError> {
    let client = builder(https_only, spec.timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(fail)?;
    let mut url = directory.join(spec.feed_file).map_err(fail)?;
    let mut stage = feed::stage_of(&url, spec.feed_file);
    let mut tagged: Option<(Url, Version)> = None;
    for hop in 0..=feed::MAX_REDIRECTS {
        let response = client
            .get(url.clone())
            .send()
            .map_err(|error| unreachable(error.without_url()))?;
        let status = response.status();
        if !matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            if matches!(stage, feed::Stage::Latest { .. }) {
                return Err(format!("GitHub latest release returned {status}").into());
            }
            let base = match tagged {
                Some((release, version)) => (release, Some(version)),
                None => (url, None),
            };
            return Ok((response, base.0, base.1));
        }
        if hop == feed::MAX_REDIRECTS {
            return Err("too many update redirects".into());
        }
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or("invalid update redirect")?;
        let (next, next_stage) =
            feed::next_hop(&stage, &url, location, spec.feed_file, https_only)?;
        if let feed::Stage::Tagged(version) = &next_stage {
            tagged = Some((next.clone(), version.clone()));
        }
        url = next;
        stage = next_stage;
    }
    Err("too many update redirects".into())
}

/// Runs `check` on each feed in order. Only a transport, DNS or HTTP-status failure moves on to
/// the next feed; a signature or policy rejection ends the check, so a fallback can never
/// launder a refused manifest.
pub(crate) fn first_reachable<T>(
    feeds: &[Url],
    mut check: impl FnMut(&Url) -> Result<T, CheckError>,
) -> Result<T, CheckError> {
    let mut result = Err(CheckError::Failed("no update feed".into()));
    for feed in feeds {
        result = check(feed);
        if !matches!(result, Err(CheckError::Unreachable(_))) {
            break;
        }
    }
    result
}

/// `first_reachable` over `check_feed` for one platform's spec.
#[cfg(target_os = "linux")]
pub(crate) fn check_feeds(
    spec: &Spec,
    feeds: &[Url],
    installed: &Version,
    https_only: bool,
    keys: &[PublicKey],
) -> Result<Option<Checked>, CheckError> {
    first_reachable(feeds, |feed| {
        check_feed(spec, feed.clone(), installed, https_only, keys)
    })
}

/// Checks the feed. The manifest must be signed by one of `keys`: production passes the
/// embedded trust root and tests pass throwaway keys. `None` means nothing newer than
/// `installed` is published.
pub(crate) fn check_feed(
    spec: &Spec,
    directory: Url,
    installed: &Version,
    https_only: bool,
    keys: &[PublicKey],
) -> Result<Option<Checked>, CheckError> {
    // A misconfigured plain-HTTP feed is a failure, not an outage: it must stay visible instead
    // of silently handing the check to the fallback.
    if https_only && directory.scheme() != "https" {
        return Err("update feed must use HTTPS".into());
    }
    let (response, asset_directory, tag) = fetch_manifest(spec, &directory, https_only)?;
    let asset_directory = asset_directory.join("./").map_err(fail)?;
    let client = asset_client(spec, https_only, tag.is_some())?;
    if !response.status().is_success() {
        return Err(CheckError::Unreachable(format!(
            "update feed returned {}",
            response.status()
        )));
    }
    let bytes = read_capped(response, MAX_FEED_BYTES)
        .map_err(|_| unreachable("failed to read update feed"))?;
    // The manifest is only trusted once a maintainer signature covers these exact bytes and
    // names this platform, version and archive; the semver and digest checks still apply.
    let signature = fetch_signature(&client, &asset_directory, spec.signature_file)?;
    let signed = verify_manifest(&bytes, &signature, keys).map_err(CheckError::Unverified)?;
    let asset = Asset::parse(spec, &bytes)?;
    if !signed.is_for(spec.comment_prefix, &asset.version, &asset.filename) {
        return Err(CheckError::Unverified(
            "update signature is for a different release".into(),
        ));
    }
    let version = Version::parse(&asset.version).map_err(fail)?;
    feed::verify_tag_version(tag.as_ref(), &version)?;
    if version <= *installed {
        return Ok(None);
    }
    Ok(Some(Checked {
        asset,
        client,
        directory: asset_directory,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_requires_exact_stable_archive_and_full_sha256() {
        for (spec, name) in [
            (&WINDOWS, "voidview-1.2.3-x86_64-pc-windows-msvc.zip"),
            (&LINUX, "voidview-1.2.3-x86_64-unknown-linux-gnu.tar.gz"),
        ] {
            let good = serde_json::json!({
                "version": "1.2.3",
                "filename": name,
                "sha256": "a".repeat(64),
                "size": 123,
            });
            assert!(Asset::parse(spec, &serde_json::to_vec(&good).unwrap()).is_ok());
            for (key, value) in [
                ("filename", serde_json::json!("../voidview.zip")),
                ("filename", serde_json::json!("voidview-1.2.3-other.tar.gz")),
                ("version", serde_json::json!("1.2.3-beta")),
                ("sha256", serde_json::json!("a")),
                ("size", serde_json::json!(MAX_PACKAGE_BYTES + 1)),
                ("size", serde_json::json!(0)),
            ] {
                let mut invalid = good.clone();
                invalid[key] = value;
                assert!(
                    Asset::parse(spec, &serde_json::to_vec(&invalid).unwrap()).is_err(),
                    "{key}"
                );
            }
        }
        let windows = serde_json::json!({
            "version": "1.2.3",
            "filename": "voidview-1.2.3-x86_64-pc-windows-msvc.zip",
            "sha256": "a".repeat(64),
            "size": 123,
        });
        assert!(Asset::parse(&LINUX, &serde_json::to_vec(&windows).unwrap()).is_err());
    }

    #[test]
    fn platform_specs_use_distinct_feed_files_and_signature_prefixes() {
        assert_ne!(WINDOWS.feed_file, LINUX.feed_file);
        assert_ne!(WINDOWS.comment_prefix, LINUX.comment_prefix);
        assert_eq!(LINUX.signature_file, format!("{}.minisig", LINUX.feed_file));
        assert_eq!(
            LINUX.trusted_comment("1.2.3", "f"),
            "voidview linux-update 1.2.3 f"
        );
    }
}
