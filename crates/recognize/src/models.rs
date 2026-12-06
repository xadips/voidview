//! Pinned OCR model: where it comes from, what it must hash to, and the one function that
//! reads a model file safely.
//!
//! Models are not committed. `cargo xtask fetch-models` downloads each file from its pinned URL
//! into a cache directory and refuses a size or hash mismatch; engines load only from a directory
//! the caller names and re-verify every file at load.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::engine::OcrError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFile {
    pub name: &'static str,
    /// HTTPS only, and pinned to an immutable revision.
    pub url: &'static str,
    pub sha256: &'static str,
    /// Exact size: a larger or smaller file is rejected without being trusted.
    pub bytes: u64,
}

/// A model: the files an engine needs, in one directory named `dir_name` below the cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSet {
    pub id: &'static str,
    pub dir_name: &'static str,
    pub license: &'static str,
    pub files: &'static [ModelFile],
}

impl ModelSet {
    pub fn file(&self, name: &str) -> Option<&ModelFile> {
        self.files.iter().find(|file| file.name == name)
    }
}

/// PaddleOCR PP-OCRv6 tiny recognition model (Apache-2.0, 6 904-character dictionary), ONNX
/// export published by PaddlePaddle, at Hugging Face commit
/// `2612ab37152ae0a677521bae4e1e3d4fb4cf7c30`.
pub const PPOCR_V6_TINY: ModelSet = ModelSet {
    id: "ppocr-v6-tiny-rec",
    dir_name: "ppocr-v6-tiny",
    license: "Apache-2.0",
    files: &[
        ModelFile {
            name: PPOCR_ONNX_FILE,
            url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_tiny_rec_onnx/resolve/2612ab37152ae0a677521bae4e1e3d4fb4cf7c30/inference.onnx",
            sha256: "9ef676d6ed3c88256a2d92c640c44f25b0c40947e111b14b8be8f594091563e6",
            bytes: 4_462_639,
        },
        ModelFile {
            name: PPOCR_DICT_FILE,
            url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_tiny_rec_onnx/resolve/2612ab37152ae0a677521bae4e1e3d4fb4cf7c30/inference.yml",
            sha256: "66170210bad538e83fff3c4a3867e547d6bf20b50d64b20347c4b913f3034ea1",
            bytes: 55_571,
        },
    ],
};

pub const PPOCR_ONNX_FILE: &str = "inference.onnx";
pub const PPOCR_DICT_FILE: &str = "inference.yml";

/// Lowercase hex of `bytes`.
pub fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// Lowercase hex SHA-256.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

/// Read `dir/<file.name>` and return its bytes only if the directory and the file are not
/// writable by group or others (Unix; on Windows the install location's ACLs are the boundary),
/// the size equals the pin, and the SHA-256 equals the pin. The caller builds the engine from
/// these bytes, never from the path, so the file cannot change between check and use.
pub fn read_verified(dir: &Path, file: &ModelFile) -> Result<Vec<u8>, OcrError> {
    let dir = dir.canonicalize().map_err(|_| OcrError::ModelMissing)?;
    let dir_meta = std::fs::metadata(&dir).map_err(|_| OcrError::ModelMissing)?;
    if !dir_meta.is_dir() || writable_by_others(&dir_meta) {
        return Err(OcrError::ModelRejected);
    }
    let handle = File::open(dir.join(file.name)).map_err(|_| OcrError::ModelMissing)?;
    let meta = handle.metadata().map_err(|_| OcrError::ModelMissing)?;
    if !meta.is_file() || writable_by_others(&meta) || meta.len() != file.bytes {
        return Err(OcrError::ModelRejected);
    }
    let mut bytes = Vec::with_capacity(file.bytes as usize);
    handle
        .take(file.bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| OcrError::ModelMissing)?;
    if bytes.len() as u64 != file.bytes || sha256_hex(&bytes) != file.sha256 {
        return Err(OcrError::ModelRejected);
    }
    Ok(bytes)
}

#[cfg(unix)]
fn writable_by_others(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o022 != 0
}

#[cfg(not(unix))]
fn writable_by_others(_meta: &std::fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_are_well_formed() {
        for set in [&PPOCR_V6_TINY] {
            assert!(!set.files.is_empty());
            for file in set.files {
                assert_eq!(file.sha256.len(), 64, "{}", file.name);
                assert!(
                    file.sha256
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                    "{}",
                    file.name
                );
                assert!(file.url.starts_with("https://"), "{}", file.name);
                assert!(file.bytes > 0);
            }
        }
    }

    #[test]
    fn urls_are_pinned_to_a_commit() {
        for (set, commit) in [(&PPOCR_V6_TINY, "2612ab37152ae0a677521bae4e1e3d4fb4cf7c30")] {
            for file in set.files {
                assert!(
                    file.url.contains(&format!("/resolve/{commit}/")),
                    "{}",
                    file.url
                );
                assert!(file.url.ends_with(file.name));
            }
        }
    }

    #[test]
    fn every_ppocr_set_is_fetched_once_into_its_own_directory() {
        let sets = [&PPOCR_V6_TINY];
        for set in sets {
            assert!(set.file(PPOCR_ONNX_FILE).is_some() && set.file(PPOCR_DICT_FILE).is_some());
        }
        let mut dirs: Vec<&str> = sets.iter().map(|set| set.dir_name).collect();
        dirs.sort_unstable();
        dirs.dedup();
        assert_eq!(dirs.len(), sets.len());
    }

    #[test]
    fn sha256_matches_a_known_digest() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[cfg(unix)]
    fn pinned(bytes: &[u8]) -> ModelFile {
        ModelFile {
            name: "m.bin",
            url: "https://example.invalid/m.bin",
            sha256: Box::leak(sha256_hex(bytes).into_boxed_str()),
            bytes: bytes.len() as u64,
        }
    }

    #[cfg(unix)]
    fn private_dir() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        dir
    }

    #[test]
    #[cfg(unix)]
    fn a_matching_file_is_returned() {
        let dir = private_dir();
        std::fs::write(dir.path().join("m.bin"), b"model bytes").unwrap();
        let got = read_verified(dir.path(), &pinned(b"model bytes")).unwrap();
        assert_eq!(got, b"model bytes");
    }

    #[test]
    #[cfg(unix)]
    fn wrong_content_size_and_missing_files_are_rejected() {
        let dir = private_dir();
        let file = pinned(b"model bytes");
        assert_eq!(
            read_verified(dir.path(), &file).unwrap_err(),
            OcrError::ModelMissing
        );
        std::fs::write(dir.path().join("m.bin"), b"model byteZ").unwrap();
        assert_eq!(
            read_verified(dir.path(), &file).unwrap_err(),
            OcrError::ModelRejected
        );
        std::fs::write(dir.path().join("m.bin"), b"model bytes and more").unwrap();
        assert_eq!(
            read_verified(dir.path(), &file).unwrap_err(),
            OcrError::ModelRejected
        );
        assert_eq!(
            read_verified(&dir.path().join("nope"), &file).unwrap_err(),
            OcrError::ModelMissing
        );
    }

    #[test]
    #[cfg(unix)]
    fn group_or_world_writable_locations_are_rejected() {
        use std::os::unix::fs::PermissionsExt;
        let dir = private_dir();
        let path = dir.path().join("m.bin");
        std::fs::write(&path, b"model bytes").unwrap();
        let file = pinned(b"model bytes");
        for mode in [0o664, 0o646] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(
                read_verified(dir.path(), &file).unwrap_err(),
                OcrError::ModelRejected,
                "file mode {mode:o}"
            );
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        for mode in [0o775, 0o757] {
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(
                read_verified(dir.path(), &file).unwrap_err(),
                OcrError::ModelRejected,
                "dir mode {mode:o}"
            );
        }
    }
}
