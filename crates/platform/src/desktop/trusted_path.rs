//! Resolve desktop directories without following links through foreign-writable ancestors.
use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

const MAX_LINKS: usize = 40;

#[derive(Debug)]
enum Step {
    Root,
    Parent,
    Name(OsString),
}

fn steps(path: &Path) -> VecDeque<Step> {
    path.components()
        .filter_map(|component| match component {
            Component::RootDir => Some(Step::Root),
            Component::ParentDir => Some(Step::Parent),
            Component::Normal(name) => Some(Step::Name(name.to_owned())),
            Component::CurDir | Component::Prefix(_) => None,
        })
        .collect()
}

fn trusted_owner(metadata: &fs::Metadata) -> bool {
    metadata.uid() == 0 || metadata.uid() == rustix::process::geteuid().as_raw()
}

fn check_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    let mode = metadata.permissions().mode();
    if !metadata.is_dir() || !trusted_owner(&metadata) || (mode & 0o022 != 0 && mode & 0o1000 == 0)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "desktop path has an unsafe ancestor",
        ));
    }
    Ok(())
}

/// Each parent is checked before a link can be read; sticky directories only protect
/// entries owned by root or this user, so link ownership is checked separately.
pub(super) fn resolve(path: &Path) -> io::Result<PathBuf> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "desktop path must be absolute",
        ));
    }
    let mut pending = steps(path);
    let mut current = PathBuf::from("/");
    check_directory(&current)?;
    let mut links = 0;
    while let Some(step) = pending.pop_front() {
        match step {
            Step::Root => {
                current = PathBuf::from("/");
                check_directory(&current)?;
            }
            Step::Parent => {
                current.pop();
            }
            Step::Name(name) => {
                let next = current.join(name);
                let metadata = fs::symlink_metadata(&next)?;
                if metadata.file_type().is_symlink() {
                    if !trusted_owner(&metadata) {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "desktop path has an untrusted link",
                        ));
                    }
                    links += 1;
                    if links > MAX_LINKS {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "too many desktop path links",
                        ));
                    }
                    let target = fs::read_link(&next)?;
                    let mut target_steps = steps(&target);
                    target_steps.append(&mut pending);
                    pending = target_steps;
                } else {
                    check_directory(&next)?;
                    current = next;
                }
            }
        }
    }
    Ok(current)
}

pub(crate) fn private_directory(dir: &Path) -> io::Result<PathBuf> {
    let resolved = resolve(dir)?;
    let metadata = fs::symlink_metadata(&resolved)?;
    if metadata.permissions().mode() & 0o077 != 0
        || metadata.uid() != rustix::process::geteuid().as_raw()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "desktop directory must be private and owned by this user",
        ));
    }
    Ok(resolved)
}

pub(super) fn ensure_directory(dir: &Path) -> io::Result<PathBuf> {
    match resolve(dir) {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let parent = dir.parent().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "state directory has no parent")
            })?;
            let parent = ensure_directory(parent)?;
            if let Some(name) = dir.file_name() {
                let path = parent.join(name);
                match fs::DirBuilder::new().mode(0o700).create(&path) {
                    Ok(()) => (),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(error) => return Err(error),
                }
            }
            resolve(dir)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn validates_components_before_resolving_parents_and_rejects_cycles() {
        let root = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap();
        let unsafe_dir = root.path().join("unsafe");
        fs::create_dir(&unsafe_dir).unwrap();
        fs::set_permissions(&unsafe_dir, fs::Permissions::from_mode(0o777)).unwrap();
        let safe = root.path().join("safe");
        fs::create_dir(&safe).unwrap();
        assert!(resolve(&unsafe_dir.join("../safe")).is_err());
        symlink("cycle-b", root.path().join("cycle-a")).unwrap();
        symlink("cycle-a", root.path().join("cycle-b")).unwrap();
        let error = resolve(&root.path().join("cycle-a")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("too many"));
    }
}
