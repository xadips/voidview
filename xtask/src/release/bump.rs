use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;

use semver::Version;
use serde::Deserialize;
use toml_edit::{Document, Item};

use super::{Result, clean_head, command_output, git, workspace_version};

mod transaction;

use transaction::{Change, PendingBump};

pub(super) fn run(root: &Path, kind: &str, dry_run: bool) -> Result<()> {
    let _lock = if dry_run {
        None
    } else {
        Some(preparation_lock(root)?)
    };
    let journal = git_path(root, "voidview-release-bump.json")?;
    if let Some(pending) = PendingBump::read(&journal)? {
        return pending.resume(root, &journal, kind, dry_run);
    }
    let head = clean_head(root)?;
    let manifest = read_document(&root.join("Cargo.toml"))?;
    let version = workspace_version(&manifest)?;
    let current = Version::parse(version.as_str().ok_or("invalid workspace version")?)?;
    let next = next_version(&current, kind)?;
    verify_lock(root)?;
    let packages = inherited_packages(root, &current)?;
    let lock = read_document(&root.join("Cargo.lock"))?;
    let edit = lock_changes(&lock, &packages, &current, &next)?;
    let new_lock = apply_changes(lock.raw().to_owned(), edit);
    let new_manifest = apply_changes(
        manifest.raw().to_owned(),
        vec![replacement(version.span(), &next.to_string())?],
    );
    if clean_head(root)? != head {
        return Err("HEAD changed during release preparation; retry from a clean checkout".into());
    }
    if dry_run {
        println!(
            "Would bump {current} to {next} in Cargo.toml and Cargo.lock ({} workspace packages)",
            packages.len()
        );
        return Ok(());
    }
    let pending = PendingBump {
        head,
        kind: kind.into(),
        manifest: Change {
            before: manifest.raw().to_owned(),
            after: new_manifest,
        },
        lock: Change {
            before: lock.raw().to_owned(),
            after: new_lock,
        },
    };
    let executable = std::env::current_exe()?;
    eprintln!(
        "If interrupted, run the built xtask directly with release bump {kind}\n{}",
        executable.display()
    );
    pending.record(&journal)?;
    pending.resume(root, &journal, kind, false)
}

fn next_version(version: &Version, kind: &str) -> Result<Version> {
    let increment = |part: u64| part.checked_add(1).ok_or("version component overflow");
    match kind {
        "patch" => Ok(Version::new(
            version.major,
            version.minor,
            increment(version.patch)?,
        )),
        "minor" => Ok(Version::new(version.major, increment(version.minor)?, 0)),
        "major" => Ok(Version::new(increment(version.major)?, 0, 0)),
        _ => Err("release bump requires patch, minor, or major".into()),
    }
}

fn git_path(root: &Path, name: &str) -> Result<PathBuf> {
    let path = git(root, &["rev-parse", "--git-path", name])?;
    Ok(root.join(path.trim_end_matches(['\r', '\n'])))
}

fn preparation_lock(root: &Path) -> Result<File> {
    let path = git_path(root, "voidview-release.lock")?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    file.try_lock()
        .map_err(|error| format!("could not lock release preparation: {error}"))?;
    Ok(file)
}

fn read_document(path: &Path) -> Result<Document<String>> {
    Ok(Document::parse(fs::read_to_string(path)?)?)
}

fn cargo(root: &Path, args: &[&str]) -> Result<String> {
    let program = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    command_output(Command::new(program).current_dir(root).args(args))
}

fn verify_lock(root: &Path) -> Result<()> {
    // Cargo resolves the lock for the workspace while keeping the tree output small.
    cargo(root, &["tree", "--locked", "--workspace", "--depth", "0"])?;
    Ok(())
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    version: String,
    manifest_path: PathBuf,
}

fn inherited_packages(root: &Path, version: &Version) -> Result<BTreeSet<String>> {
    let metadata: Metadata = serde_json::from_str(&cargo(
        root,
        &["metadata", "--locked", "--no-deps", "--format-version", "1"],
    )?)?;
    let mut packages = BTreeSet::new();
    for package in metadata.packages {
        let manifest = read_document(&package.manifest_path)?;
        let inherits = manifest
            .get("package")
            .and_then(|item| item.get("version"))
            .and_then(|item| item.get("workspace"))
            .and_then(Item::as_bool);
        if inherits == Some(true) {
            if Version::parse(&package.version)? != *version {
                return Err(
                    format!("{} inherits a different workspace version", package.name).into(),
                );
            }
            packages.insert(package.name);
        }
    }
    if packages.is_empty() {
        return Err("no Cargo workspace package inherits the workspace version".into());
    }
    Ok(packages)
}

type Edit = (Range<usize>, String);

fn replacement(span: Option<Range<usize>>, value: &str) -> Result<Edit> {
    Ok((
        span.ok_or("could not find version in the original TOML")?,
        format!("\"{value}\""),
    ))
}

fn apply_changes(mut contents: String, mut edits: Vec<Edit>) -> String {
    // Splice only changed values, retaining line endings, formatting, comments and other packages.
    edits.sort_unstable_by_key(|(span, _)| std::cmp::Reverse(span.start));
    for (span, value) in edits {
        contents.replace_range(span, &value);
    }
    contents
}

fn lock_changes(
    lock: &Document<String>,
    packages: &BTreeSet<String>,
    current: &Version,
    next: &Version,
) -> Result<Vec<Edit>> {
    let locked_packages = lock
        .get("package")
        .and_then(Item::as_array_of_tables)
        .ok_or("Cargo.lock has no package entries")?;
    let current = current.to_string();
    let next = next.to_string();
    let qualified = packages
        .iter()
        .map(|name| (format!("{name} {current}"), format!("{name} {next}")))
        .collect::<BTreeMap<_, _>>();
    let mut remaining = packages.clone();
    let mut edits = Vec::new();
    for package in locked_packages.iter() {
        let name = package
            .get("name")
            .and_then(Item::as_str)
            .ok_or("invalid package name in Cargo.lock")?;
        let version = package
            .get("version")
            .ok_or("missing package version in Cargo.lock")?;
        if package.get("source").is_none() && packages.contains(name) {
            if version.as_str() == Some(&current) && remaining.remove(name) {
                edits.push(replacement(version.span(), &next)?);
            } else if version.as_str() == Some(&next) {
                return Err(format!("Cargo.lock already contains local {name} {next}").into());
            }
        }
        for dependency in package
            .get("dependencies")
            .and_then(Item::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(value) = dependency.as_str().and_then(|name| qualified.get(name)) {
                edits.push(replacement(dependency.span(), value)?);
            }
        }
    }
    if !remaining.is_empty() {
        return Err(format!(
            "missing workspace packages at {current} in Cargo.lock: {}",
            remaining.into_iter().collect::<Vec<_>>().join(", ")
        )
        .into());
    }
    Ok(edits)
}
