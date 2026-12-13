use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use serde::Deserialize;

use super::{UpdateResult, fail};

const MARKER: &str = ".voidview-managed";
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

pub(super) fn verify_archive(file: &mut File, size: u64, root: &str) -> UpdateResult<()> {
    file.seek(SeekFrom::Start(0)).map_err(fail)?;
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
        let size = make_archive(None, false);
        assert!(verify_archive(&mut File::open(&path).unwrap(), size, root).is_ok());
        let size = make_archive(None, true);
        assert!(verify_archive(&mut File::open(&path).unwrap(), size, root).is_err());
        let size = make_archive(Some("unrelated.txt"), false);
        assert!(verify_archive(&mut File::open(&path).unwrap(), size, root).is_err());
    }
}
