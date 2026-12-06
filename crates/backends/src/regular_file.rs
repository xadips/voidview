//! Open a regular file without waiting for a FIFO before inspecting its type.

use std::fs::File;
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
