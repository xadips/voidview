//! Checks the location used for saved account evidence.
#[cfg(not(windows))]
use std::ffi::OsString;
#[cfg(not(windows))]
use std::fs;
#[cfg(not(windows))]
use std::path::{Path, PathBuf};

/// Check the database directory and existing SQLite files before storing account evidence.
///
/// This leaves the existing database and directory permissions unchanged. The directory must
/// already exist. A missing database or sidecar is allowed inside the checked directory.
#[cfg(not(windows))]
pub fn account_database_is_private(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let Some(parent) = path.parent() else {
        return false;
    };
    let Ok(parent) = std::path::absolute(parent) else {
        return false;
    };
    let Some(parent) = private_parent(&parent) else {
        return false;
    };
    ["", "-journal", "-wal", "-shm"].into_iter().all(|suffix| {
        let mut filename = OsString::from(name);
        filename.push(suffix);
        safe_file(&parent.join(filename), &parent)
    })
}

#[cfg(target_os = "linux")]
fn private_parent(parent: &Path) -> Option<PathBuf> {
    crate::desktop::trusted_path::private_directory(parent).ok()
}

#[cfg(all(unix, not(target_os = "linux")))]
fn private_parent(parent: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let metadata = fs::symlink_metadata(parent).ok()?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return None;
    }
    let owner = metadata.uid();
    for ancestor in parent.ancestors() {
        let entry = fs::symlink_metadata(ancestor).ok()?;
        let mode = entry.permissions().mode();
        if !entry.is_dir()
            || (entry.uid() != 0 && entry.uid() != owner)
            || (mode & 0o022 != 0 && mode & 0o1000 == 0)
        {
            return None;
        }
    }
    Some(parent.to_owned())
}

#[cfg(windows)]
pub use windows_privacy::{
    LocalDirectoryGuard, account_database_is_private, create_private_export, hold_local_directory,
    open_local_import, validate_export_path,
};

#[cfg(not(any(unix, windows)))]
fn private_parent(_parent: &Path) -> Option<PathBuf> {
    None
}

#[cfg(not(windows))]
fn safe_file(path: &Path, parent: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(metadata) => is_safe_file(&metadata, parent),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

#[cfg(unix)]
fn is_safe_file(metadata: &fs::Metadata, parent: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    let Ok(directory) = fs::symlink_metadata(parent) else {
        return false;
    };
    metadata.is_file() && metadata.uid() == directory.uid() && metadata.nlink() == 1
}

#[cfg(not(any(unix, windows)))]
fn is_safe_file(_metadata: &fs::Metadata, _parent: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_inherited_profile_acl_rejects_broad_grants_and_hardlinks() {
        use std::{fs, process::Command};

        let root = tempfile::tempdir_in(dirs::data_dir().unwrap()).unwrap();
        let dir = root.path().join("profile");
        fs::create_dir(&dir).unwrap();
        let db = dir.join("account.sqlite3");
        assert!(account_database_is_private(&db), "inherited profile ACL");
        fs::write(&db, "").unwrap();
        let wal = dir.join("account.sqlite3-wal");
        fs::write(&wal, "").unwrap();
        assert!(
            account_database_is_private(&db),
            "existing database and sidecar"
        );
        fs::remove_file(&wal).unwrap();
        fs::hard_link(&db, &wal).unwrap();
        assert!(!account_database_is_private(&db), "hard-linked sidecar");
        fs::remove_file(&wal).unwrap();
        if std::os::windows::fs::symlink_file(&db, &wal).is_ok() {
            assert!(!account_database_is_private(&db), "reparse-point sidecar");
            fs::remove_file(&wal).unwrap();
        }
        fs::write(&wal, "").unwrap();
        let status = Command::new("icacls")
            .arg(&wal)
            .args(["/grant", "*S-1-1-0:R"])
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!account_database_is_private(&db), "broad sidecar ACL");
        fs::remove_file(&wal).unwrap();
        let status = Command::new("icacls")
            .arg(&dir)
            .args(["/grant", "*S-1-1-0:(OI)(CI)R"])
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!account_database_is_private(&db), "Everyone grant");
    }

    #[cfg(unix)]
    #[test]
    fn accepts_private_database_and_rejects_permissive_or_aliased_files() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("private");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let database = dir.join("account.sqlite3");
        // Restricted containers can remap root-owned ancestors to the nobody UID. In that case,
        // the public guard correctly refuses the path. The file checks remain testable directly.
        let parent_is_trusted = private_parent(&dir).is_some();
        assert!(parent_is_trusted || fs::metadata("/").unwrap().uid() == 65534);
        if parent_is_trusted {
            assert!(account_database_is_private(&database));
        }
        fs::write(&database, "").unwrap();
        fs::set_permissions(&database, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(safe_file(&database, &dir));
        if parent_is_trusted {
            assert!(account_database_is_private(&database));
        }

        let sidecar = dir.join("account.sqlite3-wal");
        symlink(&database, &sidecar).unwrap();
        assert!(!safe_file(&sidecar, &dir));
        assert!(!account_database_is_private(&database));
        fs::remove_file(&sidecar).unwrap();
        fs::hard_link(&database, &sidecar).unwrap();
        assert!(!safe_file(&sidecar, &dir));
        assert!(!account_database_is_private(&database));
        fs::remove_file(&sidecar).unwrap();
        fs::remove_file(&database).unwrap();
        symlink(root.path().join("missing"), &database).unwrap();
        assert!(!safe_file(&database, &dir));
        assert!(!account_database_is_private(&database));
        fs::remove_file(&database).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!account_database_is_private(&database));
    }
}
