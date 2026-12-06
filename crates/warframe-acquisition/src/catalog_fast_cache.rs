//! A disposable projection of the last verified item catalogue generation.
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};

use atomicwrites::{AtomicFile, OverwriteBehavior};
use sha2::{Digest, Sha256};

use crate::catalog::WfcdItem;

// Bump the magic whenever WfcdItem, WfcdComponent, or their interpretation changes.
const MAGIC: &[u8; 8] = b"VVCAT003";
const FILE_NAME: &str = "catalog-projection.bin";
const HEADER_LEN: usize = 8 + 32 + 8 + 8 + 32;
const MAX_PAYLOAD: usize = 64 * 1024 * 1024;

struct BoundedBuffer(Vec<u8>);

impl Write for BoundedBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_PAYLOAD.saturating_sub(self.0.len()) {
            return Err(io::Error::other("catalogue projection exceeds size limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn prepare(items: &[WfcdItem]) -> Option<Vec<u8>> {
    let mut buffer = BoundedBuffer(Vec::new());
    serde_json::to_writer(&mut buffer, items).ok()?;
    Some(buffer.0)
}

pub(super) fn store(directory: &Path, source: [u8; 32], fetched_unix: u64, payload: &[u8]) {
    if payload.len() > MAX_PAYLOAD {
        return;
    }
    let mut header = Vec::with_capacity(HEADER_LEN);
    header.extend_from_slice(MAGIC);
    header.extend_from_slice(&source);
    header.extend_from_slice(&fetched_unix.to_le_bytes());
    header.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    let mut hash = Sha256::new();
    hash.update(&header);
    hash.update(payload);
    header.extend_from_slice(&hash.finalize());
    let _ = AtomicFile::new(directory.join(FILE_NAME), OverwriteBehavior::AllowOverwrite).write(
        |file| {
            file.write_all(&header)?;
            file.write_all(payload)?;
            file.sync_all()
        },
    );
}

pub(super) fn load(directory: &Path, bytes_read: &mut usize) -> Option<(u64, Vec<WfcdItem>)> {
    let path = directory.join(FILE_NAME);
    if !fs::symlink_metadata(&path).ok()?.file_type().is_file() {
        return None;
    }
    let mut projection = File::open(path).ok()?;
    let metadata = projection.metadata().ok()?;
    if !metadata.is_file() || metadata.len() < HEADER_LEN as u64 {
        return None;
    }
    let mut header = [0; HEADER_LEN];
    projection.read_exact(&mut header).ok()?;
    let payload_len = usize::try_from(u64::from_le_bytes(header[48..56].try_into().ok()?)).ok()?;
    if &header[..8] != MAGIC
        || payload_len > MAX_PAYLOAD
        || metadata.len() != (HEADER_LEN + payload_len) as u64
    {
        return None;
    }

    let mut source = File::open(directory.join(crate::catalog_generation::FILE_NAME)).ok()?;
    if !source.metadata().ok()?.is_file() {
        return None;
    }
    let mut source_digest = Sha256::new();
    io::copy(
        &mut source,
        &mut crate::catalog_generation::DigestWriter(&mut source_digest),
    )
    .ok()?;
    if header[8..40] != source_digest.finalize().as_slice()[..] {
        return None;
    }
    let mut payload = Vec::with_capacity(payload_len);
    let read = projection
        .take((MAX_PAYLOAD + 1) as u64)
        .read_to_end(&mut payload);
    *bytes_read = payload.len();
    read.ok()?;
    if payload.len() != payload_len {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(&header[..56]);
    hash.update(&payload);
    if header[56..HEADER_LEN] != hash.finalize().as_slice()[..] {
        return None;
    }
    let fetched_unix = u64::from_le_bytes(header[40..48].try_into().ok()?);
    let items = serde_json::from_slice(&payload).ok()?;
    Some((fetched_unix, items))
}
