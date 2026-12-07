//! Release commits and tags must be SSH-signed by a key listed in the committed
//! `packaging/keys/allowed-signers`. History before the previous release stays unchecked: the
//! first signed release only checks its own tag commit.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use super::{Result, git, git_command};
use crate::process;

const ALLOWED: &str = "packaging/keys/allowed-signers";

/// The allowed-signers file in the checkout. It has to match the tagged commit, so a local edit
/// can never widen who may sign a release.
fn allowed_signers(root: &std::path::Path, commit: &str) -> Result<PathBuf> {
    let committed = git(root, &["show", &format!("{commit}:{ALLOWED}")])
        .map_err(|_| format!("{ALLOWED} is missing from {commit}"))?;
    let path = root.join(ALLOWED);
    let local =
        fs::read_to_string(&path).map_err(|error| format!("cannot read {ALLOWED}: {error}"))?;
    if committed != local {
        return Err(format!("{ALLOWED} in the checkout differs from {commit}").into());
    }
    Ok(path)
}

fn verifier(root: &std::path::Path, allowed: &std::path::Path) -> Command {
    let mut command = process::git_pinned(root);
    command.args([
        "-c",
        "gpg.format=ssh",
        "-c",
        &format!("gpg.ssh.allowedSignersFile={}", allowed.display()),
    ]);
    command
}

/// The nearest earlier release tag reachable from `commit`, if any.
fn previous_tag(root: &std::path::Path, tag: &str, commit: &str) -> Result<Option<String>> {
    let output = git_command(
        root,
        &[
            "describe",
            "--tags",
            "--abbrev=0",
            "--match",
            "v*",
            "--exclude",
            tag,
            commit,
        ],
    )
    .output()?;
    Ok(output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|name| !name.is_empty()))
}

/// Every commit from the previous release tag (exclusive) to `commit` must be signed by an
/// allowed signer. Without a previous tag only `commit` itself is checked.
pub(super) fn verify_commits(root: &std::path::Path, tag: &str, commit: &str) -> Result<()> {
    let allowed = allowed_signers(root, commit)?;
    let mut commits = match previous_tag(root, tag, commit)? {
        Some(previous) => git(
            root,
            &["rev-list", &format!("{previous}^{{commit}}..{commit}")],
        )?
        .lines()
        .map(str::to_owned)
        .collect(),
        None => Vec::new(),
    };
    if !commits.iter().any(|id| id == commit) {
        commits.push(commit.to_owned());
    }
    let mut offending = Vec::new();
    for id in commits {
        if !verifier(root, &allowed)
            .args(["verify-commit", &id])
            .output()?
            .status
            .success()
        {
            let subject = git(root, &["show", "-s", "--format=%h %s", &id])?;
            offending.push(subject.trim().to_owned());
        }
    }
    if offending.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{tag} needs commits signed by a key in {ALLOWED}; these are unsigned or untrusted:\n  {}",
        offending.join("\n  ")
    )
    .into())
}

/// The annotated tag object must carry a good signature from an allowed signer.
pub(super) fn verify_tag(
    root: &std::path::Path,
    tag: &str,
    commit: &str,
    object: &str,
) -> Result<()> {
    let allowed = allowed_signers(root, commit)?;
    if verifier(root, &allowed)
        .args(["verify-tag", object])
        .output()?
        .status
        .success()
    {
        Ok(())
    } else {
        Err(format!("tag {tag} is unsigned or not signed by a key in {ALLOWED}").into())
    }
}
