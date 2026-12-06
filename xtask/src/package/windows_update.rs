use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Result, Target, archive, checksum};

pub(crate) const FEED: &str = "windows-update.json";
const MAX_FEED_BYTES: u64 = 4096;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Feed {
    version: String,
    filename: String,
    sha256: String,
    size: u64,
}

pub(crate) fn archive_name(version: &str) -> String {
    format!(
        "{}{}",
        archive::stem(version, Target::Windows),
        Target::Windows.suffix()
    )
}

pub(super) fn write(directory: &Path, version: &str) -> Result<()> {
    let filename = archive_name(version);
    let (size, sha256) = checksum::digest_file(&directory.join(&filename))?;
    let feed = Feed {
        version: version.to_owned(),
        filename,
        sha256,
        size,
    };
    let bytes = serde_json::to_vec(&feed)?;
    File::create_new(directory.join(FEED))?.write_all(&bytes)?;
    Ok(())
}

pub(crate) struct VerifiedFeed {
    feed: Feed,
    digest: String,
}

pub(crate) fn read(directory: &Path, version: &str) -> Result<Option<VerifiedFeed>> {
    let filename = archive_name(version);
    let package = directory.join(&filename);
    let path = directory.join(FEED);
    let marker = archive::zip_has_windows_marker(&package, version)?;
    match fs::symlink_metadata(&path) {
        Ok(info) if info.is_file() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound && !marker => return Ok(None),
        _ => return Err(format!("expected a regular {FEED} for the Windows archive").into()),
    }
    if !marker {
        return Err(format!("{FEED} requires a managed Windows archive").into());
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_FEED_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FEED_BYTES {
        return Err(format!("{FEED} exceeds the feed size limit").into());
    }
    let feed: Feed = serde_json::from_slice(&bytes)?;
    if feed.version != version
        || feed.filename != filename
        || feed.size != fs::metadata(package)?.len()
    {
        return Err(format!("{FEED} does not match the Windows archive identity or size").into());
    }
    Ok(Some(VerifiedFeed {
        feed,
        digest: format!("sha256:{:x}", Sha256::digest(&bytes)),
    }))
}

impl VerifiedFeed {
    pub(crate) fn check_digests(&self, digests: &BTreeMap<String, String>) -> Result<()> {
        if digests.get(FEED) != Some(&self.digest)
            || digests.get(&self.feed.filename) != Some(&format!("sha256:{}", self.feed.sha256))
        {
            return Err(format!("{FEED} does not match the assembled SHA-256 digests").into());
        }
        Ok(())
    }
}
