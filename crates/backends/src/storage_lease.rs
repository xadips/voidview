//! A stable lease for the live runtime and profile maintenance.
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path};

fn invalid(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("{} is not a regular profile path", path.display()),
    )
}

#[cfg(windows)]
fn is_reparse(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & 0x400 != 0
}
#[cfg(not(windows))]
fn is_reparse(_: &fs::Metadata) -> bool {
    false
}

fn open(directory: &Path) -> io::Result<File> {
    if !directory.is_absolute()
        || directory
            .components()
            .any(|part| part == Component::ParentDir)
    {
        return Err(invalid(directory));
    }
    for ancestor in directory.ancestors() {
        let metadata = fs::symlink_metadata(ancestor)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() || is_reparse(&metadata) {
            return Err(invalid(ancestor));
        }
    }
    let path = directory.join("storage.lock");
    match fs::symlink_metadata(&path) {
        Ok(metadata)
            if !metadata.is_file()
                || metadata.file_type().is_symlink()
                || is_reparse(&metadata) =>
        {
            return Err(invalid(&path));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    #[cfg(target_os = "linux")]
    let file = {
        use rustix::fs::{Mode, OFlags};
        File::from(rustix::fs::open(
            &path,
            OFlags::RDWR | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::from_bits_truncate(0o600),
        )?)
    };
    #[cfg(not(target_os = "linux"))]
    let file = {
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        options.open(&path)?
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || is_reparse(&metadata) {
        return Err(invalid(&path));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(invalid(&path));
        }
    }
    Ok(file)
}

fn lock(directory: &Path) -> io::Result<File> {
    let file = open(directory)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "profile storage is in use; close other Voidview sessions and retry",
        )),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

pub fn runtime(directory: &Path) -> io::Result<File> {
    lock(&fs::canonicalize(directory)?)
}
pub fn exclusive(directory: &Path) -> io::Result<File> {
    lock(directory)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_and_maintenance_leases_are_exclusive() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().canonicalize().unwrap();
        let first = runtime(&directory).unwrap();
        assert_eq!(
            runtime(&directory).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            exclusive(&directory).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(first);
        let exclusive = exclusive(&directory).unwrap();
        assert_eq!(
            runtime(&directory).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(exclusive);
        assert!(runtime(&directory).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn runtime_lease_resolves_directory_alias() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().canonicalize().unwrap();
        let real = directory.join("data");
        let alias = directory.join("alias");
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let held = runtime(&alias).unwrap();
        assert_eq!(
            exclusive(&real).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(exclusive(&alias).is_err());
        drop(held);
        assert!(exclusive(&real).is_ok());
    }
}
