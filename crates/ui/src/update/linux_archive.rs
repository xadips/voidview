//! Safe extraction of a Linux release archive that is about to be installed. The archive was
//! already authenticated by digest, but extraction still refuses anything but plain files and
//! directories in one top-level directory, so a mistake in packaging cannot reach the installer.

use std::collections::BTreeSet;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use tar::{Archive, EntryType};

use super::{UpdateResult, fail};

const MIB: u64 = 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
const MAX_NAME_BYTES: usize = 1024;
const MAX_COMPONENT_BYTES: usize = 255;
// Match the packaging archive limits: aggregate payload and individual member sizes.
const MAX_MEMBER_BYTES: u64 = 512 * MIB;
const MAX_PAYLOAD_BYTES: u64 = 768 * MIB;
// Headers and padding of at most `MAX_ENTRIES` members, plus the end-of-archive blocks.
const MAX_TAR_BYTES: u64 = MAX_PAYLOAD_BYTES + 4 * MIB;
const SETID_AND_STICKY: u32 = 0o7000;
const WORLD_WRITABLE: u32 = 0o002;

fn rejected(reason: &str) -> String {
    format!("unsafe update archive: {reason}")
}

/// Splits a member name into plain components. Absolute names, `..` and anything that is not
/// printable UTF-8 are refused; `.` components are dropped.
fn components(path: &Path) -> UpdateResult<Vec<String>> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                let part = part
                    .to_str()
                    .filter(|part| part.len() <= MAX_COMPONENT_BYTES)
                    .filter(|part| !part.chars().any(char::is_control))
                    .ok_or_else(|| rejected("unusable member name"))?;
                parts.push(part.to_owned());
            }
            Component::RootDir | Component::Prefix(_) | Component::ParentDir => {
                return Err(rejected("member name escapes the archive"));
            }
        }
    }
    if parts.is_empty() || parts.iter().map(|part| part.len() + 1).sum::<usize>() > MAX_NAME_BYTES {
        return Err(rejected("empty or oversized member name"));
    }
    Ok(parts)
}

/// Extracts `archive` into `destination/<root>` and returns that directory. `destination` must
/// not exist yet and is created private.
pub(super) fn extract(archive: &Path, destination: &Path, root: &str) -> UpdateResult<PathBuf> {
    DirBuilder::new()
        .mode(0o700)
        .create(destination)
        .map_err(fail)?;
    let decoder = GzDecoder::new(File::open(archive).map_err(fail)?).take(MAX_TAR_BYTES);
    let mut tar = Archive::new(decoder);
    let mut seen = BTreeSet::new();
    let mut directories = BTreeSet::new();
    let mut payload = 0u64;
    for (index, entry) in tar.entries().map_err(fail)?.enumerate() {
        let mut entry = entry.map_err(fail)?;
        if index >= MAX_ENTRIES {
            return Err(rejected("too many members"));
        }
        let kind = entry.header().entry_type();
        let parts = components(&entry.path().map_err(fail)?)?;
        if parts[0] != root {
            return Err(rejected("member outside the single top-level directory"));
        }
        let name = parts.join("/");
        if !seen.insert(name.clone()) {
            return Err(rejected("duplicate member"));
        }
        let mode = entry.header().mode().map_err(fail)?;
        if mode & (SETID_AND_STICKY | WORLD_WRITABLE) != 0 {
            return Err(rejected("setuid, setgid, sticky or world-writable member"));
        }
        let target = parts
            .iter()
            .fold(destination.to_path_buf(), |path, part| path.join(part));
        if parts.len() > 1 && !directories.contains(&parts[..parts.len() - 1].join("/")) {
            return Err(rejected("member without its directory entry"));
        }
        match kind {
            EntryType::Directory => {
                DirBuilder::new()
                    .mode(0o700)
                    .create(&target)
                    .map_err(fail)?;
                fs::set_permissions(&target, fs::Permissions::from_mode((mode & 0o755) | 0o700))
                    .map_err(fail)?;
                directories.insert(name);
            }
            EntryType::Regular if parts.len() > 1 => {
                let size = entry.size();
                payload = payload.saturating_add(size);
                if size > MAX_MEMBER_BYTES || payload > MAX_PAYLOAD_BYTES {
                    return Err(rejected("members exceed the size limit"));
                }
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&target)
                    .map_err(fail)?;
                if io::copy(&mut entry, &mut file).map_err(fail)? != size {
                    return Err(rejected("truncated member"));
                }
                file.set_permissions(fs::Permissions::from_mode((mode & 0o755) | 0o600))
                    .map_err(fail)?;
            }
            _ => return Err(rejected("only regular files and directories are allowed")),
        }
    }
    let root_dir = destination.join(root);
    if !directories.contains(root)
        || !fs::symlink_metadata(root_dir.join("install-release.sh"))
            .is_ok_and(|metadata| metadata.is_file())
    {
        return Err(rejected("the release has no installer"));
    }
    Ok(root_dir)
}
