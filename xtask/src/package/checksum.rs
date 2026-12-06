use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader};
use std::path::Path;

use sha2::{Digest, Sha256};

use super::Result;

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

pub(super) fn digest_file(path: &Path) -> Result<(u64, String)> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut digest = Sha256::new();
    let size = io::copy(&mut reader, &mut digest)?;
    Ok((size, format!("{:x}", digest.finalize())))
}
