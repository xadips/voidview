use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use reqwest::{Url, blocking::Client};
use self_update::{Release, ReleaseAsset, ReleaseSource, VersionStatus, backends::custom::Update};
use semver::Version;
use serde::Deserialize;

#[path = "windows_update_bundle.rs"]
mod bundle;
#[path = "windows_update_http.rs"]
mod http;
use crate::windows_update_signature::{MAX_SIGNATURE_BYTES, SIGNATURE_FILE, verify_manifest};
use bundle::{Backup, check_bundle, read_marker, verify_archive};

const TARGET: &str = "x86_64-pc-windows-msvc";
const FEED_FILE: &str = "windows-update.json";
const MAX_FEED_BYTES: u64 = 16 * 1024;
// Match the packaging archive, aggregate uncompressed, and individual member limits.
const MAX_PACKAGE_BYTES: u64 = 771 * 1024 * 1024;
const REPARSE_POINT: u32 = 0x400;

type UpdateResult<T> = Result<T, String>;

fn fail(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Why a feed check produced no update. An unverifiable manifest is reported on its own so the
/// UI can say the update was refused rather than that the check failed.
#[derive(Debug)]
pub(super) enum CheckError {
    Unverified(String),
    Failed(String),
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
            Self::Unverified(error) | Self::Failed(error) => f.write_str(error),
        }
    }
}

fn read_capped(response: reqwest::blocking::Response, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    response.take(limit + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Downloads the detached signature that sits next to the manifest. Every failure is an
/// unverifiable update; there is no digest-only fallback.
fn fetch_signature(client: &Client, directory: &Url) -> Result<Vec<u8>, CheckError> {
    let unverified = |reason: &str| CheckError::Unverified(reason.to_owned());
    let response = client
        .get(directory.join(SIGNATURE_FILE).map_err(fail)?)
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

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    version: String,
    filename: String,
    sha256: String,
    size: u64,
}

impl Asset {
    fn parse(bytes: &[u8]) -> UpdateResult<Self> {
        if bytes.len() as u64 > MAX_FEED_BYTES {
            return Err("Windows update feed is too large".into());
        }
        let asset: Self = serde_json::from_slice(bytes).map_err(fail)?;
        let version = Version::parse(&asset.version).map_err(fail)?;
        if !version.pre.is_empty()
            || !version.build.is_empty()
            || asset.filename != format!("voidview-{version}-{TARGET}.zip")
            || !(1..=MAX_PACKAGE_BYTES).contains(&asset.size)
            || asset.sha256.len() != 64
            || !asset.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("invalid Windows update release metadata".into());
        }
        Ok(asset)
    }
}

struct Selected(Release);

impl ReleaseSource for Selected {
    fn get_releases(&self) -> self_update::Result<Vec<Release>> {
        Ok(vec![self.0.clone()])
    }
}

pub(super) fn feed_directory(value: &str) -> UpdateResult<Url> {
    let directory = Url::parse(value).map_err(fail)?;
    if directory.scheme() != "https"
        || directory.host_str().is_none()
        || !directory.username().is_empty()
        || directory.password().is_some()
        || directory.query().is_some()
        || directory.fragment().is_some()
    {
        return Err("the Windows update feed must be a public HTTPS directory".into());
    }
    Url::parse(&format!("{}/", directory.as_str().trim_end_matches('/'))).map_err(fail)
}

// Only this exact public GitHub feed gets release redirect handling.
fn github_latest_repo(directory: &Url) -> Option<(&str, &str)> {
    if !github_origin(directory, "github.com")
        || directory.query().is_some()
        || directory.fragment().is_some()
    {
        return None;
    }
    let parts: Vec<_> = directory.path().split('/').collect();
    match parts.as_slice() {
        ["", owner, repo, "releases", "latest", "download", ""]
            if [owner, repo].iter().all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            }) =>
        {
            Some((owner, repo))
        }
        _ => None,
    }
}

fn github_origin(url: &Url, host: &str) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some(host)
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
}

fn tagged_manifest(
    base: &Url,
    location: &str,
    owner: &str,
    repo: &str,
) -> UpdateResult<(Url, Version)> {
    // GitHub may return an absolute URL or an origin-relative Location.
    // Reject path escapes before URL parsing can normalize them.
    if location.contains(['%', '\\']) || location.split('/').any(|part| part == "." || part == "..")
    {
        return Err("invalid GitHub release redirect".into());
    }
    let url = base
        .join(location)
        .map_err(|_| "invalid GitHub release redirect")?;
    if !github_origin(&url, "github.com") || url.query().is_some() || url.fragment().is_some() {
        return Err("invalid GitHub release redirect".into());
    }
    let parts: Vec<_> = url.path().split('/').collect();
    let tag = match parts.as_slice() {
        [
            "",
            actual_owner,
            actual_repo,
            "releases",
            "download",
            tag,
            FEED_FILE,
        ] if *actual_owner == owner && *actual_repo == repo => *tag,
        _ => return Err("invalid GitHub release redirect".into()),
    };
    let version = tag
        .strip_prefix('v')
        .and_then(|v| Version::parse(v).ok())
        .filter(|v| v.pre.is_empty() && v.build.is_empty() && tag == format!("v{v}"))
        .ok_or("invalid GitHub release tag")?;
    Ok((url, version))
}

fn verify_tag_version(tag: Option<&Version>, version: &Version) -> UpdateResult<()> {
    if tag.is_some_and(|tag| tag != version) {
        return Err("GitHub release tag does not match the update feed".into());
    }
    Ok(())
}

fn github_asset_redirect(url: &Url, previous: usize) -> bool {
    previous == 1
        && github_origin(url, "release-assets.githubusercontent.com")
        && url.fragment().is_none()
}

fn no_reparse(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & REPARSE_POINT == 0
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ExeStamp {
    size: u64,
    modified: SystemTime,
}

impl ExeStamp {
    fn read(path: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() || !no_reparse(&metadata) {
            return Err(io::Error::other("unexpected Windows executable file type"));
        }
        Ok(Self {
            size: metadata.len(),
            modified: metadata.modified()?,
        })
    }
}

pub(super) struct Installation {
    app: PathBuf,
    stamp: ExeStamp,
    version: Version,
}

impl Installation {
    pub(super) fn at(exe: &Path, local_app_data: &Path, version: &str) -> UpdateResult<Self> {
        let local = local_app_data.canonicalize().map_err(fail)?;
        let app = local.join("Programs").join("Voidview").join("app");
        let installed = app.join("voidview.exe");
        verify_install_path(&app)?;
        if exe.canonicalize().map_err(fail)? != installed {
            return Err("Voidview is outside the managed Windows installation".into());
        }
        let stamp = ExeStamp::read(&installed).map_err(fail)?;
        let version = Version::parse(version).map_err(fail)?;
        if !version.pre.is_empty() || !version.build.is_empty() {
            return Err("managed Windows updates require a stable install".into());
        }
        Ok(Self {
            app,
            stamp,
            version,
        })
    }

    pub(super) fn restart(&self, arguments: &[&str]) -> UpdateResult<()> {
        std::process::Command::new(self.app.join("voidview.exe"))
            .args(arguments)
            .current_dir(self.app.parent().unwrap())
            .spawn()
            .map_err(fail)?;
        Ok(())
    }
}

pub(super) struct AvailableUpdate {
    asset: Asset,
    release: Release,
    client: Client,
}

impl AvailableUpdate {
    /// Checks the feed. The manifest must be signed by one of `keys`: production passes the
    /// embedded trust root and tests pass throwaway keys.
    pub(super) fn check_feed(
        directory: Url,
        install: &Installation,
        https_only: bool,
        keys: &[minisign_verify::PublicKey],
    ) -> Result<Option<Self>, CheckError> {
        let client = net::client_builder()
            .https_only(https_only)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(75));
        #[cfg(test)]
        let client = if https_only {
            client
        } else {
            client.no_proxy()
        };
        let client = client.build().map_err(fail)?;
        let url = directory.join(FEED_FILE).map_err(fail)?;
        let github = github_latest_repo(&directory);
        let response = client
            .get(url.clone())
            .send()
            .map_err(|error| fail(error.without_url()))?;
        let (response, asset_directory, client, tag) = if let Some((owner, repo)) = github {
            if response.status() != reqwest::StatusCode::FOUND {
                return Err(format!("GitHub latest release returned {}", response.status()).into());
            }
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or("invalid GitHub release redirect")?;
            let (manifest, version) = tagged_manifest(&url, location, owner, repo)?;
            let asset_directory = manifest.join("./").map_err(fail)?;
            let client = net::client_builder()
                .https_only(true)
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(75))
                .redirect(reqwest::redirect::Policy::custom(|attempt| {
                    if github_asset_redirect(attempt.url(), attempt.previous().len()) {
                        attempt.follow()
                    } else {
                        attempt.error("GitHub asset redirect refused")
                    }
                }))
                .build()
                .map_err(fail)?;
            let response = client
                .get(manifest)
                .send()
                .map_err(|error| fail(error.without_url()))?;
            (response, asset_directory, client, Some(version))
        } else {
            (response, directory, client, None)
        };
        if !response.status().is_success() {
            return Err(format!("Windows update feed returned {}", response.status()).into());
        }
        let bytes = read_capped(response, MAX_FEED_BYTES)
            .map_err(|_| "failed to read Windows update feed")?;
        // The manifest is only trusted once a maintainer signature covers these exact bytes and
        // names this version and archive; the semver and digest checks below still apply.
        let signature = fetch_signature(&client, &asset_directory)?;
        let signed = verify_manifest(&bytes, &signature, keys).map_err(CheckError::Unverified)?;
        let asset = Asset::parse(&bytes)?;
        if !signed.is_for(&asset.version, &asset.filename) {
            return Err(CheckError::Unverified(
                "update signature is for a different release".into(),
            ));
        }
        let version = Version::parse(&asset.version).map_err(fail)?;
        verify_tag_version(tag.as_ref(), &version)?;
        if version <= install.version {
            return Ok(None);
        }
        let url = asset_directory.join(&asset.filename).map_err(fail)?;
        let release = Release::builder()
            .version(&asset.version)
            .asset(
                ReleaseAsset::new(&asset.filename, url.as_str())
                    .with_digest(format!("sha256:{}", asset.sha256)),
            )
            .build()
            .map_err(fail)?;
        Ok(Some(Self {
            asset,
            release,
            client,
        }))
    }

    pub(super) fn version(&self) -> &str {
        &self.asset.version
    }

    pub(super) fn install(
        self,
        install: &Installation,
        ready: impl Fn() -> UpdateResult<()> + Send + Sync + 'static,
    ) -> UpdateResult<()> {
        let parent = install.app.parent().unwrap();
        let lock_path = parent.join(".voidview-update.lock");
        match fs::symlink_metadata(&lock_path) {
            Ok(metadata) if !metadata.is_file() || !no_reparse(&metadata) => {
                return Err("unexpected Windows update lock type".into());
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(fail(error)),
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(fail)?;
        lock.try_lock()
            .map_err(|error| format!("Windows update is already running: {error}"))?;
        verify_install(&install.app, &install.stamp)?;
        let archive_size = self.asset.size;
        let bundle = self.asset.filename.trim_end_matches(".zip").to_owned();
        let verify_root = bundle.clone();
        let app = install.app.clone();
        let stamp = install.stamp.clone();
        let version = install.version.to_string();
        let status = Update::configure()
            .source(Selected(self.release))
            .target(TARGET)
            .bin_name("voidview")
            .current_version(&version)
            .bundle_path_in_archive(bundle)
            .bundle_install_path(&app)
            .http_client(http::capped(self.client, archive_size))
            .verify_release_digest(true)
            .verify_archive(move |path| {
                verify_archive(path, archive_size, &verify_root)
                    .map_err(self_update::Error::archive_verification_rejected)
            })
            .verify_binary(move |stage| {
                check_bundle(stage, None).map_err(self_update::Error::verification_rejected)?;
                verify_install(&app, &stamp).map_err(self_update::Error::verification_rejected)?;
                check_bundle(&app, None).map_err(self_update::Error::verification_rejected)?;
                ready().map_err(self_update::Error::verification_rejected)?;
                verify_install(&app, &stamp).map_err(self_update::Error::verification_rejected)?;
                move_working_directory(&app).map_err(self_update::Error::verification_rejected)?;
                let backup =
                    Backup::prepare(&app).map_err(self_update::Error::verification_rejected)?;
                check_bundle(&app, None).map_err(self_update::Error::verification_rejected)?;
                backup
                    .publish()
                    .map_err(self_update::Error::verification_rejected)
            })
            .unattended()
            .build()
            .map_err(fail)?
            .update()
            .map_err(fail)?;
        if matches!(status, VersionStatus::Updated(_)) {
            Ok(())
        } else {
            Err("Windows update did not install the selected release".into())
        }
    }
}

fn verify_install_path(app: &Path) -> UpdateResult<()> {
    for directory in app
        .ancestors()
        .take(3)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        if !fs::symlink_metadata(directory).is_ok_and(|m| m.is_dir() && no_reparse(&m)) {
            return Err("unexpected Windows install directory type".into());
        }
    }
    if app.canonicalize().map_err(fail)? != app || !read_marker(app) {
        return Err("Voidview is outside the managed Windows installation".into());
    }
    Ok(())
}

fn verify_install(app: &Path, stamp: &ExeStamp) -> UpdateResult<()> {
    verify_install_path(app)?;
    if ExeStamp::read(&app.join("voidview.exe")).map_err(fail)? != *stamp {
        return Err("Windows installation changed during the update".into());
    }
    Ok(())
}

fn move_working_directory(bundle: &Path) -> UpdateResult<()> {
    let cwd = std::env::current_dir()
        .and_then(|path| path.canonicalize())
        .map_err(fail)?;
    if cwd.starts_with(bundle) {
        std::env::set_current_dir(bundle.parent().unwrap()).map_err(fail)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_requires_exact_stable_windows_zip_and_full_sha256() {
        let good = serde_json::json!({
            "version": "1.2.3",
            "filename": format!("voidview-1.2.3-{TARGET}.zip"),
            "sha256": "a".repeat(64),
            "size": 123,
        });
        assert!(Asset::parse(&serde_json::to_vec(&good).unwrap()).is_ok());
        for (key, value) in [
            ("filename", serde_json::json!("../voidview.zip")),
            ("version", serde_json::json!("1.2.3-beta")),
            ("sha256", serde_json::json!("a")),
            ("size", serde_json::json!(MAX_PACKAGE_BYTES + 1)),
        ] {
            let mut invalid = good.clone();
            invalid[key] = value;
            assert!(Asset::parse(&serde_json::to_vec(&invalid).unwrap()).is_err());
        }
    }

    #[test]
    fn github_release_redirects_are_bound_to_repo_tag_and_asset() {
        let directory =
            feed_directory("https://github.com/xadips/voidview/releases/latest/download/").unwrap();
        let (owner, repo) = github_latest_repo(&directory).unwrap();
        let good =
            "https://github.com/xadips/voidview/releases/download/v1.2.3/windows-update.json";
        let (manifest, version) = tagged_manifest(&directory, good, owner, repo).unwrap();
        assert_eq!(
            tagged_manifest(
                &directory,
                "/xadips/voidview/releases/download/v1.2.3/windows-update.json",
                owner,
                repo
            )
            .unwrap()
            .0,
            manifest
        );
        assert_eq!(version, Version::parse("1.2.3").unwrap());
        assert!(verify_tag_version(Some(&version), &Version::parse("1.2.4").unwrap()).is_err());
        assert!(verify_tag_version(Some(&version), &version).is_ok());
        assert!(verify_tag_version(None, &version).is_ok());
        assert_eq!(
            manifest
                .join("./voidview-1.2.3-x86_64-pc-windows-msvc.zip")
                .unwrap()
                .as_str(),
            "https://github.com/xadips/voidview/releases/download/v1.2.3/voidview-1.2.3-x86_64-pc-windows-msvc.zip"
        );
        for invalid in [
            "https://github.com/other/voidview/releases/download/v1.2.3/windows-update.json",
            "https://github.com/xadips/other/releases/download/v1.2.3/windows-update.json",
            "https://github.com/xadips/voidview/releases/download/1.2.3/windows-update.json",
            "https://github.com/xadips/voidview/releases/download/v1.2.3-beta/windows-update.json",
            "https://github.com/xadips/voidview/releases/download/v01.2.3/windows-update.json",
            "https://github.com/xadips/voidview/releases/download/v1.2.3/other.json",
            "https://github.com/xadips/voidview/releases/download/v1.2.3/../v1.2.3/windows-update.json",
            "https://github.com/xadips/voidview/releases/download/v1.2.3/windows-update.json?secret=1",
            "https://github.com:444/xadips/voidview/releases/download/v1.2.3/windows-update.json",
            "https://user@github.com/xadips/voidview/releases/download/v1.2.3/windows-update.json",
            "http://github.com/xadips/voidview/releases/download/v1.2.3/windows-update.json",
        ] {
            assert!(
                tagged_manifest(&directory, invalid, owner, repo).is_err(),
                "{invalid}"
            );
        }
        assert!(
            github_latest_repo(&feed_directory("https://example.com/windows/").unwrap()).is_none()
        );
    }

    #[test]
    fn github_cdn_redirect_is_single_and_https_only() {
        let good = Url::parse("https://release-assets.githubusercontent.com/path?signature=secret")
            .unwrap();
        assert!(github_asset_redirect(&good, 1));
        assert!(!github_asset_redirect(&good, 2));
        for invalid in [
            "http://release-assets.githubusercontent.com/path",
            "https://release-assets.githubusercontent.com:444/path",
            "https://user@release-assets.githubusercontent.com/path",
            "https://release-assets.githubusercontent.com/path#fragment",
            "https://release-assets.githubusercontent.com.evil.example/path",
        ] {
            assert!(
                !github_asset_redirect(&Url::parse(invalid).unwrap(), 1),
                "{invalid}"
            );
        }
    }

    #[test]
    fn feed_url_is_a_public_https_directory() {
        assert_eq!(
            feed_directory("https://example.com/windows")
                .unwrap()
                .as_str(),
            "https://example.com/windows/"
        );
        assert!(feed_directory("http://example.com").is_err());
        assert!(feed_directory("https://user:token@example.com").is_err());
        assert!(feed_directory("https://example.com/?token=secret").is_err());
    }
}
