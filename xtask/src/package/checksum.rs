use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader};
use std::path::Path;

use sha2::{Digest, Sha256};

use super::Result;

pub(crate) fn installer_name(version: &str) -> String {
    format!("voidview-{version}-windows-x64-setup.exe")
}

pub(crate) fn windows_portable_name(version: &str) -> String {
    format!("voidview-{version}-windows-x64-portable.zip")
}

pub(crate) fn linux_download_name(version: &str) -> String {
    format!("voidview-{version}-linux-x64.tar.gz")
}

pub(crate) fn check_aliases(digests: &BTreeMap<String, String>, version: &str) -> Result<()> {
    let pairs = [
        (
            windows_portable_name(version),
            format!("voidview-{version}-x86_64-pc-windows-msvc.zip"),
        ),
        (
            linux_download_name(version),
            format!("voidview-{version}-x86_64-unknown-linux-gnu.tar.gz"),
        ),
    ];
    for (alias, original) in pairs {
        if digests.get(&alias).is_none() || digests.get(&alias) != digests.get(&original) {
            return Err(format!("{alias} does not match {original}").into());
        }
    }
    Ok(())
}

pub(crate) fn manifest(
    directory: &Path,
    names: &[String],
) -> Result<(String, BTreeMap<String, String>)> {
    let mut names = names.to_vec();
    names.sort();
    let mut sums = String::new();
    let mut digests = BTreeMap::new();
    for name in names {
        let (_, digest) = digest_file(&directory.join(&name))?;
        sums.push_str(&format!("{digest}  {name}\n"));
        digests.insert(name, format!("sha256:{digest}"));
    }
    Ok((sums, digests))
}

pub(crate) fn digest_file(path: &Path) -> Result<(u64, String)> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut digest = Sha256::new();
    let size = io::copy(&mut reader, &mut DigestWriter(&mut digest))?;
    Ok((size, recognize::models::hex_lower(&digest.finalize())))
}

/// `io::Write` adapter feeding a SHA-256 hasher (sha2 0.11 no longer implements `Write`).
struct DigestWriter<'a>(&'a mut Sha256);

impl io::Write for DigestWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
