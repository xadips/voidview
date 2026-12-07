use std::path::Path;

use super::update_feed::{self, VerifiedFeed};
use super::{Result, Target};

pub(crate) const FEED: &str = "linux-update.json";

pub(crate) fn archive_name(version: &str) -> String {
    update_feed::archive_name(version, Target::Linux)
}

pub(super) fn write(directory: &Path, version: &str) -> Result<()> {
    update_feed::write(directory, FEED, version, Target::Linux)
}

/// Every release archive of the Linux target carries the installer, so the manifest is required.
pub(crate) fn read(directory: &Path, version: &str) -> Result<VerifiedFeed> {
    update_feed::read(directory, FEED, version, Target::Linux)
}
