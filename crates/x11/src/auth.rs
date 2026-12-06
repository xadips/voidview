//! Read Xauthority cookies without opening a blocking stream or reading an unbounded file.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use rustix::fs::{Mode, OFlags, open};
use x11rb::reexports::x11rb_protocol::xauth::Family;

const MAX_AUTH_BYTES: usize = 1024 * 1024;
const MIT_MAGIC_COOKIE: &[u8] = b"MIT-MAGIC-COOKIE-1";

pub(crate) fn cookie(family: Family, address: &[u8], display: u16) -> Option<(Vec<u8>, Vec<u8>)> {
    let path = std::env::var_os("XAUTHORITY")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".Xauthority")))?;
    let bytes = read_auth_file(&path)?;
    let cookie = find_cookie(&bytes, family, address, display)?;
    Some((MIT_MAGIC_COOKIE.to_vec(), cookie.to_vec()))
}

fn read_auth_file(path: &Path) -> Option<Vec<u8>> {
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let file = File::from(fd);
    let info = file.metadata().ok()?;
    if !info.is_file() || info.len() > MAX_AUTH_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_AUTH_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= MAX_AUTH_BYTES).then_some(bytes)
}

fn find_cookie<'a>(
    mut bytes: &'a [u8],
    family: Family,
    address: &[u8],
    display: u16,
) -> Option<&'a [u8]> {
    let display = display.to_string();
    // Xauthority records use big-endian u16s and four length-prefixed byte strings.
    while let Some(entry_family) = read_u16(&mut bytes).map(Family::from) {
        let entry_address = field(&mut bytes)?;
        let number = field(&mut bytes)?;
        let protocol = field(&mut bytes)?;
        let data = field(&mut bytes)?;
        if (entry_family == Family::WILD || entry_family == family && entry_address == address)
            && (number.is_empty() || number == display.as_bytes())
            && protocol == MIT_MAGIC_COOKIE
            && data.len() == 16
        {
            return Some(data);
        }
    }
    None
}

fn read_u16(bytes: &mut &[u8]) -> Option<u16> {
    let (value, rest) = bytes.split_first_chunk::<2>()?;
    *bytes = rest;
    Some(u16::from_be_bytes(*value))
}

fn field<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = usize::from(read_u16(bytes)?);
    let (value, rest) = bytes.split_at_checked(length)?;
    *bytes = rest;
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_matching_cookie_records() {
        let cookie = [9; 16];
        let mut bytes = 256_u16.to_be_bytes().to_vec();
        for field in [b"fixture-host".as_slice(), b"5", MIT_MAGIC_COOKIE, &cookie] {
            bytes.extend_from_slice(&(field.len() as u16).to_be_bytes());
            bytes.extend_from_slice(field);
        }
        assert_eq!(
            find_cookie(&bytes, Family::LOCAL, b"fixture-host", 5),
            Some(cookie.as_slice())
        );
        assert!(find_cookie(&bytes, Family::LOCAL, b"fixture-host", 6).is_none());
        assert!(find_cookie(&bytes, Family::LOCAL, b"another-host", 5).is_none());
        bytes.pop();
        assert!(find_cookie(&bytes, Family::LOCAL, b"fixture-host", 5).is_none());
    }

    #[test]
    fn rejects_a_fifo_with_no_writer() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("Xauthority");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            Mode::RUSR,
            0,
        )
        .unwrap();
        assert!(read_auth_file(&fifo).is_none());
    }
}
