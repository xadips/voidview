use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use clap::Parser;
use serde::Deserialize;

use super::{Result, full_object_id, git, tag_ref, tag_version};
use crate::package::{checksum, linux_update, windows_update};

#[derive(Parser)]
#[command(
    name = "cargo xtask release draft",
    about = "Create or resume a verified GitHub release draft",
    after_help = "Requires GITHUB_REPOSITORY and GitHub CLI authentication. The assets directory must contain the assembled Linux, Windows and source archives and SHA256SUMS, plus linux-update.json and, for a managed Windows archive, windows-update.json."
)]
pub(super) struct DraftArgs {
    /// Annotated release tag, for example v0.2.0.
    #[arg(long)]
    tag: String,
    /// Full Git object ID of the tagged commit.
    #[arg(long)]
    commit: String,
    /// Full tag object ID recorded by release preflight.
    #[arg(long)]
    annotation: String,
    /// Directory containing the assembled archives and SHA256SUMS.
    #[arg(long)]
    assets: PathBuf,
}

#[derive(Deserialize)]
pub(super) struct Release {
    pub(super) id: u64,
    pub(super) tag_name: String,
    pub(super) draft: bool,
    html_url: String,
}

#[derive(Deserialize)]
pub(super) struct Asset {
    pub(super) id: u64,
    pub(super) name: String,
    pub(super) state: String,
    size: Option<u64>,
    pub(super) digest: Option<String>,
}

/// The `owner/repository` named by `GITHUB_REPOSITORY`.
pub(super) fn repository() -> Result<String> {
    let repo = std::env::var("GITHUB_REPOSITORY")?;
    if repo.split('/').count() != 2
        || repo.split('/').any(|part| matches!(part, "" | "." | ".."))
        || !repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._/".contains(&b))
    {
        return Err("GITHUB_REPOSITORY must be an owner/repository name".into());
    }
    Ok(repo)
}

/// Pause multipliers taken after each lookup that does not yet list the new draft. GitHub's
/// release list can lag behind a successful create; at the default unit the pauses total 30 s.
const CREATED_RELEASE_PAUSES: [u64; 5] = [1, 2, 4, 8, 15];
/// Environment variable holding the length of one pause unit in milliseconds (default 1000).
/// The test suite sets it to 0 so that retries do not wait.
const PAUSE_UNIT_ENV: &str = "VOIDVIEW_RELEASE_DRAFT_PAUSE_UNIT_MS";

pub(super) fn parse(args: &[String]) -> Result<Option<DraftArgs>> {
    match DraftArgs::try_parse_from(
        std::iter::once("cargo xtask release draft").chain(args.iter().map(String::as_str)),
    ) {
        Ok(args) => Ok(Some(args)),
        Err(error) if error.kind() == clap::error::ErrorKind::DisplayHelp => {
            print!("{error}");
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

pub(super) fn run(root: &Path, args: &DraftArgs) -> Result<()> {
    let tag = args.tag.as_str();
    let commit = args.commit.as_str();
    let annotation = args.annotation.as_str();
    let directory = args.assets.as_path();
    let version = tag_version(tag)?;
    if format!("v{version}") != tag {
        return Err("invalid version tag".into());
    }
    full_object_id(commit)?;
    full_object_id(annotation)?;
    let repo = repository()?;
    let expected = asset_digests(directory, &version.to_string())?;
    check_remote_tag(root, &repo, tag, commit, annotation)?;

    let mut releases = tagged_releases(root, &repo, tag)?;
    if releases.len() > 1 {
        return Err("multiple releases for tag".into());
    }
    if releases.is_empty() {
        let title = format!("Voidview {version}");
        let notes = tempfile::NamedTempFile::new()?;
        let release_url = format!("https://github.com/{repo}/releases/download/{tag}");
        let windows = checksum::windows_portable_name(&version.to_string());
        let setup = checksum::installer_name(&version.to_string());
        let linux = checksum::linux_download_name(&version.to_string());
        fs::write(
            notes.path(),
            format!(
                "## Downloads\n\nChoose the download for your system.\n\n\
                 - [Windows x64 Setup (recommended)]({release_url}/{setup})\n\
                 - [Windows x64 Portable (ZIP)]({release_url}/{windows})\n\
                 - [Linux x64 (tar.gz)]({release_url}/{linux})\n\n\
                 Checksums and signatures are available for verifying downloads. \
                 The source archive is for building Voidview.\n\n"
            ),
        )?;
        let mut args = vec![
            OsStr::new("release"),
            OsStr::new("create"),
            OsStr::new("--repo"),
            OsStr::new(&repo),
            OsStr::new("--verify-tag"),
            OsStr::new("--draft"),
            OsStr::new("--title"),
            OsStr::new(&title),
            OsStr::new("--generate-notes"),
            OsStr::new("--notes-file"),
            notes.path().as_os_str(),
        ];
        if !version.pre.is_empty() {
            args.push(OsStr::new("--prerelease"));
        }
        args.push(OsStr::new(tag));
        gh_bytes(root, &args)?;
        releases = await_created_release(root, &repo, tag)?;
    }
    if releases.len() != 1 {
        return Err("expected exactly one release for tag after creation".into());
    }
    let release = &releases[0];
    if !release.draft {
        return Err(format!("{tag} already has a published release").into());
    }
    let assets_url = format!("repos/{repo}/releases/{}/assets?per_page=100", release.id);
    let assets: Vec<Asset> = gh_list(root, &assets_url)?;
    validate_assets(&assets, &expected, false)?;
    let mut uploaded = BTreeSet::new();
    for asset in &assets {
        if asset.state == "starter" {
            let endpoint = format!("repos/{repo}/releases/assets/{}", asset.id);
            gh(root, &["api", "--method", "DELETE", &endpoint])?;
        } else {
            uploaded.insert(asset.name.as_str());
        }
    }
    let version = version.to_string();
    let windows_archive = windows_update::archive_name(&version);
    let linux_archive = linux_update::archive_name(&version);
    let missing: Vec<String> = expected
        .keys()
        .map(String::as_str)
        .filter(|name| !uploaded.contains(name))
        .map(|name| {
            if name == windows_archive {
                format!("{name}#Windows x64 (in-app updates)")
            } else if name == linux_archive {
                format!("{name}#Linux x64 (in-app updates)")
            } else {
                name.to_owned()
            }
        })
        .collect();
    if !missing.is_empty() {
        let mut args = vec!["release", "upload", "--repo", &repo, tag];
        args.extend(missing.iter().map(String::as_str));
        gh(directory, &args)?;
    }
    let assets: Vec<Asset> = gh_list(root, &assets_url)?;
    validate_assets(&assets, &expected, true)?;
    check_remote_tag(root, &repo, tag, commit, annotation)?;
    println!("{}", release.html_url);
    Ok(())
}

fn tagged_releases(root: &Path, repo: &str, tag: &str) -> Result<Vec<Release>> {
    let mut releases: Vec<Release> = gh_list(root, &format!("repos/{repo}/releases?per_page=100"))?;
    releases.retain(|release| release.tag_name == tag);
    Ok(releases)
}

/// Looks up the tag's releases right after creation, pausing while GitHub's list catches up.
/// Returns as soon as a lookup lists any release, so a duplicate fails without waiting.
fn await_created_release(root: &Path, repo: &str, tag: &str) -> Result<Vec<Release>> {
    let unit_ms = pause_unit_ms()?;
    for units in CREATED_RELEASE_PAUSES {
        let releases = tagged_releases(root, repo, tag)?;
        if !releases.is_empty() {
            return Ok(releases);
        }
        thread::sleep(Duration::from_millis(unit_ms.saturating_mul(units)));
    }
    tagged_releases(root, repo, tag)
}

fn pause_unit_ms() -> Result<u64> {
    match std::env::var(PAUSE_UNIT_ENV) {
        Ok(value) => value
            .parse()
            .map_err(|_| format!("{PAUSE_UNIT_ENV} must be a whole number of milliseconds").into()),
        Err(std::env::VarError::NotPresent) => Ok(1000),
        Err(error) => Err(format!("{PAUSE_UNIT_ENV} is invalid: {error}").into()),
    }
}

fn asset_digests(directory: &Path, version: &str) -> Result<BTreeMap<String, String>> {
    let mut names = vec![
        format!("voidview-{version}-source.tar.gz"),
        windows_update::archive_name(version),
        format!("voidview-{version}-x86_64-unknown-linux-gnu.tar.gz"),
        checksum::installer_name(version),
        checksum::windows_portable_name(version),
        checksum::linux_download_name(version),
    ];
    let update = windows_update::read(directory, version)?;
    if update.is_some() {
        names.push(windows_update::FEED.to_owned());
    }
    let linux = linux_update::read(directory, version)?;
    names.push(linux_update::FEED.to_owned());
    let (sums, mut expected) = checksum::manifest(directory, &names)?;
    checksum::check_aliases(&expected, version)?;
    if let Some(update) = update {
        update.check_digests(&expected)?;
    }
    linux.check_digests(&expected)?;
    let sums_bytes = fs::read(directory.join("SHA256SUMS"))?;
    if sums_bytes != sums.as_bytes() {
        return Err("assembled checksums differ from the release files".into());
    }
    expected.insert(
        "SHA256SUMS".into(),
        format!("sha256:{}", recognize::models::sha256_hex(&sums_bytes)),
    );
    Ok(expected)
}

#[derive(Deserialize)]
struct GitHubRef {
    #[serde(rename = "ref")]
    reference: String,
    object: GitHubObject,
}

#[derive(Deserialize)]
struct GitHubObject {
    #[serde(rename = "type")]
    kind: String,
    sha: String,
}

pub(super) fn check_remote_tag(
    root: &Path,
    repo: &str,
    tag: &str,
    commit: &str,
    annotation: &str,
) -> Result<()> {
    let reference = tag_ref(tag);
    let object = git(root, &["rev-parse", "--verify", &reference])?;
    let object = object.trim();
    if git(root, &["cat-file", "-t", object])?.trim() != "tag" {
        return Err(format!("{tag} must be annotated").into());
    }
    if object != annotation {
        return Err(format!("{tag} differs from the preflight annotation").into());
    }
    let peeled = git(
        root,
        &["rev-parse", "--verify", &format!("{annotation}^{{commit}}")],
    )?;
    let endpoint = format!("repos/{repo}/git/ref/tags/{tag}");
    let remote: GitHubRef = serde_json::from_str(&gh(root, &["api", &endpoint])?)?;
    if peeled.trim() != commit
        || remote.reference != reference
        || remote.object.kind != "tag"
        || remote.object.sha != annotation
    {
        return Err(format!("{tag} on GitHub differs from the checked-out annotation or does not resolve to {commit}").into());
    }
    Ok(())
}

pub(super) fn gh(directory: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(gh_bytes(directory, args)?)?)
}

pub(super) fn gh_bytes(directory: &Path, args: &[impl AsRef<OsStr>]) -> Result<Vec<u8>> {
    let output = Command::new("gh")
        .current_dir(directory)
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "gh {} failed ({}): {}",
            args.first()
                .map_or_else(|| "".into(), |arg| arg.as_ref().to_string_lossy()),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(output.stdout)
}

pub(super) fn gh_list<T: for<'de> Deserialize<'de>>(root: &Path, endpoint: &str) -> Result<Vec<T>> {
    let output = gh(root, &["api", "--paginate", "--slurp", endpoint])?;
    let pages: Vec<Vec<T>> = serde_json::from_str(&output)?;
    Ok(pages.into_iter().flatten().collect())
}

fn validate_assets(
    assets: &[Asset],
    expected: &BTreeMap<String, String>,
    complete: bool,
) -> Result<()> {
    let mut names = BTreeSet::new();
    for asset in assets {
        let valid = expected.get(&asset.name).is_some_and(|digest| {
            (asset.state == "uploaded" && asset.digest.as_ref() == Some(digest))
                || (!complete && asset.state == "starter" && asset.size == Some(0))
        });
        if !valid || !names.insert(&asset.name) {
            return Err("existing draft assets differ from the assembled files".into());
        }
    }
    if complete && names.len() != expected.len() {
        return Err("draft is missing verified assets".into());
    }
    Ok(())
}
