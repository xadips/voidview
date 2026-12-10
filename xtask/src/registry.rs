//! Check locked crates against the current crates.io sparse index.
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use serde::Deserialize;

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
const INDEX: &str = "https://index.crates.io";
const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;
const WORKERS: usize = 8;

#[derive(Deserialize)]
struct Lockfile {
    package: Vec<LockedPackage>,
}

#[derive(Deserialize)]
struct LockedPackage {
    name: String,
    version: String,
    source: Option<String>,
}

#[derive(Deserialize)]
struct IndexEntry {
    name: String,
    vers: String,
    yanked: bool,
}

fn index_path(name: &str) -> Result<String, String> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(format!("invalid crates.io package name {name:?}"));
    }
    let name = name.to_ascii_lowercase();
    let path = match name.len() {
        1 => format!("1/{name}"),
        2 => format!("2/{name}"),
        3 => format!("3/{}/{name}", &name[..1]),
        _ => format!("{}/{}/{name}", &name[..2], &name[2..4]),
    };
    Ok(path)
}

fn locked_packages(text: &str) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let lock: Lockfile =
        toml::from_str(text).map_err(|error| format!("invalid Cargo.lock: {error}"))?;
    let mut packages: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for package in lock.package {
        if package.source.as_deref() == Some(CRATES_IO) {
            index_path(&package.name)?;
            semver::Version::parse(&package.version)
                .map_err(|error| format!("invalid version for {}: {error}", package.name))?;
            packages
                .entry(package.name)
                .or_default()
                .insert(package.version);
        }
    }
    if packages.is_empty() {
        return Err("Cargo.lock contains no crates.io packages".into());
    }
    Ok(packages)
}

fn check_index(
    name: &str,
    versions: &BTreeSet<String>,
    bytes: &[u8],
) -> Result<Vec<String>, String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|error| format!("{name}: invalid index UTF-8: {error}"))?;
    let mut found = BTreeMap::new();
    for line in text.lines() {
        let entry: IndexEntry = serde_json::from_str(line)
            .map_err(|error| format!("{name}: invalid index entry: {error}"))?;
        if entry.name != name {
            return Err(format!("{name}: index entry names a different package"));
        }
        if versions.contains(&entry.vers) && found.insert(entry.vers, entry.yanked).is_some() {
            return Err(format!("{name}: duplicate locked version in index"));
        }
    }
    let mut yanked = Vec::new();
    for version in versions {
        match found.get(version) {
            Some(true) => yanked.push(format!("{name} {version}")),
            Some(false) => {}
            None => {
                return Err(format!(
                    "{name} {version}: version missing from crates.io index"
                ));
            }
        }
    }
    Ok(yanked)
}

fn fetch(client: &reqwest::blocking::Client, name: &str) -> Result<Vec<u8>, String> {
    let url = format!("{INDEX}/{}", index_path(name)?);
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(200 * attempt));
        }
        let response = match client
            .get(&url)
            .header(reqwest::header::CACHE_CONTROL, "no-cache")
            .send()
        {
            Ok(response) => response,
            Err(_) if attempt < 2 => continue,
            Err(error) => return Err(format!("{name}: registry request failed: {error}")),
        };
        let status = response.status();
        if !status.is_success() {
            if attempt < 2 && (status.as_u16() == 429 || status.is_server_error()) {
                continue;
            }
            return Err(format!("{name}: registry returned HTTP {status}"));
        }
        match net::read_bounded(response, MAX_INDEX_BYTES) {
            Ok(Some(bytes)) => return Ok(bytes),
            Ok(None) => return Err(format!("{name}: index response exceeded size limit")),
            Err(_) if attempt < 2 => continue,
            Err(error) => return Err(format!("{name}: failed to read index response: {error}")),
        }
    }
    unreachable!("the final attempt always returns")
}

pub(super) fn check(root: &Path, log: &mut impl Write) -> io::Result<bool> {
    let result = (|| -> Result<Vec<String>, String> {
        let lock = std::fs::read_to_string(root.join("Cargo.lock"))
            .map_err(|error| format!("cannot read Cargo.lock: {error}"))?;
        let packages = locked_packages(&lock)?;
        let client = net::client_builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|error| format!("cannot build registry client: {error}"))?;
        let packages: Vec<_> = packages.into_iter().collect();
        let next = AtomicUsize::new(0);
        let failed = AtomicBool::new(false);
        let results = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..WORKERS {
                scope.spawn(|| {
                    while !failed.load(Ordering::Relaxed) {
                        let Some((name, versions)) =
                            packages.get(next.fetch_add(1, Ordering::Relaxed))
                        else {
                            break;
                        };
                        let result = fetch(&client, name)
                            .and_then(|bytes| check_index(name, versions, &bytes));
                        if result.is_err() {
                            failed.store(true, Ordering::Relaxed);
                        }
                        results.lock().expect("registry results lock").push(result);
                    }
                });
            }
        });
        let mut errors = Vec::new();
        for result in results.into_inner().expect("registry results lock") {
            match result {
                Ok(yanked) => {
                    errors.extend(yanked.into_iter().map(|item| format!("yanked: {item}")))
                }
                Err(error) => errors.push(error),
            }
        }
        errors.sort();
        Ok(errors)
    })();
    match result {
        Ok(errors) if errors.is_empty() => {
            writeln!(
                log,
                "Fresh crates.io index: all locked versions are available."
            )?;
            Ok(true)
        }
        Ok(errors) => {
            for error in errors {
                writeln!(log, "{error}")?;
            }
            Ok(false)
        }
        Err(error) => {
            writeln!(log, "{error}")?;
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_paths_follow_sparse_registry_layout() {
        assert_eq!(index_path("a").unwrap(), "1/a");
        assert_eq!(index_path("Ab").unwrap(), "2/ab");
        assert_eq!(index_path("abc").unwrap(), "3/a/abc");
        assert_eq!(index_path("serde_core").unwrap(), "se/rd/serde_core");
        assert!(index_path("../serde").is_err());
    }

    #[test]
    fn checks_exact_locked_versions_and_rejects_bad_data() {
        let versions = BTreeSet::from(["1.0.229".to_owned(), "1.0.230".to_owned()]);
        let body =
            b"{\"name\":\"serde\",\"vers\":\"1.0.229\",\"yanked\":true}\n{\"name\":\"serde\",\"vers\":\"1.0.230\",\"yanked\":false}\n";
        assert_eq!(
            check_index("serde", &versions, body).unwrap(),
            ["serde 1.0.229"]
        );
        assert!(
            check_index(
                "serde",
                &versions,
                b"{\"name\":\"serde\",\"vers\":\"1.0.230\",\"yanked\":false}\n"
            )
            .is_err()
        );
        assert!(check_index("serde", &versions, b"not json").is_err());
        assert!(
            check_index(
                "serde",
                &versions,
                b"{\"name\":\"other\",\"vers\":\"1.0.229\",\"yanked\":false}"
            )
            .is_err()
        );
    }
}
