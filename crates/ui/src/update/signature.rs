//! Minisign verification of the update manifests.
//!
//! Platform-neutral so the trust logic is tested on every host. The maintainer signs each
//! platform's manifest offline; the keys that may sign it are embedded at build time. The signed
//! comment starts with a per-platform prefix, so one platform's signature never authorizes another
//! platform's manifest.

use minisign_verify::{PublicKey, Signature};

pub(crate) const MAX_SIGNATURE_BYTES: u64 = 4 * 1024;
const MAX_KEYS: usize = 2;

/// Keys embedded from `packaging/keys/update-signing.pub` by `build.rs`, comma-separated.
/// Builds that include this file without the UI build script (the update smoke test) embed none.
const EMBEDDED_KEYS: &str = match option_env!("VOIDVIEW_UPDATE_SIGNING_KEYS") {
    Some(keys) => keys,
    None => "",
};

/// The embedded trust root. Unusable entries are dropped, so a broken key never verifies.
pub(crate) fn embedded_keys() -> Vec<PublicKey> {
    parse_keys(EMBEDDED_KEYS.split(','))
}

fn parse_keys<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<PublicKey> {
    lines
        .into_iter()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(|line| PublicKey::from_base64(line).ok())
        .take(MAX_KEYS)
        .collect()
}

/// The trusted comment the maintainer signs: it binds the manifest to one platform, version and
/// file, so an older signed manifest cannot be replayed as a newer release.
pub(crate) fn trusted_comment(prefix: &str, version: &str, filename: &str) -> String {
    format!("{prefix} {version} {filename}")
}

/// A manifest whose bytes carry a valid signature from an embedded key.
#[derive(Debug)]
pub(crate) struct Signed {
    comment: String,
}

impl Signed {
    /// Whether the signed comment names exactly this platform prefix, version and archive.
    pub(crate) fn is_for(&self, prefix: &str, version: &str, filename: &str) -> bool {
        self.comment == trusted_comment(prefix, version, filename)
    }
}

/// Verifies the exact manifest bytes against any one of `keys`. Legacy (non-prehashed)
/// signatures are refused.
pub(crate) fn verify_manifest(
    manifest: &[u8],
    signature: &[u8],
    keys: &[PublicKey],
) -> Result<Signed, String> {
    if keys.is_empty() {
        return Err("no update signing keys are embedded in this build".into());
    }
    if signature.len() as u64 > MAX_SIGNATURE_BYTES {
        return Err("update signature is too large".into());
    }
    let signature = std::str::from_utf8(signature)
        .ok()
        .and_then(|text| Signature::decode(text).ok())
        .ok_or("update signature is malformed")?;
    if keys
        .iter()
        .any(|key| key.verify(manifest, &signature, false).is_ok())
    {
        Ok(Signed {
            comment: signature.trusted_comment().to_owned(),
        })
    } else {
        Err("update signature does not match a trusted key".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minisign::KeyPair;

    const PREFIX: &str = "voidview windows-update";
    const VERSION: &str = "1.2.3";
    const FILENAME: &str = "voidview-1.2.3-x86_64-pc-windows-msvc.zip";
    const MANIFEST: &[u8] = br#"{"version":"1.2.3","filename":"f.zip","sha256":"0","size":1}"#;

    struct Signer {
        pair: KeyPair,
    }

    impl Signer {
        fn new() -> Self {
            Self {
                pair: KeyPair::generate_unencrypted_keypair().unwrap(),
            }
        }

        fn key(&self) -> PublicKey {
            PublicKey::from_base64(&self.pair.pk.to_base64()).unwrap()
        }

        fn sign(&self, data: &[u8], comment: &str) -> Vec<u8> {
            minisign::sign(
                Some(&self.pair.pk),
                &self.pair.sk,
                data,
                Some(comment),
                None,
            )
            .unwrap()
            .to_bytes()
        }
    }

    fn comment() -> String {
        trusted_comment(PREFIX, VERSION, FILENAME)
    }

    #[test]
    fn exact_signature_and_comment_are_accepted() {
        let signer = Signer::new();
        let signed = verify_manifest(
            MANIFEST,
            &signer.sign(MANIFEST, &comment()),
            &[signer.key()],
        )
        .unwrap();
        assert!(signed.is_for(PREFIX, VERSION, FILENAME));
    }

    #[test]
    fn tampered_manifest_is_rejected() {
        let signer = Signer::new();
        let signature = signer.sign(MANIFEST, &comment());
        for index in 0..MANIFEST.len() {
            let mut tampered = MANIFEST.to_vec();
            tampered[index] ^= 1;
            assert!(verify_manifest(&tampered, &signature, &[signer.key()]).is_err());
        }
        let mut longer = MANIFEST.to_vec();
        longer.push(b'\n');
        assert!(verify_manifest(&longer, &signature, &[signer.key()]).is_err());
    }

    #[test]
    fn tampered_trusted_comment_is_rejected() {
        let signer = Signer::new();
        let signature = String::from_utf8(signer.sign(MANIFEST, &comment())).unwrap();
        let forged = signature.replace("1.2.3", "9.9.9");
        assert_ne!(forged, signature);
        assert!(verify_manifest(MANIFEST, forged.as_bytes(), &[signer.key()]).is_err());
    }

    #[test]
    fn unknown_key_is_rejected() {
        let (signer, other) = (Signer::new(), Signer::new());
        let signature = signer.sign(MANIFEST, &comment());
        assert!(verify_manifest(MANIFEST, &signature, &[other.key()]).is_err());
    }

    #[test]
    fn either_rotation_key_is_accepted() {
        let (old, new) = (Signer::new(), Signer::new());
        let keys = [old.key(), new.key()];
        for signer in [&old, &new] {
            let signature = signer.sign(MANIFEST, &comment());
            assert!(verify_manifest(MANIFEST, &signature, &keys).is_ok());
        }
    }

    #[test]
    fn replayed_manifest_for_another_version_or_file_is_not_for_this_release() {
        let signer = Signer::new();
        let older = trusted_comment(PREFIX, "1.2.2", "voidview-1.2.2-x86_64-pc-windows-msvc.zip");
        let signed =
            verify_manifest(MANIFEST, &signer.sign(MANIFEST, &older), &[signer.key()]).unwrap();
        assert!(!signed.is_for(PREFIX, VERSION, FILENAME));
        let renamed = trusted_comment(PREFIX, VERSION, "other.zip");
        let signed =
            verify_manifest(MANIFEST, &signer.sign(MANIFEST, &renamed), &[signer.key()]).unwrap();
        assert!(!signed.is_for(PREFIX, VERSION, FILENAME));
        for other in [
            "voidview sha256sums 1.2.3",
            "",
            &format!("{} ", comment()),
            &format!(" {}", comment()),
        ] {
            let signed =
                verify_manifest(MANIFEST, &signer.sign(MANIFEST, other), &[signer.key()]).unwrap();
            assert!(!signed.is_for(PREFIX, VERSION, FILENAME), "{other:?}");
        }
    }

    #[test]
    fn missing_garbage_and_oversize_signatures_are_rejected() {
        let signer = Signer::new();
        let keys = [signer.key()];
        let good = signer.sign(MANIFEST, &comment());
        assert!(verify_manifest(MANIFEST, b"", &keys).is_err());
        assert!(verify_manifest(MANIFEST, b"not a signature", &keys).is_err());
        assert!(verify_manifest(MANIFEST, &[0xff, 0xfe, 0x00], &keys).is_err());
        assert!(verify_manifest(MANIFEST, &good[..good.len() / 2], &keys).is_err());
        let mut oversize = good.clone();
        oversize.extend(std::iter::repeat_n(b'\n', MAX_SIGNATURE_BYTES as usize));
        assert!(verify_manifest(MANIFEST, &oversize, &keys).is_err());
        assert!(verify_manifest(MANIFEST, &good, &keys).is_ok());
    }

    #[test]
    fn another_platforms_signature_does_not_authorize_this_manifest() {
        let signer = Signer::new();
        let linux = trusted_comment("voidview linux-update", VERSION, FILENAME);
        let signed =
            verify_manifest(MANIFEST, &signer.sign(MANIFEST, &linux), &[signer.key()]).unwrap();
        assert!(!signed.is_for(PREFIX, VERSION, FILENAME));
        assert!(signed.is_for("voidview linux-update", VERSION, FILENAME));
    }

    #[test]
    fn empty_key_list_rejects_everything() {
        let signer = Signer::new();
        let signature = signer.sign(MANIFEST, &comment());
        assert!(verify_manifest(MANIFEST, &signature, &[]).is_err());
    }

    #[test]
    fn key_parsing_drops_broken_entries_and_caps_the_list() {
        let keys: Vec<_> = (0..3).map(|_| Signer::new().pair.pk.to_base64()).collect();
        let lines = ["", "garbage", &keys[0], &keys[1], &keys[2]];
        assert_eq!(parse_keys(lines).len(), MAX_KEYS);
        assert!(parse_keys(["", "garbage"]).is_empty());
    }

    #[test]
    fn the_repository_key_file_is_embeddable() {
        // Empty until the maintainer generates the key; whatever is committed must still parse.
        let configured = EMBEDDED_KEYS
            .split(',')
            .filter(|key| !key.is_empty())
            .count();
        assert_eq!(embedded_keys().len(), configured);
    }
}
