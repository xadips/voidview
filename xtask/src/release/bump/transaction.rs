use std::fs;
use std::io::{self, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use toml_edit::Document;

use super::{Result, git, verify_lock, workspace_version};
use crate::release::idle_head;

#[derive(Deserialize, Serialize)]
pub(super) struct Change {
    pub(super) before: String,
    pub(super) after: String,
}

impl Change {
    fn contents(&self, install: bool) -> &str {
        if install { &self.after } else { &self.before }
    }
}

#[derive(Deserialize, Serialize)]
pub(super) struct PendingBump {
    pub(super) head: String,
    pub(super) kind: String,
    pub(super) manifest: Change,
    pub(super) lock: Change,
}

impl PendingBump {
    pub(super) fn read(journal: &Path) -> Result<Option<Self>> {
        match fs::read(journal) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn record(&self, journal: &Path) -> Result<()> {
        let directory = journal
            .parent()
            .ok_or("missing release journal directory")?;
        let mut file = NamedTempFile::new_in(directory)?;
        serde_json::to_writer(&mut file, self)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(journal)?;
        Ok(())
    }

    pub(super) fn resume(
        &self,
        root: &Path,
        journal: &Path,
        kind: &str,
        dry_run: bool,
    ) -> Result<()> {
        if self.kind != kind {
            return Err(format!(
                "retry the pending release bump {} before starting a different bump",
                self.kind
            )
            .into());
        }
        self.check_checkout(root)?;
        let before = Document::parse(self.manifest.before.as_str())?;
        let after = Document::parse(self.manifest.after.as_str())?;
        let current = workspace_version(&before)?
            .as_str()
            .ok_or("invalid original version")?;
        let next = workspace_version(&after)?
            .as_str()
            .ok_or("invalid new version")?;
        if dry_run {
            println!(
                "Would finish the pending bump from {current} to {next} in Cargo.toml and Cargo.lock"
            );
            return Ok(());
        }

        let staging = journal
            .parent()
            .ok_or("missing release journal directory")?;
        let result = self
            .replace(root, staging, true)
            .and_then(|()| verify_lock(root));
        if let Err(error) = result {
            // Recover only known contents, including during rollback after a failed validation.
            if let Err(restore) = self.replace(root, staging, false) {
                return Err(
                    format!("{error}\nCould not restore the pending bump: {restore}").into(),
                );
            }
            self.require_installed(root, false)?;
            fs::remove_file(journal)?;
            return Err(error);
        }
        self.check_checkout(root)?;
        self.require_installed(root, true)?;
        fs::remove_file(journal)?;
        println!("Bumped {current} to {next} in Cargo.toml and Cargo.lock");
        println!("Review the version change with git diff -- Cargo.toml Cargo.lock");
        Ok(())
    }

    fn changes(&self) -> [(&str, &Change); 2] {
        [("Cargo.toml", &self.manifest), ("Cargo.lock", &self.lock)]
    }

    fn check_checkout(&self, root: &Path) -> Result<()> {
        if idle_head(root)? != self.head {
            return Err("HEAD changed since the pending release bump; resolve the release journal before continuing".into());
        }
        let staged = git(
            root,
            &[
                "--no-optional-locks",
                "diff",
                "--cached",
                "--name-only",
                "--",
            ],
        )?;
        let other_changes = git(
            root,
            &[
                "--no-optional-locks",
                "diff",
                "--name-only",
                "HEAD",
                "--",
                ".",
                ":(top,exclude)Cargo.toml",
                ":(top,exclude)Cargo.lock",
            ],
        )?;
        if !staged.is_empty() || !other_changes.is_empty() {
            return Err(
                "the index or other tracked files changed since the pending release bump".into(),
            );
        }
        for (name, change) in self.changes() {
            checked_contents(&root.join(name), change)?;
        }
        Ok(())
    }

    fn require_installed(&self, root: &Path, install: bool) -> Result<()> {
        for (name, change) in self.changes() {
            if checked_contents(&root.join(name), change)? != *change.contents(install) {
                return Err(format!(
                    "{name} changed during release preparation; the pending journal was retained"
                )
                .into());
            }
        }
        Ok(())
    }

    fn replace(&self, root: &Path, staging: &Path, install: bool) -> Result<()> {
        self.check_checkout(root)?;
        for (name, change) in self.changes() {
            let path = root.join(name);
            let desired = change.contents(install);
            if checked_contents(&path, change)? != *desired {
                let staged = stage(staging, &path, desired)?;
                checked_contents(&path, change)?;
                if let Err(error) = staged.persist(&path) {
                    if error.error.kind() != io::ErrorKind::CrossesDevices {
                        return Err(error.into());
                    }
                    // A linked worktree may live on a different volume from the Git directory.
                    let staged = stage(root, &path, desired)?;
                    checked_contents(&path, change)?;
                    staged.persist(path)?;
                }
            }
        }
        Ok(())
    }
}

fn checked_contents(path: &Path, change: &Change) -> Result<String> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(format!("{} must be a regular file", path.display()).into());
    }
    let contents = fs::read_to_string(path)?;
    if contents != change.before && contents != change.after {
        return Err(format!("{} changed since the pending release bump; preserve or review those edits before retrying", path.display()).into());
    }
    Ok(contents)
}

fn stage(directory: &Path, destination: &Path, contents: &str) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(directory)?;
    file.write_all(contents.as_bytes())?;
    file.as_file()
        .set_permissions(fs::metadata(destination)?.permissions())?;
    file.as_file().sync_all()?;
    Ok(file)
}
