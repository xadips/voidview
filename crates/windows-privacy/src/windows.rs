use std::{
    ffi::{OsString, c_void},
    mem::{size_of, zeroed},
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    path::{Component, Path},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_FILE_NOT_FOUND, GENERIC_ALL, GENERIC_WRITE, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE, LocalFree,
    },
    Security::Authorization::{ConvertStringSidToSidW, GetSecurityInfo, SE_FILE_OBJECT},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, CreateWellKnownSid, DACL_SECURITY_INFORMATION,
        EqualSid, GetAce, GetTokenInformation, INHERIT_ONLY_ACE, IsValidAcl, IsValidSid,
        OWNER_SECURITY_INFORMATION, TOKEN_QUERY, TOKEN_USER, TokenUser,
        WinBuiltinAdministratorsSid, WinLocalSystemSid,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, DELETE, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, FILE_WRITE_EA, GetDriveTypeW,
        GetFileInformationByHandle, GetFinalPathNameByHandleW, OPEN_EXISTING, READ_CONTROL,
        VOLUME_NAME_GUID, WRITE_DAC, WRITE_OWNER,
    },
    System::{
        SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
        Threading::{GetCurrentProcess, OpenProcessToken},
        WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
    },
};

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

struct Trusted {
    token: Vec<u64>,
    system: Vec<u64>,
    admin: Vec<u64>,
    installer: Local,
}
impl Trusted {
    unsafe fn new() -> Option<Self> {
        unsafe {
            let mut raw = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) == 0 {
                return None;
            }
            let token_handle = Handle(raw);
            let mut len = 0;
            GetTokenInformation(token_handle.0, TokenUser, null_mut(), 0, &mut len);
            if len < size_of::<TOKEN_USER>() as u32 {
                return None;
            }
            let mut token = vec![0u64; (len as usize).div_ceil(8)];
            if GetTokenInformation(
                token_handle.0,
                TokenUser,
                token.as_mut_ptr().cast(),
                len,
                &mut len,
            ) == 0
            {
                return None;
            }
            let mut system = vec![0u64; 9];
            let mut admin = vec![0u64; 9];
            let mut n = 72;
            if CreateWellKnownSid(
                WinLocalSystemSid,
                null_mut(),
                system.as_mut_ptr().cast(),
                &mut n,
            ) == 0
            {
                return None;
            }
            n = 72;
            if CreateWellKnownSid(
                WinBuiltinAdministratorsSid,
                null_mut(),
                admin.as_mut_ptr().cast(),
                &mut n,
            ) == 0
            {
                return None;
            }
            let sid: Vec<u16> = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464\0"
                .encode_utf16()
                .collect();
            let mut installer = null_mut();
            if ConvertStringSidToSidW(sid.as_ptr(), &mut installer) == 0 {
                return None;
            }
            Some(Self {
                token,
                system,
                admin,
                installer: Local(installer),
            })
        }
    }
    unsafe fn contains(&self, sid: *mut c_void, ancestor: bool) -> bool {
        unsafe {
            if sid.is_null() || IsValidSid(sid) == 0 {
                return false;
            }
            let user = (*(self.token.as_ptr().cast::<TOKEN_USER>())).User.Sid;
            [
                user,
                self.system.as_ptr() as *mut c_void,
                self.admin.as_ptr() as *mut c_void,
            ]
            .into_iter()
            .any(|trusted| EqualSid(sid, trusted) != 0)
                || (ancestor && EqualSid(sid, self.installer.0) != 0)
        }
    }
}

// Ancestors may grant creation and traversal, but must not permit replacement or ACL changes.
const ANCESTOR_DANGEROUS: u32 = DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | FILE_DELETE_CHILD
    | FILE_WRITE_EA
    | FILE_WRITE_ATTRIBUTES
    | GENERIC_WRITE
    | GENERIC_ALL;

// A volume GUID name is unavailable for SMB shares. Check the opened object itself rather
// than the drive-letter spelling, which may be mapped to a remote server.
unsafe fn is_local_volume(handle: HANDLE, require_volume_root: bool) -> bool {
    // SAFETY: handle is live and buffer is writable for the supplied character count.
    unsafe {
        let mut path = vec![0u16; 32768];
        let len = GetFinalPathNameByHandleW(
            handle,
            path.as_mut_ptr(),
            path.len() as u32,
            VOLUME_NAME_GUID,
        ) as usize;
        if len == 0 || len >= path.len() {
            return false;
        }
        let prefix: Vec<u16> = "\\\\?\\Volume{".encode_utf16().collect();
        if !path[..len].starts_with(&prefix) {
            return false;
        }
        let Some(end) = path[prefix.len()..len]
            .iter()
            .position(|&ch| ch == u16::from(b'}'))
            .map(|i| i + prefix.len())
        else {
            return false;
        };
        if end + 1 >= len || path[end + 1] != u16::from(b'\\') {
            return false;
        }
        // SUBST can map a drive root to a directory, hiding its real ancestors.
        if require_volume_root && end + 2 != len {
            return false;
        }
        path[end + 2] = 0;
        matches!(GetDriveTypeW(path.as_ptr()), DRIVE_FIXED | DRIVE_REMOVABLE)
    }
}
unsafe fn check(
    path: &Path,
    directory: bool,
    ancestor: bool,
    trusted: &Trusted,
    missing_ok: bool,
) -> bool {
    // SAFETY: the path buffer is NUL-terminated and the opened handle stays live for inspection.
    unsafe {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return false;
        }
        wide.push(0);
        let raw = CreateFileW(
            wide.as_ptr(),
            READ_CONTROL | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        );
        if raw == INVALID_HANDLE_VALUE {
            return missing_ok && GetLastError() == ERROR_FILE_NOT_FOUND;
        }
        let handle = Handle(raw);
        check_handle(
            handle.0,
            directory,
            ancestor,
            trusted,
            path.parent().is_none(),
        )
    }
}

unsafe fn check_handle(
    handle: HANDLE,
    directory: bool,
    ancestor: bool,
    trusted: &Trusted,
    root: bool,
) -> bool {
    // SAFETY: callers keep the handle and trusted SIDs live; the descriptor owns its ACL and
    // owner pointers, and ACE SID lengths are checked before calling Windows SID functions.
    unsafe {
        if !is_local_volume(handle, root) {
            return false;
        }
        let mut info: BY_HANDLE_FILE_INFORMATION = zeroed();
        if GetFileInformationByHandle(handle, &mut info) == 0
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
            || (!directory && info.nNumberOfLinks != 1)
        {
            return false;
        }
        let mut owner = null_mut();
        let mut acl: *mut ACL = null_mut();
        let mut sd = null_mut();
        let error = GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut sd,
        );
        let _sd = Local(sd);
        if error != 0 || acl.is_null() || IsValidAcl(acl) == 0 || !trusted.contains(owner, ancestor)
        {
            return false;
        }
        for i in 0..u32::from((*acl).AceCount) {
            let mut ace = null_mut();
            if GetAce(acl, i, &mut ace) == 0 || ace.is_null() {
                return false;
            }
            let header = &*ace.cast::<ACE_HEADER>();
            if u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE {
                continue;
            } // Denials cannot grant access.
            if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE
                || usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>()
            {
                return false;
            }
            if (ancestor || !directory) && u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
                continue;
            }
            let allowed = &*ace.cast::<ACCESS_ALLOWED_ACE>();
            // The ACL API validates ACE boundaries, but the variable length SID must fit
            // in the ACE before passing it to SID APIs.
            let sid_bytes = (&allowed.SidStart as *const u32).cast::<u8>();
            let sid_available = usize::from(header.AceSize) - 8;
            if sid_available < 8 || usize::from(*sid_bytes.add(1)) * 4 + 8 > sid_available {
                return false;
            }
            let sid = sid_bytes.cast_mut().cast();
            if !trusted.contains(sid, ancestor)
                && (!ancestor || allowed.Mask & ANCESTOR_DANGEROUS != 0)
            {
                return false;
            }
        }
        true
    }
}

pub fn account_database_is_private(path: &Path) -> bool {
    let Ok(path) = std::path::absolute(path) else {
        return false;
    };
    if !matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return false;
    }
    let Some(name) = path.file_name() else {
        return false;
    };
    let Some(parent) = path.parent() else {
        return false;
    };
    unsafe {
        let Some(trusted) = Trusted::new() else {
            return false;
        };
        if !check(parent, true, false, &trusted, false) {
            return false;
        }
        for ancestor in parent.ancestors().skip(1) {
            if !check(ancestor, true, true, &trusted, false) {
                return false;
            }
        }
        for suffix in ["", "-journal", "-wal", "-shm"] {
            let mut n = OsString::from(name);
            n.push(suffix);
            if !check(&parent.join(n), false, false, &trusted, true) {
                return false;
            }
        }
    }
    true
}

/// Reject remote, traversing, namespace and alternate-stream export paths.
pub fn validate_export_path(path: &Path) -> std::io::Result<std::path::PathBuf> {
    use std::{io, path::Prefix};
    let denied = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "export path is not private and local",
        )
    };
    // Reject traversal, alternate streams, and namespace paths before resolving anything.
    if path.components().any(|c| matches!(c, Component::ParentDir))
        || path.as_os_str().encode_wide().any(|c| c == 0)
    {
        return Err(denied());
    }
    let path = std::path::absolute(path)?;
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Err(denied());
    };
    if !matches!(prefix.kind(), Prefix::Disk(_))
        || !matches!(components.next(), Some(Component::RootDir))
    {
        return Err(denied());
    }
    if components.any(|c| match c {
        Component::Normal(name) => name.encode_wide().any(|ch| ch == u16::from(b':')),
        _ => true,
    }) {
        return Err(denied());
    }
    Ok(path)
}

/// Validate an already absolute storage directory, including canonical local drive paths.
/// Unlike export paths, Windows canonicalization normally yields a verbatim drive prefix.
fn validate_storage_directory(path: &Path) -> std::io::Result<std::path::PathBuf> {
    use std::{io, path::Prefix};
    let denied = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "profile directory is not local",
        )
    };
    if !path.is_absolute()
        || path.as_os_str().encode_wide().any(|c| c == 0)
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(denied());
    }
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Err(denied());
    };
    if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        || !matches!(components.next(), Some(Component::RootDir))
    {
        return Err(denied());
    }
    if components.any(|part| match part {
        Component::Normal(name) => {
            let wide: Vec<u16> = name.encode_wide().collect();
            wide.is_empty()
                || wide
                    .iter()
                    .any(|c| *c < 32 || matches!(*c, 34 | 42 | 47 | 58 | 60 | 62 | 63 | 124))
                || matches!(wide.last(), Some(32 | 46))
        }
        _ => true,
    }) || has_device_component(path)
    {
        return Err(denied());
    }
    Ok(path.to_owned())
}

fn has_device_component(path: &Path) -> bool {
    for component in path.components() {
        if let Component::Normal(name) = component {
            let name = name.to_string_lossy();
            let stem = name
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end_matches([' ', '.'])
                .to_ascii_uppercase();
            if matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && matches!(
                    &stem[3..],
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                ))
            {
                return true;
            }
        }
    }
    false
}

fn hold_local_ancestors(parent: &Path) -> Option<Vec<std::os::windows::io::OwnedHandle>> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    let mut ancestors: Vec<_> = parent.ancestors().collect();
    ancestors.reverse();
    let mut held = Vec::new();
    for dir in ancestors {
        let mut wide: Vec<u16> = dir.as_os_str().encode_wide().collect();
        wide.push(0);
        // SAFETY: the string is NUL-terminated. Disallowing delete sharing keeps each
        // checked ancestor in place until the target is opened.
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return None;
        }
        // SAFETY: raw is a valid, newly created handle and ownership transfers once.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
        // SAFETY: the handle is live and info is writable.
        if unsafe { GetFileInformationByHandle(raw, &mut info) } == 0
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
            || !unsafe { is_local_volume(raw, dir.parent().is_none()) }
        {
            return None;
        }
        held.push(handle);
    }
    Some(held)
}

/// Keeps the checked local directory and its ancestors open against replacement.
pub struct LocalDirectoryGuard {
    _handles: Vec<std::os::windows::io::OwnedHandle>,
}

/// Check a local directory before accessing profile data and hold its ancestors open.
pub fn hold_local_directory(path: &Path) -> std::io::Result<LocalDirectoryGuard> {
    let denied = || {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "profile directory is not local",
        )
    };
    if !path.is_absolute() {
        return Err(denied());
    }
    let path = validate_storage_directory(path).map_err(|_| denied())?;
    let root = path.ancestors().last().ok_or_else(denied)?;
    let mut wide: Vec<u16> = root.as_os_str().encode_wide().collect();
    wide.push(0);
    // SAFETY: wide contains a NUL-terminated drive root.
    if !matches!(
        unsafe { GetDriveTypeW(wide.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE
    ) {
        return Err(denied());
    }
    Ok(LocalDirectoryGuard {
        _handles: hold_local_ancestors(&path).ok_or_else(denied)?,
    })
}

/// Open a local regular file without following reparse points or visiting network shares.
pub fn open_local_import(path: &Path) -> std::io::Result<std::fs::File> {
    use std::{io, os::windows::io::FromRawHandle};
    use windows_sys::Win32::{
        Foundation::GENERIC_READ,
        Storage::FileSystem::{FILE_TYPE_DISK, GetFileType},
    };
    let denied = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "import path is not a local regular file",
        )
    };
    let path = validate_export_path(path).map_err(|_| denied())?;
    if path.file_name().is_none() {
        return Err(denied());
    }
    if has_device_component(&path) {
        return Err(denied());
    }
    let parent = path.parent().ok_or_else(denied)?;
    let root = parent.ancestors().last().ok_or_else(denied)?;
    let mut root_wide: Vec<u16> = root.as_os_str().encode_wide().collect();
    root_wide.push(0);
    // SAFETY: root_wide is a NUL-terminated drive root.
    if !matches!(
        unsafe { GetDriveTypeW(root_wide.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE
    ) {
        return Err(denied());
    }
    let _held = hold_local_ancestors(parent).ok_or_else(denied)?;
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    // SAFETY: checked ancestors remain open and the target itself is opened without following reparse points.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(denied());
    }
    // SAFETY: ownership of the live handle is transferred exactly once to File.
    let file = unsafe { std::fs::File::from_raw_handle(raw.cast()) };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
    // SAFETY: the handle is live and info is writable.
    if unsafe { GetFileType(raw) } != FILE_TYPE_DISK
        || unsafe { GetFileInformationByHandle(raw, &mut info) } == 0
        || info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0
        || !unsafe { is_local_volume(raw, false) }
    {
        return Err(denied());
    }
    Ok(file)
}

/// Create a new export only after its local path and every parent have been checked.
pub fn create_private_export(path: &Path) -> std::io::Result<std::fs::File> {
    use std::io;
    let denied = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "export path is not private and local",
        )
    };
    let path = validate_export_path(path)?;
    let parent = path.parent().ok_or_else(denied)?;
    if path.file_name().is_none() {
        return Err(denied());
    }
    let root = parent.ancestors().last().ok_or_else(denied)?;
    let mut wide: Vec<u16> = root.as_os_str().encode_wide().collect();
    wide.push(0);
    // Drive type must be checked before opening even the root of a mapped drive.
    // SAFETY: wide is a live NUL-terminated root path.
    if !matches!(
        unsafe { GetDriveTypeW(wide.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE
    ) {
        return Err(denied());
    }
    // SAFETY: trusted SIDs and each opened handle remain live throughout their checks.
    unsafe {
        let trusted = Trusted::new().ok_or_else(denied)?;
        let mut ancestors: Vec<_> = parent.ancestors().collect();
        ancestors.reverse();
        for dir in ancestors {
            if !check(dir, true, dir != parent, &trusted, false) {
                return Err(denied());
            }
        }
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        if !check_handle(
            file.as_raw_handle() as HANDLE,
            false,
            false,
            &trusted,
            false,
        ) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(denied());
        }
        Ok(file)
    }
}

#[cfg(test)]
mod export_tests {
    use super::*;

    #[test]
    fn rejects_unsafe_path_spellings_before_access() {
        for path in [
            r"\\nonexistent.invalid\share\export.json",
            r"\\?\C:\export.json",
            r"\\.\C:\export.json",
            r"C:\private\..\export.json",
            r"C:\private\export.json:stream",
        ] {
            assert_eq!(
                validate_export_path(Path::new(path)).unwrap_err().kind(),
                std::io::ErrorKind::PermissionDenied,
                "{path}"
            );
            assert_eq!(
                create_private_export(Path::new(path)).unwrap_err().kind(),
                std::io::ErrorKind::PermissionDenied,
                "{path}"
            );
        }
    }

    #[test]
    fn storage_validator_accepts_only_local_drive_spellings() {
        for path in [r"C:\profile", r"\\?\C:\profile"] {
            assert!(
                validate_storage_directory(Path::new(path)).is_ok(),
                "{path}"
            );
        }
        for path in [
            r"\\server\share",
            r"\\?\UNC\server\share",
            r"\\.\C:\profile",
            r"\\?\C:\foo\..\profile",
            r"\\?\C:\profile:stream",
            r"\\?\C:\NUL",
            r"\\?\C:\profile.",
            r"C:relative",
        ] {
            assert!(
                validate_storage_directory(Path::new(path)).is_err(),
                "{path}"
            );
        }
    }

    #[test]
    fn profile_root_rejects_unsafe_paths_without_access() {
        for path in [
            r"\\nonexistent.invalid\share",
            r"\\?\UNC\server\share",
            r"\\.\C:\profile",
            r"\\?\C:\a\..\profile",
            r"\\?\C:\profile:stream",
            r"\\?\C:\NUL",
            r"C:\a\..\profile",
            r"C:\profile:stream",
            r"C:\NUL",
            r"relative",
        ] {
            assert_eq!(
                hold_local_directory(Path::new(path)).err().unwrap().kind(),
                std::io::ErrorKind::PermissionDenied
            );
        }
    }

    #[test]
    fn import_rejects_network_namespace_stream_and_device_paths() {
        for path in [
            r"\\nonexistent.invalid\share\history.json",
            r"\\?\C:\history.json",
            r"\\.\C:\history.json",
            r"C:\history.json:stream",
            r"C:\folder\..\history.json",
            r"C:\folder\NUL.json",
            r"C:\folder\COM1.txt",
            r"C:\folder\LPT¹.txt",
        ] {
            assert_eq!(
                open_local_import(Path::new(path)).unwrap_err().kind(),
                std::io::ErrorKind::PermissionDenied,
                "{path}"
            );
        }
    }

    #[test]
    fn profile_root_accepts_local_directory_and_rejects_directory_links() {
        let dir =
            std::env::temp_dir().join(format!("voidview-profile-guard-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let guard = hold_local_directory(&dir).unwrap();
        drop(guard);
        let canonical = std::fs::canonicalize(&dir).unwrap();
        assert!(
            matches!(canonical.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), std::path::Prefix::VerbatimDisk(_)))
        );
        drop(hold_local_directory(&canonical).unwrap());
        let link = dir.with_extension("link");
        if std::os::windows::fs::symlink_dir(&dir, &link).is_ok() {
            assert!(hold_local_directory(&link).is_err());
            std::fs::remove_dir(link).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn import_accepts_regular_local_file_and_rejects_symlink() {
        use std::io::Read;
        let dir = std::env::temp_dir().join(format!("voidview-import-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("history.json");
        std::fs::write(&file, b"history").unwrap();
        let mut contents = String::new();
        open_local_import(&file)
            .unwrap()
            .read_to_string(&mut contents)
            .unwrap();
        assert_eq!(contents, "history");
        let link = dir.join("link.json");
        if std::os::windows::fs::symlink_file(&file, &link).is_ok() {
            assert!(open_local_import(&link).is_err());
            std::fs::remove_file(link).unwrap();
        }
        let dir_link = dir.join("redirect");
        if std::os::windows::fs::symlink_dir(&dir, &dir_link).is_ok() {
            assert!(open_local_import(&dir_link.join("history.json")).is_err());
            std::fs::remove_dir(dir_link).unwrap();
        }
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn creates_private_local_file_without_overwriting() {
        let base = std::env::var_os("LOCALAPPDATA").unwrap();
        let dir = Path::new(&base).join(format!("voidview-export-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("export.json");
        let mut file = create_private_export(&path).unwrap();
        use std::io::Write;
        file.write_all(b"original").unwrap();
        drop(file);
        assert_eq!(
            create_private_export(&path).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
