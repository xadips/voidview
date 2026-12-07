use std::fs;
use std::io;
use std::path::Path;

use super::update_feed::{self, VerifiedFeed};
use super::{Result, Target, archive};

pub(crate) const FEED: &str = "windows-update.json";

pub(crate) fn archive_name(version: &str) -> String {
    update_feed::archive_name(version, Target::Windows)
}

pub(super) fn write(directory: &Path, version: &str) -> Result<()> {
    update_feed::write(directory, FEED, version, Target::Windows)
}

/// The manifest of a managed Windows archive; `None` for an archive that has no marker and no
/// manifest. A manifest without a managed archive, or the reverse, is an error.
pub(crate) fn read(directory: &Path, version: &str) -> Result<Option<VerifiedFeed>> {
    let package = directory.join(archive_name(version));
    let marker = archive::zip_has_windows_marker(&package, version)?;
    match fs::symlink_metadata(directory.join(FEED)) {
        Ok(info) if info.is_file() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound && !marker => return Ok(None),
        _ => return Err(format!("expected a regular {FEED} for the Windows archive").into()),
    }
    if !marker {
        return Err(format!("{FEED} requires a managed Windows archive").into());
    }
    update_feed::read(directory, FEED, version, Target::Windows).map(Some)
}
