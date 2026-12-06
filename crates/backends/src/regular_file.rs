//! Open a regular file without waiting for a FIFO before inspecting its type.

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::Path;

pub(crate) fn open(path: &Path) -> Option<File> {
    #[cfg(target_os = "linux")]
    let file = {
        use rustix::fs::{Mode, OFlags};
        let fd = rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        File::from(fd)
    };
    #[cfg(not(target_os = "linux"))]
    let file = File::open(path).ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

/// Reads JSON of at most `limit` bytes from a regular file; anything else is `None`.
pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path, limit: u64) -> Option<T> {
    let file = open(path)?;
    if file.metadata().ok()?.len() > limit {
        return None;
    }
    serde_json::from_reader(file.take(limit)).ok()
}

/// Replaces `path` atomically with `bytes`, synced before the rename.
pub(crate) fn write_atomic(
    path: &Path,
    bytes: &[u8],
) -> Result<(), atomicwrites::Error<std::io::Error>> {
    atomicwrites::AtomicFile::new(path, atomicwrites::OverwriteBehavior::AllowOverwrite)
        .write(|file| file.write_all(bytes).and_then(|()| file.sync_all()))
}
