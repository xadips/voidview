//! On-disk record format and accounting for the thumbnail cache: file naming, the `v1`
//! (raw), `v2` (zlib) and `v3` (PNG) record encodings, and budget-based eviction.

use std::{
    fs::{self, File},
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use atomicwrites::{AtomicFile, OverwriteBehavior};
use flate2::read::ZlibDecoder;
use image::{
    ImageEncoder, ImageFormat, ImageReader,
    codecs::png::{CompressionType, PngEncoder},
};
use sha2::{Digest, Sha256};

use crate::{Error, THUMBNAIL_SIDE, Thumbnail};

pub(crate) const CACHE_BUDGET: u64 = 512 * 1024 * 1024;
pub(crate) const CACHE_RESCAN_WRITES: usize = 128;
pub(crate) const CACHE_MAGIC: &[u8; 8] = b"VVTHMB01";
// Written until records switched to PNG; still readable.
pub(crate) const CACHE_COMPRESSED_MAGIC: &[u8; 8] = b"VVTHMB02";
pub(crate) const CACHE_PNG_MAGIC: &[u8; 8] = b"VVTHMB03";
pub(crate) const CACHE_HEADER: usize = 8 + 4 + 4 + 32;
pub(crate) const MAX_CACHE: u64 =
    CACHE_HEADER as u64 + THUMBNAIL_SIDE as u64 * THUMBNAIL_SIDE as u64 * 4;

pub(crate) fn cache_path(directory: &Path, url: &str) -> PathBuf {
    let digest = Sha256::digest(url.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    directory.join(format!("v1-{hex}.rgba"))
}

pub(crate) fn read_limited(reader: impl Read, limit: u64) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Network)?;
    if bytes.len() as u64 > limit {
        return Err(Error::TooLarge);
    }
    Ok(bytes)
}

pub(crate) fn read_cache(path: &Path) -> Option<Thumbnail> {
    if !fs::symlink_metadata(path).ok()?.file_type().is_file() {
        return None;
    }
    let bytes = read_limited(File::open(path).ok()?, MAX_CACHE).ok()?;
    if bytes.len() < CACHE_HEADER {
        return None;
    }
    let width = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    let height = u32::from_le_bytes(bytes[12..16].try_into().ok()?);
    if width == 0 || height == 0 || width > THUMBNAIL_SIDE || height > THUMBNAIL_SIDE {
        return None;
    }
    let expected = width as usize * height as usize * 4;
    let payload = &bytes[CACHE_HEADER..];
    let rgba = if &bytes[..8] == CACHE_MAGIC {
        payload.to_vec()
    } else if &bytes[..8] == CACHE_PNG_MAGIC {
        decode_png(payload, width, height)?
    } else if &bytes[..8] == CACHE_COMPRESSED_MAGIC {
        let mut decoder = ZlibDecoder::new(payload);
        let rgba = read_limited(&mut decoder, expected as u64).ok()?;
        if decoder.total_in() != payload.len() as u64 {
            return None;
        }
        rgba
    } else {
        return None;
    };
    if rgba.len() != expected || cache_digest(width, height, &rgba).as_slice() != &bytes[16..48] {
        return None;
    }
    Some(Thumbnail {
        width,
        height,
        rgba,
    })
}

pub(crate) fn decode_png(payload: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    // The decoder ignores bytes after IEND, so require the record to end with that chunk.
    const IEND: [u8; 12] = [0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82];
    if !payload.ends_with(&IEND) {
        return None;
    }
    let mut reader = ImageReader::with_format(Cursor::new(payload), ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(THUMBNAIL_SIDE);
    limits.max_image_height = Some(THUMBNAIL_SIDE);
    limits.max_alloc = Some(MAX_CACHE);
    reader.limits(limits);
    let image = reader.decode().ok()?.into_rgba8();
    (image.width() == width && image.height() == height).then(|| image.into_raw())
}

pub(crate) fn encode_png(thumbnail: &Thumbnail) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    PngEncoder::new_with_quality(
        &mut out,
        CompressionType::Default,
        image::codecs::png::FilterType::Adaptive,
    )
    .write_image(
        &thumbnail.rgba,
        thumbnail.width,
        thumbnail.height,
        image::ExtendedColorType::Rgba8,
    )
    .ok()?;
    Some(out)
}

pub(crate) fn cache_digest(width: u32, height: u32, rgba: &[u8]) -> sha2::digest::Output<Sha256> {
    let mut hash = Sha256::new();
    hash.update(width.to_le_bytes());
    hash.update(height.to_le_bytes());
    hash.update(rgba);
    hash.finalize()
}

pub(crate) fn persist(path: &Path, thumbnail: &Thumbnail) -> io::Result<u64> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no cache directory"))?;
    fs::create_dir_all(parent)?;
    // Lossless PNG averages well under half the size of zlib-compressed RGBA for artwork.
    // Fall back to raw pixels when it does not help, which also bounds every record.
    let encoded = encode_png(thumbnail);
    let (magic, payload) = match &encoded {
        Some(png) if png.len() < thumbnail.rgba.len() => (CACHE_PNG_MAGIC, png.as_slice()),
        _ => (CACHE_MAGIC, thumbnail.rgba.as_slice()),
    };
    AtomicFile::new(path, OverwriteBehavior::AllowOverwrite)
        .write(|file| {
            file.write_all(magic)?;
            file.write_all(&thumbnail.width.to_le_bytes())?;
            file.write_all(&thumbnail.height.to_le_bytes())?;
            file.write_all(&cache_digest(
                thumbnail.width,
                thumbnail.height,
                &thumbnail.rgba,
            ))?;
            file.write_all(payload)?;
            file.sync_all()
        })
        .map_err(io::Error::other)?;
    Ok(CACHE_HEADER as u64 + payload.len() as u64)
}

// Only this exact namespace belongs to the thumbnail cache. Do not follow symlinks.
pub(crate) fn owned_cache_name(name: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let Some(hash) = name
        .strip_prefix("v1-")
        .and_then(|s| s.strip_suffix(".rgba"))
    else {
        return false;
    };
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Default)]
pub(crate) struct CacheBudget {
    pub(crate) directory_modified: Option<SystemTime>,
    pub(crate) bytes: u64,
    pub(crate) writes: usize,
}

impl CacheBudget {
    pub(crate) fn reconcile(&mut self, directory: &Path, budget: u64, protected: Option<&Path>) {
        let bytes = evict(directory, budget, protected);
        self.directory_modified = bytes.and_then(|_| directory_modified(directory));
        self.bytes = bytes.unwrap_or_default();
        self.writes = 0;
    }

    pub(crate) fn write(
        &mut self,
        directory: &Path,
        path: &Path,
        image: &Thumbnail,
        budget: u64,
    ) -> io::Result<()> {
        // Appending a new entry allows accounting for exactly the bytes that persist writes.
        // Overwrites and changes to the directory may have invalidated the previous total.
        let unchanged = self.directory_modified.is_some()
            && self.directory_modified == directory_modified(directory);
        let new_entry =
            fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
        let written = persist(path, image)?;
        self.bytes = self.bytes.saturating_add(written);
        self.writes += 1;

        // Directory mtimes may be coarse and do not track in-place file edits. Recheck
        // periodically as well, and always take a fresh inventory before evicting.
        if !unchanged || !new_entry || self.bytes > budget || self.writes >= CACHE_RESCAN_WRITES {
            self.reconcile(directory, budget, Some(path));
        } else {
            self.directory_modified = directory_modified(directory);
        }
        Ok(())
    }
}

pub(crate) fn directory_modified(directory: &Path) -> Option<SystemTime> {
    fs::metadata(directory).ok()?.modified().ok()
}

pub(crate) fn evict(directory: &Path, budget: u64, protected: Option<&Path>) -> Option<u64> {
    let entries = fs::read_dir(directory).ok()?;
    let mut files = Vec::new();
    let mut total = 0u64;
    let mut complete = true;
    for entry in entries {
        let Ok(entry) = entry else {
            complete = false;
            continue;
        };
        if !owned_cache_name(&entry.file_name()) {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
            complete = false;
            continue;
        };
        if !metadata.file_type().is_file() {
            continue;
        }
        // A valid cache record must contain at least one RGBA pixel and fit the card size.
        // Remove impossible records before accounting: a recent oversized corrupt file must
        // never cause older, valid thumbnails to be evicted.
        if !(CACHE_HEADER as u64 + 4..=MAX_CACHE).contains(&metadata.len()) {
            let _ = fs::remove_file(entry.path());
            continue;
        }
        total = total.saturating_add(metadata.len());
        files.push((metadata.modified().ok(), entry.path(), metadata.len()));
    }
    if total > budget {
        files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        for (_, path, size) in files {
            if total <= budget {
                break;
            }
            if protected == Some(path.as_path()) {
                continue;
            }
            if fs::remove_file(path).is_ok() {
                total = total.saturating_sub(size);
            }
        }
    }
    complete.then_some(total)
}
