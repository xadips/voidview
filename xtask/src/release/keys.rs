//! The update trust root (`packaging/keys/update-signing.pub`) and minisign helpers shared by
//! `release keygen`, `release sign` and `release publish`.

use std::path::Path;

use minisign_verify::{PublicKey, Signature};
use semver::Version;

use super::{Result, git};
use crate::package::{linux_update, windows_update};

pub(super) const KEY_FILE: &str = "packaging/keys/update-signing.pub";
pub(super) const MAX_KEYS: usize = 2;
pub(super) const SUMS: &str = "SHA256SUMS";
pub(super) const SUMS_SIGNATURE: &str = "SHA256SUMS.minisig";
const MAX_SIGNATURE_BYTES: usize = 4096;

/// The keys that may sign a release, in file order.
pub(super) struct TrustRoot(Vec<PublicKey>);

impl TrustRoot {
    /// Reads one base64 key per line; blank lines, `#` comments and `untrusted comment:` lines
    /// are ignored. A malformed line, a duplicate or more than two keys is an error.
    pub(super) fn parse(text: &str) -> Result<Self> {
        let mut keys: Vec<PublicKey> = Vec::new();
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') || line.starts_with("untrusted comment:") {
                continue;
            }
            let key = PublicKey::from_base64(line)
                .map_err(|error| format!("{KEY_FILE} has an invalid key line: {error}"))?;
            if keys.contains(&key) {
                return Err(format!("{KEY_FILE} lists a key twice").into());
            }
            keys.push(key);
        }
        if keys.len() > MAX_KEYS {
            return Err(format!("{KEY_FILE} may list at most {MAX_KEYS} keys").into());
        }
        Ok(Self(keys))
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    /// The trust root committed at `commit`, which must hold at least one key.
    pub(super) fn at_commit(root: &Path, commit: &str) -> Result<Self> {
        let text = git(root, &["show", &format!("{commit}:{KEY_FILE}")])
            .map_err(|_| format!("{KEY_FILE} is missing at {commit}"))?;
        let keys = Self::parse(&text)?;
        if keys.0.is_empty() {
            return Err(format!(
                "{KEY_FILE} has no update signing key at {commit}; run `cargo xtask release keygen` and commit the public key"
            )
            .into());
        }
        Ok(keys)
    }

    pub(super) fn contains(&self, base64: &str) -> bool {
        PublicKey::from_base64(base64).is_ok_and(|key| self.0.contains(&key))
    }

    /// Accepts `signature` only for exactly `data`, a trusted key and the expected comment.
    pub(super) fn verify(&self, data: &[u8], signature: &[u8], comment: &str) -> Result<()> {
        if signature.len() > MAX_SIGNATURE_BYTES {
            return Err("signature is too large".into());
        }
        let signature = Signature::decode(std::str::from_utf8(signature)?)
            .map_err(|error| format!("malformed signature: {error}"))?;
        if !self
            .0
            .iter()
            .any(|key| key.verify(data, &signature, false).is_ok())
        {
            return Err("signature does not match a trusted key".into());
        }
        if signature.trusted_comment() != comment {
            return Err(format!(
                "signature trusted comment is {:?}, expected {comment:?}",
                signature.trusted_comment()
            )
            .into());
        }
        Ok(())
    }
}

/// One platform's update manifest, its detached signature and the signed comment prefix. The
/// prefixes differ so a signature for one platform never verifies for another.
pub(super) struct Feed {
    pub manifest: &'static str,
    pub signature: &'static str,
    prefix: &'static str,
    archive: fn(&str) -> String,
}

pub(super) const WINDOWS: Feed = Feed {
    manifest: "windows-update.json",
    signature: "windows-update.json.minisig",
    prefix: "voidview windows-update",
    archive: windows_update::archive_name,
};

pub(super) const LINUX: Feed = Feed {
    manifest: "linux-update.json",
    signature: "linux-update.json.minisig",
    prefix: "voidview linux-update",
    archive: linux_update::archive_name,
};

pub(super) const FEEDS: [&Feed; 2] = [&WINDOWS, &LINUX];

impl Feed {
    /// The platform archive the manifest must describe for `version`.
    pub(super) fn archive_name(&self, version: &Version) -> String {
        (self.archive)(&version.to_string())
    }

    pub(super) fn comment(&self, version: &Version, filename: &str) -> String {
        format!("{} {version} {filename}", self.prefix)
    }
}

pub(super) fn sums_comment(version: &Version) -> String {
    format!("voidview sha256sums {version}")
}
