//! Whether this user may read the game's memory, decided by trying the same open a read needs.
//!
//! On Linux the kernel's Yama module restricts opening `/proc/<pid>/mem`, and what it allows
//! depends on more than `kernel.yama.ptrace_scope`: a game in Steam's runtime container runs in a
//! user namespace in which every process of the same user holds `CAP_SYS_PTRACE`, so the open works
//! at scope 1, while the same open on a game outside the container does not. The only reliable
//! answer is to open the discovered game's `mem` read-only and close it again, which this does
//! without reading a byte. The scope value is parsed for display and for choosing fix texts.

#[cfg(feature = "live")]
use std::path::Path;

/// How the process can reach the game's memory.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MemoryAccess {
    /// Not a Linux system: nothing restricts the read here.
    #[default]
    Unrestricted,
    /// No game process was found, so nothing was opened. `scope` is the parsed
    /// `kernel.yama.ptrace_scope`, `None` when absent or unparsable.
    Pending { scope: Option<u8> },
    /// The discovered game's `mem` opened read-only and was closed again, unread.
    Granted { scope: Option<u8> },
    /// The open, or discovery's read of the game's `maps`, was refused with `EACCES` or `EPERM`.
    Denied { scope: Option<u8> },
    /// Discovery or the open failed in some other way, so the state could not be determined.
    Unknown { scope: Option<u8> },
}

impl MemoryAccess {
    /// Whether a read can be expected to succeed.
    pub const fn is_permitted(self) -> bool {
        matches!(self, Self::Unrestricted | Self::Granted { .. })
    }
}

/// Opens the discovered game's `<root>/<pid>/mem` read-only and closes it (`root` is `/proc`
/// outside tests). Discovery is [`crate::LinuxProc::at`]'s, so the process is the one inventory
/// reads would pick. Always [`MemoryAccess::Unrestricted`] off Linux.
///
/// Cost: one pass over `root` reading each `comm`, plus `stat` and `maps` of game candidates.
#[cfg(feature = "live")]
pub fn memory_access_preflight(root: &Path) -> MemoryAccess {
    #[cfg(target_os = "linux")]
    {
        linux::preflight(root)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = root;
        MemoryAccess::Unrestricted
    }
}

/// The value of a `ptrace_scope` file, or `None` when it is not a single small integer.
pub fn parse_ptrace_scope(text: &str) -> Option<u8> {
    text.trim().parse().ok()
}

#[cfg(all(feature = "live", target_os = "linux"))]
mod linux {
    use std::{fs, io, os::unix::fs::OpenOptionsExt, path::Path};

    use super::{MemoryAccess, parse_ptrace_scope};
    use crate::{AcquisitionError, LinuxProc};

    pub(super) fn preflight(root: &Path) -> MemoryAccess {
        let scope = fs::read_to_string(root.join("sys/kernel/yama/ptrace_scope"))
            .ok()
            .and_then(|text| parse_ptrace_scope(&text));
        let process = match LinuxProc::at(root).discover_where(|_| true) {
            Ok(Some(process)) => process,
            Ok(None) => return MemoryAccess::Pending { scope },
            Err(AcquisitionError::MemoryPermissionDenied { .. }) => {
                return MemoryAccess::Denied { scope };
            }
            Err(_) => return MemoryAccess::Unknown { scope },
        };
        match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(root.join(process.pid().to_string()).join("mem"))
        {
            Ok(file) => {
                drop(file);
                MemoryAccess::Granted { scope }
            }
            // Gone between discovery and the open: as if it had never been found.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                MemoryAccess::Pending { scope }
            }
            Err(error) if is_refusal(&error) => MemoryAccess::Denied { scope },
            Err(_) => MemoryAccess::Unknown { scope },
        }
    }

    /// `EACCES` (also `PermissionDenied`) and `EPERM`, which Yama and the credential checks use.
    fn is_refusal(error: &io::Error) -> bool {
        error.kind() == io::ErrorKind::PermissionDenied || error.raw_os_error() == Some(libc::EPERM)
    }
}
