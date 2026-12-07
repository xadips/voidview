use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{UpdateResult, fail, no_reparse};

const MARKER: &str = ".voidview-managed";
const MARKER_ID: &[u8] = b"io.github.xadips.voidview\n";
const INVENTORY: &str = ".voidview-files.json";
const MAX_INVENTORY_BYTES: u64 = 64 * 1024;
const MAX_ENTRIES: usize = 512;
const MAX_EXTRACTED_BYTES: u64 = 768 * 1024 * 1024;
const MAX_MEMBER_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InventoryManifest {
    format: u32,
    files: Vec<String>,
}

struct Inventory {
    files: BTreeSet<String>,
    dirs: BTreeSet<String>,
}

impl Inventory {
    fn read(input: impl Read) -> UpdateResult<Self> {
        let mut bytes = Vec::new();
        input
            .take(MAX_INVENTORY_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(fail)?;
        if bytes.len() as u64 > MAX_INVENTORY_BYTES {
            return Err("Windows bundle inventory exceeds its size limit".into());
        }
        let manifest: InventoryManifest = serde_json::from_slice(&bytes).map_err(fail)?;
        if manifest.format != 1 || manifest.files.len() > MAX_ENTRIES {
            return Err("unsupported Windows bundle inventory".into());
        }
        let mut files = BTreeSet::new();
        let mut dirs = BTreeSet::new();
        for name in manifest.files {
            if name.len() > 512 || name.split('/').any(|part| !safe_component(part)) {
                return Err("Windows bundle inventory contains an invalid path".into());
            }
            dirs.extend(
                name.match_indices('/')
                    .map(|(index, _)| name[..index].to_owned()),
            );
            if !files.insert(name) {
                return Err("Windows bundle inventory contains a duplicate path".into());
            }
        }
        if [MARKER, INVENTORY, "voidview.exe"]
            .iter()
            .any(|name| !files.contains(*name))
            || files.len() + dirs.len() + 1 > MAX_ENTRIES
        {
            return Err(
                "Windows bundle inventory is missing required files or contains too many entries"
                    .into(),
            );
        }
        let mut casefolded = BTreeSet::new();
        if files
            .iter()
            .chain(&dirs)
            .any(|name| !casefolded.insert(name.to_ascii_lowercase()))
        {
            return Err("Windows bundle inventory contains conflicting paths".into());
        }
        Ok(Self { files, dirs })
    }
}

fn safe_component(part: &str) -> bool {
    if part.is_empty()
        || part.ends_with('.')
        || part.len() > 255
        || !part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
    {
        return false;
    }
    let stem = part.split('.').next().unwrap().to_ascii_uppercase();
    !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix)
                .is_some_and(|suffix| suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit())
        })
}

pub(super) fn read_marker(root: &Path) -> bool {
    let path = root.join(MARKER);
    fs::symlink_metadata(&path).is_ok_and(|metadata| {
        metadata.is_file() && no_reparse(&metadata) && metadata.len() == MARKER_ID.len() as u64
    }) && fs::read(path).is_ok_and(|bytes| bytes == MARKER_ID)
}

pub(super) fn verify_archive(path: &Path, size: u64, root: &str) -> UpdateResult<()> {
    let file = File::open(path).map_err(fail)?;
    if file.metadata().map_err(fail)?.len() != size {
        return Err("unexpected Windows update package size".into());
    }
    let mut archive = zip::ZipArchive::new(file).map_err(fail)?;
    if archive.len() > MAX_ENTRIES {
        return Err("Windows update package contains too many entries".into());
    }
    archive.validate_header_consistency().map_err(fail)?;
    let prefix = format!("{root}/");
    let inventory = {
        let manifest = archive
            .by_name(&format!("{prefix}{INVENTORY}"))
            .map_err(fail)?;
        if !manifest.is_file() || manifest.is_symlink() || manifest.size() > MAX_INVENTORY_BYTES {
            return Err("invalid inventory entry in Windows update package".into());
        }
        Inventory::read(manifest)?
    };
    let mut files = BTreeSet::new();
    let mut directories = BTreeSet::new();
    let mut size = 0u64;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(fail)?;
        let name = entry.name().map_err(fail)?;
        let relative = name.strip_prefix(&prefix).ok_or_else(|| {
            "Windows update package contains a file outside its bundle".to_owned()
        })?;
        if entry.is_symlink() {
            return Err("Windows update package contains a linked entry".into());
        }
        if entry.is_dir() {
            let name = relative.strip_suffix('/').unwrap_or(relative);
            if entry.size() != 0
                || (!name.is_empty() && !inventory.dirs.contains(name))
                || !directories.insert(name.to_owned())
            {
                return Err(
                    "Windows update package contains an unexpected or duplicate directory".into(),
                );
            }
        } else if entry.is_file()
            && entry.size() <= MAX_MEMBER_BYTES
            && (relative != "voidview.exe" || entry.size() > 0)
            && inventory.files.contains(relative)
            && files.insert(relative.to_owned())
        {
            size = size
                .checked_add(entry.size())
                .filter(|size| *size <= MAX_EXTRACTED_BYTES)
                .ok_or_else(|| {
                    "Windows update bundle exceeds the extraction size limit".to_owned()
                })?;
        } else {
            return Err(
                "Windows update package contains an unexpected, oversized, or duplicate file"
                    .into(),
            );
        }
    }
    if files != inventory.files {
        return Err("Windows update package is missing bundled files".into());
    }
    Ok(())
}

pub(super) fn check_bundle(path: &Path, destination: Option<&Path>) -> UpdateResult<()> {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && no_reparse(&m)) || !read_marker(path)
    {
        return Err("missing or unrecognized managed Windows bundle".into());
    }
    let inventory_path = path.join(INVENTORY);
    if !fs::symlink_metadata(&inventory_path).is_ok_and(|m| m.is_file() && no_reparse(&m)) {
        return Err("missing or linked Windows bundle inventory".into());
    }
    let mut inventory = Inventory::read(File::open(inventory_path).map_err(fail)?)?;
    walk_directory(path, "", destination, &mut inventory)?;
    if !inventory.files.is_empty() || !inventory.dirs.is_empty() {
        return Err("Windows bundle is missing files listed in its inventory".into());
    }
    Ok(())
}

fn walk_directory(
    directory: &Path,
    prefix: &str,
    destination: Option<&Path>,
    inventory: &mut Inventory,
) -> UpdateResult<()> {
    if let Some(destination) = destination {
        fs::create_dir(destination).map_err(fail)?;
    }
    for entry in fs::read_dir(directory).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        let name = entry.file_name();
        let relative = format!("{prefix}{}", name.to_string_lossy());
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(fail)?;
        if !no_reparse(&metadata) {
            return Err(format!(
                "Windows bundle contains a linked entry: {relative}"
            ));
        }
        if relative == "voidview.exe" && metadata.len() == 0 {
            return Err("Windows bundle executable is empty".into());
        }
        let target = destination.map(|dir| dir.join(&name));
        if metadata.is_dir() && inventory.dirs.remove(&relative) {
            walk_directory(&path, &format!("{relative}/"), target.as_deref(), inventory)?;
        } else if metadata.is_file() && inventory.files.remove(&relative) {
            if let Some(target) = target {
                fs::copy(&path, target).map_err(fail)?;
            }
        } else {
            return Err(format!(
                "move the extra file outside the Windows bundle before updating: {relative}"
            ));
        }
    }
    Ok(())
}

pub(super) struct Backup {
    staging: tempfile::TempDir,
    destination: PathBuf,
}

impl Backup {
    pub(super) fn prepare(bundle: &Path) -> UpdateResult<Self> {
        let parent = bundle.parent().unwrap();
        let destination = parent.join("app.previous");
        existing_backup(&destination)?;
        let staging = tempfile::Builder::new()
            .prefix(".voidview-backup-")
            .tempdir_in(parent)
            .map_err(fail)?;
        check_bundle(bundle, Some(&staging.path().join("app")))?;
        Ok(Self {
            staging,
            destination,
        })
    }

    pub(super) fn publish(self) -> UpdateResult<()> {
        let staged = self.staging.path().join("app");
        let previous_backup = self.staging.path().join("older");
        if existing_backup(&self.destination)? {
            fs::rename(&self.destination, &previous_backup).map_err(fail)?;
        }
        if let Err(error) = fs::rename(staged, &self.destination) {
            if previous_backup.exists()
                && let Err(restore) = fs::rename(&previous_backup, &self.destination)
            {
                let preserved = self.staging.keep();
                return Err(format!(
                    "could not publish backup: {error}; previous backup at {}: {restore}",
                    preserved.display()
                ));
            }
            return Err(fail(error));
        }
        Ok(())
    }
}

fn existing_backup(path: &Path) -> UpdateResult<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => {
            check_bundle(path, None)?;
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(fail(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    const FILES: &[&str] = &[MARKER, INVENTORY, "voidview.exe", "share/resource.bin"];

    fn manifest(files: &[&str]) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"format": 1, "files": files})).unwrap()
    }

    #[test]
    fn inventory_rejects_case_aliases_and_windows_device_names() {
        assert!(Inventory::read(&manifest(FILES)[..]).is_ok());
        for name in [
            "share/../oops",
            "share/CON.txt",
            "share./bad",
            "SHARE/other",
            "share",
            "VOIDVIEW.exe",
        ] {
            let mut files = FILES.to_vec();
            files.push(name);
            assert!(Inventory::read(&manifest(&files)[..]).is_err(), "{name}");
        }
    }

    #[test]
    fn zip_requires_inventory_and_allows_its_declared_resources() {
        let fixture = tempfile::tempdir().unwrap();
        let root = "voidview-1.2.3-x86_64-pc-windows-msvc";
        let path = fixture.path().join("package.zip");
        let make_archive = |extra: Option<&str>, missing: bool| {
            let mut writer = zip::ZipWriter::new(File::create(&path).unwrap());
            let options = SimpleFileOptions::default();
            let files = if missing {
                &FILES[..FILES.len() - 1]
            } else {
                FILES
            };
            writer.add_directory(format!("{root}/"), options).unwrap();
            for member in files {
                writer
                    .start_file(format!("{root}/{member}"), options)
                    .unwrap();
                if *member == INVENTORY {
                    writer.write_all(&manifest(FILES)).unwrap();
                } else {
                    writer.write_all(b"fixture").unwrap();
                }
            }
            if let Some(extra) = extra {
                writer.start_file(extra, options).unwrap();
                writer.write_all(b"unexpected").unwrap();
            }
            writer.finish().unwrap().metadata().unwrap().len()
        };
        assert!(verify_archive(&path, make_archive(None, false), root).is_ok());
        assert!(verify_archive(&path, make_archive(None, true), root).is_err());
        assert!(verify_archive(&path, make_archive(Some("unrelated.txt"), false), root).is_err());
    }

    #[test]
    fn backup_preserves_owned_tree_and_refuses_extra_files() {
        let location = tempfile::tempdir().unwrap();
        let app = location.path().join("app");
        fs::create_dir_all(app.join("share")).unwrap();
        fs::write(app.join(MARKER), MARKER_ID).unwrap();
        fs::write(app.join(INVENTORY), manifest(FILES)).unwrap();
        fs::write(app.join("voidview.exe"), b"original").unwrap();
        fs::write(app.join("share/resource.bin"), b"resource").unwrap();
        Backup::prepare(&app).unwrap().publish().unwrap();
        assert_eq!(
            fs::read(location.path().join("app.previous/share/resource.bin")).unwrap(),
            b"resource"
        );
        let other = location.path().join("app.previous/document.txt");
        fs::write(&other, "keep").unwrap();
        assert!(Backup::prepare(&app).is_err());
        assert_eq!(fs::read_to_string(other).unwrap(), "keep");
    }
}
