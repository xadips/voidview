//! The per-platform update manifest (`windows-update.json`, `linux-update.json`) that the apps
//! fetch and verify: the version, archive name, SHA-256 and size of one release archive.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{Result, Target, archive, checksum};

const MAX_FEED_BYTES: u64 = 4096;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Feed {
    version: String,
    filename: String,
    sha256: String,
    size: u64,
}

pub(super) fn archive_name(version: &str, target: Target) -> String {
    format!("{}{}", archive::stem(version, target), target.suffix())
}

/// Writes `file` in `directory`, describing the platform archive that is already there.
pub(super) fn write(directory: &Path, file: &str, version: &str, target: Target) -> Result<()> {
    let filename = archive_name(version, target);
    let (size, sha256) = checksum::digest_file(&directory.join(&filename))?;
    let feed = Feed {
        version: version.to_owned(),
        filename,
        sha256,
        size,
    };
    let bytes = serde_json::to_vec(&feed)?;
    File::create_new(directory.join(file))?.write_all(&bytes)?;
    Ok(())
}

pub(crate) struct VerifiedFeed {
    name: &'static str,
    feed: Feed,
    digest: String,
}

/// Reads `directory/file` and checks that it describes the platform archive next to it.
pub(super) fn read(
    directory: &Path,
    name: &'static str,
    version: &str,
    target: Target,
) -> Result<VerifiedFeed> {
    let filename = archive_name(version, target);
    let package = directory.join(&filename);
    let path = directory.join(name);
    if !fs::symlink_metadata(&path).is_ok_and(|info| info.is_file()) {
        return Err(format!("expected a regular {name} for the {filename} archive").into());
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_FEED_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FEED_BYTES {
        return Err(format!("{name} exceeds the feed size limit").into());
    }
    let feed: Feed = serde_json::from_slice(&bytes)?;
    if feed.version != version
        || feed.filename != filename
        || feed.size != fs::metadata(package)?.len()
    {
        return Err(format!("{name} does not match the archive identity or size").into());
    }
    Ok(VerifiedFeed {
        name,
        feed,
        digest: format!("sha256:{}", recognize::models::sha256_hex(&bytes)),
    })
}

impl VerifiedFeed {
    pub(crate) fn check_digests(&self, digests: &BTreeMap<String, String>) -> Result<()> {
        let name = self.name;
        if digests.get(name) != Some(&self.digest)
            || digests.get(&self.feed.filename) != Some(&format!("sha256:{}", self.feed.sha256))
        {
            return Err(format!("{name} does not match the assembled SHA-256 digests").into());
        }
        Ok(())
    }
}
