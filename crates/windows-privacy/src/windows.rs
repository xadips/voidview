use std::{
    ffi::{OsString, c_void},
    mem::{size_of, zeroed},
    os::windows::ffi::OsStrExt,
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
    // SAFETY: handle and descriptor lifetimes enclose all pointer use; SID lengths are
    // checked against the ACE before passing them to the Windows SID functions.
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
        if !is_local_volume(handle.0, path.parent().is_none()) {
            return false;
        }
        let mut info: BY_HANDLE_FILE_INFORMATION = zeroed();
        if GetFileInformationByHandle(handle.0, &mut info) == 0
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
            handle.0,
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
