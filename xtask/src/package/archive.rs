use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read};
use std::path::Path;
use std::sync::LazyLock;

use flate2::{Compression, GzBuilder, read::MultiGzDecoder};
use regex::Regex;
use tar::{Archive, Builder, Entry, EntryType, Header};
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

use super::{Result, Target, layout, set_mode};

const DIR_MODE: u32 = 0o755;
const ZIP_REGULAR_FILE: u32 = 0o100_000;
const MIB: u64 = 1024 * 1024;
// Current desktop executables are about 100 MiB or smaller. Leave room for growth and
// additional resources while bounding verification of an untrusted release artifact.
const MAX_MEMBER_BYTES: u64 = 512 * MIB;
const MAX_PAYLOAD_BYTES: u64 = 768 * MIB;
const MAX_TAR_BYTES: u64 = MAX_PAYLOAD_BYTES + MIB;
const MAX_ARCHIVE_BYTES: u64 = MAX_TAR_BYTES + 2 * MIB;
const MAX_TAR_PADDING: u64 = 64 * 1024;

#[derive(Default)]
struct PayloadBudget {
    used: u64,
}

impl PayloadBudget {
    fn charge(&mut self, size: u64) -> Result<()> {
        if size > MAX_MEMBER_BYTES {
            return Err(format!("archive member exceeds {} MiB", MAX_MEMBER_BYTES / MIB).into());
        }
        if self.used + size > MAX_PAYLOAD_BYTES {
            return Err(format!("archive payload exceeds {} MiB", MAX_PAYLOAD_BYTES / MIB).into());
        }
        self.used += size;
        Ok(())
    }
}

pub(super) fn identify(archive: &Path) -> Result<(&str, Target, &str)> {
    static IDENTITY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[0-9][0-9A-Za-z.+-]*$").unwrap());
    if let Some(name) = archive.file_name().and_then(|name| name.to_str()) {
        for target in [Target::Linux, Target::Windows] {
            if let Some(stem) = name.strip_suffix(target.suffix())
                && let Some(identity) = stem
                    .strip_prefix("voidview-")
                    .and_then(|text| text.strip_suffix(&format!("-{}", target.triple())))
                && IDENTITY.is_match(identity)
            {
                return Ok((stem, target, identity));
            }
        }
    }
    Err(format!("invalid Voidview archive name: {}", archive.display()).into())
}

pub(super) fn stem(identity: &str, target: Target) -> String {
    format!("voidview-{identity}-{}", target.triple())
}

fn dirs(stem: &str, files: &BTreeMap<String, layout::Member>) -> BTreeSet<String> {
    let mut dirs = BTreeSet::from([stem.to_owned()]);
    for name in files.keys() {
        for (index, _) in name.match_indices('/') {
            dirs.insert(format!("{stem}/{}", &name[..index]));
        }
    }
    dirs
}

fn gzip<W: io::Write>(destination: W) -> flate2::write::GzEncoder<W> {
    GzBuilder::new()
        .mtime(0)
        .write(destination, Compression::default())
}

pub(super) fn gzip_file(source: &Path, destination: &Path) -> Result<()> {
    let mut compressed = gzip(File::create_new(destination)?);
    io::copy(&mut BufReader::new(File::open(source)?), &mut compressed)?;
    compressed.finish()?;
    Ok(())
}

pub(super) fn write(path: &Path, stage: &Path, stem: &str, target: Target) -> Result<()> {
    let output = BufWriter::new(File::create_new(path)?);
    let files = layout::members(target);
    let mut budget = PayloadBudget::default();
    match target {
        Target::Linux => {
            let mut tar = Builder::new(gzip(output));
            for path in dirs(stem, &files) {
                tar.append_data(
                    &mut header(EntryType::Directory, DIR_MODE, 0),
                    path,
                    io::empty(),
                )?;
            }
            for (path, member) in files {
                let file = File::open(stage.join(&path))?;
                let size = file.metadata()?.len();
                budget.charge(size)?;
                let mut header = header(EntryType::Regular, member.mode, size);
                tar.append_data(&mut header, format!("{stem}/{path}"), BufReader::new(file))?;
            }
            tar.into_inner()?.finish()?.into_inner()?;
        }
        Target::Windows => {
            let mut zip = ZipWriter::new(output);
            let options = SimpleFileOptions::default()
                // zip defaults to DOS on Windows, where the reader synthesizes permissions.
                .system(zip::System::Unix)
                .compression_method(CompressionMethod::Deflated)
                .last_modified_time(DateTime::default());
            for (path, member) in files {
                let file = File::open(stage.join(&path))?;
                budget.charge(file.metadata()?.len())?;
                zip.start_file(
                    format!("{stem}/{path}"),
                    options.unix_permissions(member.mode),
                )?;
                io::copy(&mut BufReader::new(file), &mut zip)?;
            }
            zip.finish()?.into_inner()?;
        }
    }
    check_archive_size(fs::metadata(path)?.len())
}

fn header(kind: EntryType, mode: u32, size: u64) -> Header {
    let mut header = Header::new_ustar();
    header.set_entry_type(kind);
    header.set_mode(mode);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(0);
    header.set_size(size);
    header
}

fn check_archive_size(size: u64) -> Result<()> {
    if size > MAX_ARCHIVE_BYTES {
        return Err(format!("compressed archive exceeds {} MiB", MAX_ARCHIVE_BYTES / MIB).into());
    }
    Ok(())
}

fn open_archive(path: &Path) -> Result<File> {
    let source = File::open(path)?;
    check_archive_size(source.metadata()?.len())?;
    Ok(source)
}

pub(super) fn zip_has_windows_marker(path: &Path, identity: &str) -> Result<bool> {
    let mut zip = ZipArchive::new(BufReader::new(open_archive(path)?))?;
    let marker = format!(
        "{}/{}",
        stem(identity, Target::Windows),
        layout::WINDOWS_MARKER
    );
    match zip.by_name(&marker) {
        Ok(entry) => {
            verify_windows_marker(entry)?;
            Ok(true)
        }
        Err(zip::result::ZipError::FileNotFound) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn verify_windows_marker(reader: impl Read) -> Result<()> {
    let mut bytes = Vec::new();
    reader
        .take(layout::WINDOWS_MARKER_BYTES.len() as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes != layout::WINDOWS_MARKER_BYTES {
        return Err("invalid Windows update marker".into());
    }
    Ok(())
}

pub(super) fn snapshot(original: &Path, destination: &Path) -> Result<()> {
    let source = open_archive(original)?;
    let mut target = File::create_new(destination)?;
    let copied = io::copy(&mut source.take(MAX_ARCHIVE_BYTES + 1), &mut target)?;
    check_archive_size(copied)
}

pub(super) fn require_empty(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(info) if info.is_dir() && fs::read_dir(path)?.next().is_none() => Ok(()),
        Ok(_) => Err(format!("directory must be empty: {}", path.display()).into()),
        Err(err) => Err(err.into()),
    }
}

pub(super) fn staging_dir(destination: &Path, label: &str) -> Result<TempDir> {
    require_empty(destination)?;
    let parent = destination
        .parent()
        .ok_or("destination must have a parent directory")?;
    fs::create_dir_all(parent)?;
    Ok(tempfile::Builder::new().prefix(label).tempdir_in(parent)?)
}

pub(super) fn publish_dir(stage: &Path, destination: &Path) -> Result<()> {
    require_empty(destination)?;
    match fs::remove_dir(destination) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    fs::rename(stage, destination)?;
    Ok(())
}

pub(super) fn extract(
    archive: &Path,
    destination: &Path,
    stem: &str,
    target: Target,
) -> Result<()> {
    let stage = staging_dir(destination, ".voidview-extract-")?;
    unpack(archive, stage.path(), stem, target)?;
    set_mode(stage.path(), DIR_MODE)?;
    publish_dir(stage.path(), destination)
}

// Only names and modes from our layout can reach the filesystem. Use a private staging
// directory, with no links, until every archive member and checksum has been verified.
fn unpack(archive: &Path, destination: &Path, stem: &str, target: Target) -> Result<()> {
    let files = layout::members(target);
    let mut members = files
        .iter()
        .map(|(name, member)| (format!("{stem}/{name}"), member.mode))
        .collect();
    let source = BufReader::new(open_archive(archive)?);
    match target {
        Target::Linux => unpack_tar(source, destination, dirs(stem, &files), &mut members)?,
        Target::Windows => {
            unpack_zip(source, destination, &mut members)?;
            let root = destination.join(stem);
            verify_windows_marker(File::open(root.join(layout::WINDOWS_MARKER))?)?;
            let mut inventory = Vec::new();
            File::open(root.join(layout::WINDOWS_INVENTORY))?
                .take(layout::MAX_WINDOWS_INVENTORY_BYTES as u64 + 1)
                .read_to_end(&mut inventory)?;
            if inventory != layout::windows_inventory()? {
                return Err("invalid Windows file inventory".into());
            }
        }
    }
    if !members.is_empty() {
        return Err("archive is missing required files".into());
    }
    Ok(())
}

fn unpack_tar(
    source: impl Read,
    destination: &Path,
    mut dirs: BTreeSet<String>,
    files: &mut BTreeMap<String, u32>,
) -> Result<()> {
    let decoded = MultiGzDecoder::new(source.take(MAX_ARCHIVE_BYTES + 1));
    let mut archive = Archive::new(decoded.take(MAX_TAR_BYTES + 1));
    let path_limit = files.keys().map(String::len).max().unwrap_or_default();
    let mut long_name = None;
    let mut budget = PayloadBudget::default();
    for entry in archive.entries()?.raw(true) {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        if kind.is_pax_local_extensions() || kind.is_gnu_longname() {
            if long_name.is_some() || entry.size() > u64::try_from(path_limit + 32)? {
                return Err("unexpected tar path extension".into());
            }
            long_name = Some(tar_long_name(&mut entry)?);
            continue;
        }
        let header_name = entry.path_bytes();
        let header_name = std::str::from_utf8(&header_name)?;
        let name = long_name.take().unwrap_or_else(|| header_name.to_owned());
        if !name.starts_with(header_name) {
            return Err("tar path extension differs from the base header".into());
        }
        let mode = entry.header().mode()?;
        if kind.is_dir() {
            let name = name.strip_suffix('/').unwrap_or(&name);
            if !dirs.remove(name) || mode != DIR_MODE || entry.size() != 0 {
                return Err(format!("unexpected tar directory or permissions: {name}").into());
            }
            let dir = destination.join(name);
            fs::create_dir_all(&dir)?;
            set_mode(&dir, DIR_MODE)?;
        } else if kind.is_file() {
            let size = entry.size();
            extract_file(&name, mode, size, entry, destination, files, &mut budget)?;
        } else {
            return Err("tar may only contain regular files and directories".into());
        }
    }
    if !dirs.is_empty() || long_name.is_some() {
        return Err(
            "archive is missing required directories or has an unterminated path extension".into(),
        );
    }
    // Tar's iterator stops at the first zero header. Consume the remainder to check the gzip
    // trailer and reject additional entries a reader ignoring tar's zero blocks would see.
    finish_tar(archive.into_inner())
}

fn finish_tar(mut remainder: io::Take<impl Read>) -> Result<()> {
    let before_padding = remainder.limit();
    let mut padding = remainder.by_ref().take(MAX_TAR_PADDING + 1);
    let mut buffer = [0; 8192];
    loop {
        let read = padding.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        if buffer[..read].iter().any(|&byte| byte != 0) {
            return Err("unexpected data after end of tar archive".into());
        }
    }
    if remainder.limit() == 0 {
        return Err(format!("decoded tar exceeds {} MiB", MAX_TAR_BYTES / MIB).into());
    }
    if before_padding - remainder.limit() > MAX_TAR_PADDING {
        return Err("tar end padding exceeds 64 KiB".into());
    }
    Ok(())
}

fn tar_long_name<R: Read>(entry: &mut Entry<'_, R>) -> Result<String> {
    if entry.header().entry_type().is_gnu_longname() {
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        return Ok(
            std::str::from_utf8(bytes.strip_suffix(b"\0").ok_or("invalid GNU tar path")?)?
                .to_owned(),
        );
    }
    let mut fields = entry
        .pax_extensions()?
        .ok_or("missing tar path extension")?;
    let field = fields.next().ok_or("missing tar path extension")??;
    if field.key_bytes() != b"path" || fields.next().is_some() {
        return Err("unexpected tar path extension".into());
    }
    Ok(std::str::from_utf8(field.value_bytes())?.to_owned())
}

fn unpack_zip(
    source: impl Read + io::Seek,
    destination: &Path,
    files: &mut BTreeMap<String, u32>,
) -> Result<()> {
    let mut zip = ZipArchive::new(source)?;
    if zip.len() != files.len() || zip.has_duplicate_names() {
        return Err("ZIP file list differs from the release layout".into());
    }
    zip.validate_header_consistency()?;
    let mut budget = PayloadBudget::default();
    for index in 0..zip.len() {
        let entry = zip.by_index(index)?;
        // Header consistency requires the same UnicodePath field in both headers. Reject the
        // field itself so standard Windows extractors and this verifier use the same name bytes.
        if entry
            .extra_data_fields()
            .any(|field| matches!(field, zip::ExtraField::UnicodePath(_)))
        {
            return Err("ZIP may not override file names with UnicodePath fields".into());
        }
        let name = std::str::from_utf8(entry.name_raw())?.to_owned();
        let mode = entry
            .unix_mode()
            .filter(|mode| mode & 0o170_000 == ZIP_REGULAR_FILE)
            .ok_or("ZIP may only contain regular files with Unix mode metadata")?;
        let size = entry.size();
        if name.rsplit('/').next() == Some(layout::WINDOWS_INVENTORY)
            && size > layout::MAX_WINDOWS_INVENTORY_BYTES as u64
        {
            return Err("Windows file inventory exceeds the size limit".into());
        }
        extract_file(
            &name,
            mode & 0o7777,
            size,
            entry,
            destination,
            files,
            &mut budget,
        )?;
    }
    Ok(())
}

fn extract_file(
    name: &str,
    mode: u32,
    size: u64,
    reader: impl Read,
    destination: &Path,
    files: &mut BTreeMap<String, u32>,
    budget: &mut PayloadBudget,
) -> Result<()> {
    if files.remove(name) != Some(mode) {
        return Err(format!("unexpected archive file or permissions: {name}").into());
    }
    budget.charge(size)?;
    let path = destination.join(name);
    fs::create_dir_all(
        path.parent()
            .ok_or("archive member must have a parent directory")?,
    )?;
    let mut output = File::create_new(&path)?;
    let actual = io::copy(&mut reader.take(size + 1), &mut output)?;
    if actual != size {
        return Err(format!("unexpected archive member size: {name}").into());
    }
    set_mode(&path, mode)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tar_refuses_oversized_member_metadata_before_copying() {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("bundle");
        let destination = temp.path().join("extracted");
        let stem = stem("0.1.0", Target::Linux);
        let mut tar = Builder::new(gzip(File::create(&bundle).unwrap()));
        tar.append_data(
            &mut header(EntryType::Regular, 0o644, MAX_MEMBER_BYTES + 1),
            format!("{stem}/NOTICE"),
            io::empty(),
        )
        .unwrap();
        tar.into_inner().unwrap().finish().unwrap();
        let err = extract(&bundle, &destination, &stem, Target::Linux).unwrap_err();
        assert!(
            err.to_string().contains("archive member exceeds 512 MiB"),
            "{err}"
        );
        assert!(!destination.exists());
    }

    #[test]
    fn total_archive_bytes_and_tar_end_padding_are_bounded() {
        let mut budget = PayloadBudget::default();
        budget.charge(MAX_MEMBER_BYTES).unwrap();
        budget.charge(MAX_PAYLOAD_BYTES - MAX_MEMBER_BYTES).unwrap();
        assert!(
            budget
                .charge(1)
                .unwrap_err()
                .to_string()
                .contains("archive payload exceeds")
        );
        assert!(check_archive_size(MAX_ARCHIVE_BYTES + 1).is_err());
        finish_tar(io::repeat(0).take(MAX_TAR_PADDING).take(MAX_TAR_BYTES + 1)).unwrap();
        assert!(
            finish_tar(io::repeat(0).take(MAX_TAR_BYTES + 1))
                .unwrap_err()
                .to_string()
                .contains("tar end padding exceeds")
        );
        // Only a few bytes of decoded budget remain when we reach the padding.
        assert!(
            finish_tar(io::repeat(0).take(8))
                .unwrap_err()
                .to_string()
                .contains("decoded tar exceeds")
        );
    }

    #[test]
    fn zip_rejects_unicode_path_name_overrides() {
        use flate2::Crc;
        use std::io::Cursor;
        use zip::write::FullFileOptions;

        let dest = tempfile::tempdir().unwrap();
        let raw = "bundle/license";
        let renamed = "bundle/LICENSE";
        let mut crc = Crc::new();
        crc.update(raw.as_bytes());
        let mut info_zip_path = vec![1]; // UnicodePath field version.
        info_zip_path.extend(crc.sum().to_le_bytes());
        info_zip_path.extend(renamed.as_bytes());
        for central_only in [false, true] {
            let mut options = FullFileOptions::default().unix_permissions(0o644);
            options
                .add_extra_field(0x7075, &info_zip_path, central_only)
                .unwrap();
            let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
            zip.start_file(raw, options).unwrap();
            let bytes = zip.finish().unwrap();
            let files = &mut BTreeMap::from([(renamed.to_owned(), 0o644)]);
            let err = unpack_zip(bytes, dest.path(), files).unwrap_err();
            assert!(err.to_string().contains("UnicodePath"), "{err}");
            assert!(!dest.path().join("bundle").exists());
        }
    }

    #[test]
    fn tar_rejects_nonregular_duplicate_and_trailing_members() {
        let temp = tempfile::tempdir().unwrap();
        let stem = stem("0.1.0", Target::Linux);
        let bundle = temp.path().join("bundle");
        let output = temp.path().join("output");
        let members = layout::members(Target::Linux);
        for case in ["link", "duplicate", "trailing"] {
            let mut tar = Builder::new(gzip(File::create(&bundle).unwrap()));
            for path in dirs(&stem, &members) {
                tar.append_data(
                    &mut header(EntryType::Directory, DIR_MODE, 0),
                    path,
                    io::empty(),
                )
                .unwrap();
            }
            for (name, member) in &members {
                let path = format!("{stem}/{name}");
                let mut entry = header(EntryType::Regular, member.mode, 0);
                if case == "link" && name == "LICENSE" {
                    entry.set_entry_type(EntryType::Symlink);
                    entry.set_link_name("../outside").unwrap();
                }
                tar.append_data(&mut entry, &path, io::empty()).unwrap();
                if case == "duplicate" && name == "LICENSE" {
                    tar.append_data(&mut entry, &path, io::empty()).unwrap();
                }
            }
            let mut gzip = tar.into_inner().unwrap();
            if case == "trailing" {
                use std::io::Write;
                gzip.write_all(b"unexpected trailing data").unwrap();
            }
            gzip.finish().unwrap();
            assert!(
                extract(&bundle, &output, &stem, Target::Linux).is_err(),
                "accepted tar with {case} members"
            );
            assert!(!output.exists());
        }
    }

    #[test]
    fn accepts_the_path_only_pax_headers_written_by_older_linux_packagers() {
        let temp = tempfile::tempdir().unwrap();
        let stem = stem("0.1.0-dev+g123abcd.release", Target::Linux);
        let bundle = temp.path().join("bundle");
        let output = temp.path().join("output");
        let members = layout::members(Target::Linux);
        let mut tar = Builder::new(gzip(File::create(&bundle).unwrap()));
        let files = members
            .iter()
            .map(|(name, member)| (format!("{stem}/{name}"), member.mode, EntryType::Regular));
        let directories = dirs(&stem, &members)
            .into_iter()
            .map(|name| (format!("{name}/"), DIR_MODE, EntryType::Directory));
        for (path, mode, kind) in directories.chain(files) {
            let base = if path.len() > 100 {
                tar.append_pax_extensions([("path", path.as_bytes())])
                    .unwrap();
                &path[..100]
            } else {
                &path
            };
            tar.append_data(&mut header(kind, mode, 0), base, io::empty())
                .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
        extract(&bundle, &output, &stem, Target::Linux).unwrap();
        assert!(output.join(stem).join("bin/voidview").is_file());
    }
}
