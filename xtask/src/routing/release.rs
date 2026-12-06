use std::path::Path;

use super::{git, workspace::Workspace};

fn preceding_patch(version: &str) -> Option<String> {
    let [major, minor, patch] = version.split('.').collect::<Vec<_>>().try_into().ok()?;
    if [major, minor, patch].iter().any(|field: &&str| {
        field.is_empty()
            || (field.starts_with('0') && field.len() != 1)
            || !field.bytes().all(|byte| byte.is_ascii_digit())
    }) {
        return None;
    }
    let previous = patch.parse::<u64>().ok()?.checked_sub(1)?;
    Some(format!("{major}.{minor}.{previous}"))
}

pub(super) fn baseline(root: &Path, version: &str, head: Option<&str>) -> Option<String> {
    let previous = preceding_patch(version.strip_prefix('v').unwrap_or(version))?;
    let head = match head {
        Some(head) => head.to_owned(),
        None => git::text(root, &["rev-parse", "HEAD"]).ok()?.trim().into(),
    };
    if !git::is_object_id(&head)
        || git::text(root, &["rev-parse", "--is-shallow-repository"])
            .ok()?
            .trim()
            != "false"
    {
        return None;
    }
    let tag = format!("refs/tags/v{previous}^{{commit}}");
    let resolved = git::text(root, &["rev-parse", "--verify", &tag]).ok()?;
    let commit = resolved.trim();
    if commit == head {
        return None;
    }
    git::output(root, &["merge-base", "--is-ancestor", commit, &head]).ok()?;
    Some(commit.to_owned())
}

fn git_file(root: &Path, revision: &str, path: &str) -> Result<String, String> {
    git::text(root, &["show", &format!("{revision}:{path}")])
}

pub(super) fn is_version_bump(
    root: &Path,
    base: &str,
    head: &str,
    version: &str,
    workspace: &Workspace,
) -> Result<bool, String> {
    let Some(previous) = preceding_patch(version) else {
        return Ok(false);
    };
    let old_header = format!("[workspace.package]\nversion = \"{previous}\"\n");
    let new_header = format!("[workspace.package]\nversion = \"{version}\"\n");
    let manifest = git_file(root, base, "Cargo.toml")?;
    if manifest.matches(&old_header).count() != 1
        || manifest.replace(&old_header, &new_header) != git_file(root, head, "Cargo.toml")?
    {
        return Ok(false);
    }

    let lockfile = git_file(root, base, "Cargo.lock")?;
    let mut parts = lockfile.split_inclusive("\n[[package]]\n");
    let mut updated = String::new();
    if let Some(header) = parts.next() {
        updated.push_str(header);
    }
    let old_version = format!("version = \"{previous}\"\n");
    let new_version = format!("version = \"{version}\"\n");
    for package in parts {
        // Compare Cargo's package headings exactly and retain all dependency and source lines.
        if let Some((name, body)) = package
            .strip_prefix("name = \"")
            .and_then(|package| package.split_once("\"\n"))
            && workspace
                .packages
                .get(name)
                .is_some_and(|p| p.version == version)
            && let Some(rest) = body.strip_prefix(&old_version)
        {
            updated.push_str(&format!("name = \"{name}\"\n{new_version}{rest}"));
        } else {
            updated.push_str(package);
        }
    }
    Ok(updated != lockfile && updated == git_file(root, head, "Cargo.lock")?)
}
