#![cfg(target_os = "linux")]
//! End-to-end check of the Linux in-app updater against real packaged builds.
//!
//! Both tests are ignored: they need two release archives built with
//! `VOIDVIEW_UPDATE_CHANNEL=archive` (the old one installed by its own `install-release.sh`), a
//! throwaway minisign key pair, and, for the HTTPS test, a feed served over TLS. Nothing here
//! reads the maintainer's signing key, and everything stays under the temporary HOME and XDG
//! directories the caller exports. A typical run, with the old build 9.0.0 and the new 9.0.1:
//!
//! 1. Build both archives with `cargo xtask package build` and `package archive` in a scratch
//!    checkout whose `packaging/keys/update-signing.pub` holds the throwaway public key.
//! 2. Install the old archive: `install-release.sh install --prefix $PREFIX --version 9.0.0`.
//! 3. Put the new archive, its `linux-update.json` and the `.minisig` that the throwaway key
//!    made over it (trusted comment `voidview linux-update 9.0.1 <archive name>`) into one
//!    directory and serve it with `tests/fixtures/linux-update-feed.py DIR CERT KEY PORT LOG`.
//! 4. Run with `SSL_CERT_FILE` set to the throwaway CA and the variables below:
//!
//! ```text
//! HOME=... XDG_DATA_HOME=... XDG_CONFIG_HOME=... SSL_CERT_FILE=ca.pem \
//! VOIDVIEW_TEST_LINUX_PREFIX=$PREFIX VOIDVIEW_TEST_LINUX_FEED=https://localhost:PORT/ \
//! VOIDVIEW_TEST_LINUX_PUBLIC_KEY=e2e.pub VOIDVIEW_TEST_LINUX_SECRET_KEY=e2e.key \
//! VOIDVIEW_TEST_LINUX_OLD_ARCHIVE=old.tar.gz VOIDVIEW_TEST_LINUX_NEW_ARCHIVE=new.tar.gz \
//! VOIDVIEW_TEST_LINUX_ROOT=/tmp/scratch \
//! cargo test --locked -p xtask --test linux_update_smoke -- --ignored --test-threads=1
//! ```
//!
//! `VOIDVIEW_TEST_LINUX_OLD`/`NEW` name the versions (default 9.0.0 and 9.0.1). The secret key
//! must be unencrypted. The rejection test serves the real artifacts from loopback HTTP servers
//! and re-signs or repacks them with the secret key.

#[path = "../../crates/ui/src/update/mod.rs"]
mod update;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use minisign::SecretKeyBox;
use minisign_verify::PublicKey;
use reqwest::Url;
use sha2::{Digest, Sha256};
use update::channel::Channel;
use update::feed::{DEFAULT_FEED, FALLBACK_FEED, feeds_with_fallback};
use update::linux::{AvailableUpdate, Installation, InstallerEnv, process_uid};
use update::{CheckError, LINUX, WINDOWS};

const TARGET: &str = "x86_64-unknown-linux-gnu";

fn var(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("set {name}; see the module documentation"))
}

fn path(name: &str) -> PathBuf {
    let path = PathBuf::from(var(name));
    assert!(path.is_absolute(), "{name} must be absolute");
    path
}

fn old_version() -> String {
    env::var("VOIDVIEW_TEST_LINUX_OLD").unwrap_or_else(|_| "9.0.0".into())
}

fn new_version() -> String {
    env::var("VOIDVIEW_TEST_LINUX_NEW").unwrap_or_else(|_| "9.0.1".into())
}

fn archive_name(version: &str) -> String {
    format!("voidview-{version}-{TARGET}.tar.gz")
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn secret_key() -> minisign::SecretKey {
    SecretKeyBox::from_string(&fs::read_to_string(path("VOIDVIEW_TEST_LINUX_SECRET_KEY")).unwrap())
        .unwrap()
        .into_unencrypted_secret_key()
        .unwrap()
}

fn sign(key: &minisign::SecretKey, data: &[u8], comment: &str) -> Vec<u8> {
    minisign::sign(None, key, data, Some(comment), None)
        .unwrap()
        .to_bytes()
}

fn manifest(version: &str, archive: &[u8]) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "version": version,
        "filename": archive_name(version),
        "sha256": sha256_hex(archive),
        "size": archive.len(),
    }))
    .unwrap()
}

fn comment(version: &str, filename: &str) -> String {
    LINUX.trusted_comment(version, filename)
}

fn current_environment() -> InstallerEnv {
    InstallerEnv::from_process().expect("absolute HOME")
}

fn managed(prefix: &Path, version: &str, env: InstallerEnv) -> Installation {
    Installation::at(
        &prefix.join("releases").join(version).join("bin/voidview"),
        version,
        process_uid().unwrap(),
        env,
    )
    .expect("a managed install")
}

fn staging_left(prefix: &Path) -> Vec<String> {
    fs::read_dir(prefix)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".voidview-update-"))
        .collect()
}

fn current(prefix: &Path) -> PathBuf {
    fs::read_link(prefix.join("current")).expect("current is a symlink")
}

#[test]
#[ignore = "requires real packaged builds, a TLS feed and a throwaway key; see the module docs"]
fn install_full_update_over_https_with_a_redirecting_feed() {
    let (old, new) = (old_version(), new_version());
    let prefix = path("VOIDVIEW_TEST_LINUX_PREFIX");
    let feed: Url = var("VOIDVIEW_TEST_LINUX_FEED").parse().unwrap();
    let key = PublicKey::from_file(path("VOIDVIEW_TEST_LINUX_PUBLIC_KEY")).unwrap();
    let env = current_environment();
    let install = managed(&prefix, &old, env.clone());
    assert_eq!(current(&prefix), Path::new("releases").join(&old));

    let update = AvailableUpdate::check_feeds(&[feed], &install, true, &[key])
        .unwrap_or_else(|error| panic!("check failed: {error:?}"))
        .expect("a newer release");
    assert_eq!(update.version(), new);
    update
        .install(&install, || Ok(()))
        .unwrap_or_else(|error| panic!("install failed: {error}"));

    assert_eq!(current(&prefix), Path::new("releases").join(&new));
    assert_eq!(
        fs::read_link(prefix.join("previous")).unwrap(),
        Path::new("releases").join(&old)
    );
    assert!(prefix.join("releases").join(&old).is_dir());
    assert_eq!(
        fs::read_to_string(prefix.join("releases").join(&new).join(".voidview-release")).unwrap(),
        format!("{new}\n")
    );
    let output = Command::new(prefix.join("current/bin/voidview"))
        .arg("--version")
        .env_clear()
        .env("HOME", &env.home)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let reported = String::from_utf8_lossy(&output.stdout);
    assert!(reported.contains(&new), "{reported}");
    assert!(
        staging_left(&prefix).is_empty(),
        "{:?}",
        staging_left(&prefix)
    );

    // The desktop entry keeps pointing at the stable `current` link and the icon resolves into
    // the new release.
    let data = env.data_home.clone().expect("XDG_DATA_HOME");
    let entry =
        fs::read_to_string(data.join("applications/io.github.xadips.voidview.desktop")).unwrap();
    assert!(
        entry.contains(&format!("{}/current/bin/voidview", prefix.display())),
        "{entry}"
    );
    let icon = data.join("icons/hicolor/scalable/apps/io.github.xadips.voidview.svg");
    assert!(
        fs::canonicalize(icon)
            .unwrap()
            .starts_with(prefix.join("releases").join(&new))
    );

    // The updated release is the one that would update next, and is current again.
    let again = managed(&prefix, &new, env);
    assert!(
        AvailableUpdate::check_feeds(
            &[var("VOIDVIEW_TEST_LINUX_FEED").parse().unwrap()],
            &again,
            true,
            &[PublicKey::from_file(path("VOIDVIEW_TEST_LINUX_PUBLIC_KEY")).unwrap()],
        )
        .unwrap()
        .is_none()
    );
}

/// A loopback HTTP server over fixed files that records the request paths.
struct Server {
    url: Url,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn start(files: BTreeMap<String, Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    continue;
                }
                while reader.read_line(&mut String::new()).unwrap_or(0) > 2 {}
                let name = line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .trim_start_matches('/')
                    .to_owned();
                seen.lock().unwrap().push(name.clone());
                let (status, body) = match files.get(&name) {
                    Some(body) => ("200 OK", body.as_slice()),
                    None => ("404 Not Found", &[][..]),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            }
        });
        Self {
            url: url.parse().unwrap(),
            requests,
        }
    }

    /// A feed that serves `archive` with `manifest` and `signature`.
    fn feed(archive: &[u8], version: &str, manifest: Vec<u8>, signature: Vec<u8>) -> Self {
        Self::start(BTreeMap::from([
            (LINUX.feed_file.to_owned(), manifest),
            (LINUX.signature_file.to_owned(), signature),
            (archive_name(version), archive.to_vec()),
        ]))
    }

    fn requested(&self, name: &str) -> bool {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .any(|path| path == name)
    }

    fn hits(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

struct Case {
    prefix: PathBuf,
    install: Installation,
}

/// A fresh install of the old release with the real installer script from its archive.
fn fresh_install(name: &str) -> Case {
    let root = path("VOIDVIEW_TEST_LINUX_ROOT").join(name);
    let _ = fs::remove_dir_all(&root);
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let env = InstallerEnv {
        home: home.clone(),
        data_home: Some(root.join("data")),
        config_home: Some(root.join("config")),
    };
    let source = root.join("source");
    let archive = fs::File::open(path("VOIDVIEW_TEST_LINUX_OLD_ARCHIVE")).unwrap();
    tar::Archive::new(flate2::read::GzDecoder::new(archive))
        .unpack(&source)
        .unwrap();
    let release = source.join(format!("voidview-{}-{TARGET}", old_version()));
    let prefix = root.join("prefix");
    let status = Command::new("/bin/sh")
        .arg(release.join("install-release.sh"))
        .args(["install", "--prefix"])
        .arg(&prefix)
        .args(["--version", &old_version()])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .current_dir(&release)
        .status()
        .unwrap();
    assert!(status.success(), "the old release did not install");
    let install = managed(&prefix, &old_version(), env);
    Case { prefix, install }
}

impl Case {
    /// The old release is still selected and no staging directory is left.
    fn assert_untouched(&self) {
        assert_eq!(
            current(&self.prefix),
            Path::new("releases").join(old_version())
        );
        assert!(!self.prefix.join("releases").join(new_version()).exists());
        assert!(
            staging_left(&self.prefix).is_empty(),
            "{:?}",
            staging_left(&self.prefix)
        );
    }

    fn check(
        &self,
        feeds: &[Url],
        https_only: bool,
    ) -> Result<Option<AvailableUpdate>, CheckError> {
        let key = PublicKey::from_file(path("VOIDVIEW_TEST_LINUX_PUBLIC_KEY")).unwrap();
        AvailableUpdate::check_feeds(feeds, &self.install, https_only, &[key])
    }

    fn install_from(&self, feeds: &[Url]) -> Result<(), String> {
        let update = self
            .check(feeds, false)
            .map_err(|error| format!("check: {error:?}"))?
            .ok_or("no update offered")?;
        update.install(&self.install, || Ok(()))
    }
}

/// A raw member: `name` is written unmodified so `..` and absolute names survive.
fn raw_member(builder: &mut tar::Builder<Vec<u8>>, name: &str, kind: tar::EntryType, link: &str) {
    let mut header = tar::Header::new_gnu();
    header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
    header.set_entry_type(kind);
    header.set_mode(0o644);
    header.set_size(0);
    if !link.is_empty() {
        header.set_link_name(link).unwrap();
    }
    header.set_cksum();
    builder.append(&header, std::io::empty()).unwrap();
}

/// Rewrites the archive: `edit` can replace a member's bytes, then `extra` appends members.
fn repack(
    archive: &[u8],
    edit: impl Fn(&str, Vec<u8>) -> Vec<u8>,
    extra: impl FnOnce(&mut tar::Builder<Vec<u8>>),
) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut input = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for entry in input.entries().unwrap() {
        let mut entry = entry.unwrap();
        let name = entry.path().unwrap().to_string_lossy().into_owned();
        let mut header = entry.header().clone();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).unwrap();
        let data = edit(&name, data);
        header.set_size(data.len() as u64);
        header.set_cksum();
        if let Some(link) = entry.link_name().unwrap() {
            let link = link.into_owned();
            builder.append_link(&mut header, &name, link).unwrap();
        } else {
            builder
                .append_data(&mut header, &name, data.as_slice())
                .unwrap();
        }
    }
    extra(&mut builder);
    let tar = builder.into_inner().unwrap();
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(&tar).unwrap();
    gzip.finish().unwrap()
}

fn signed_feed(archive: &[u8], version: &str, signer: &minisign::SecretKey) -> Server {
    let manifest = manifest(version, archive);
    let signature = sign(signer, &manifest, &comment(version, &archive_name(version)));
    Server::feed(archive, version, manifest, signature)
}

#[test]
#[ignore = "requires real packaged builds and a throwaway key; see the module docs"]
fn rejected_updates_leave_the_installed_release_untouched() {
    let (old, new) = (old_version(), new_version());
    let signer = secret_key();
    let stranger = minisign::KeyPair::generate_unencrypted_keypair()
        .unwrap()
        .sk;
    let old_archive = fs::read(path("VOIDVIEW_TEST_LINUX_OLD_ARCHIVE")).unwrap();
    let new_archive = fs::read(path("VOIDVIEW_TEST_LINUX_NEW_ARCHIVE")).unwrap();

    // The channel and feeds the build constants promise.
    assert_eq!(Channel::parse(Some("archive")), Channel::Archive);
    assert!(Channel::Archive.notice().is_none());
    assert_eq!(
        Channel::built(),
        Channel::parse(option_env!("VOIDVIEW_UPDATE_CHANNEL"))
    );
    assert!(!update::linux::previous_failure());
    let defaults = feeds_with_fallback(DEFAULT_FEED).unwrap();
    assert_eq!(defaults.len(), 2);
    assert_eq!(defaults[1].as_str(), FALLBACK_FEED);
    assert_ne!(LINUX.comment_prefix, WINDOWS.comment_prefix);

    // Control: the same artifacts, correctly signed, do install over plain loopback HTTP.
    let case = fresh_install("control");
    let good = signed_feed(&new_archive, &new, &signer);
    case.install_from(std::slice::from_ref(&good.url))
        .expect("control install");
    assert_eq!(current(&case.prefix), Path::new("releases").join(&new));
    assert!(staging_left(&case.prefix).is_empty());

    // (a) One flipped byte in the archive: the signed digest no longer matches.
    let case = fresh_install("flipped-byte");
    let mut flipped = new_archive.clone();
    let middle = flipped.len() / 2;
    flipped[middle] ^= 1;
    let manifest_bytes = manifest(&new, &new_archive);
    let signature = sign(
        &signer,
        &manifest_bytes,
        &comment(&new, &archive_name(&new)),
    );
    let server = Server::feed(&flipped, &new, manifest_bytes, signature);
    let error = case
        .install_from(std::slice::from_ref(&server.url))
        .unwrap_err();
    println!("(a) {error}");
    assert!(
        error.to_lowercase().contains("digest") || error.contains("sha"),
        "{error}"
    );
    case.assert_untouched();

    // (b) A manifest signed by another key is unverified and the archive is never requested.
    let case = fresh_install("other-key");
    let server = signed_feed(&new_archive, &new, &stranger);
    let error = case
        .check(std::slice::from_ref(&server.url), false)
        .err()
        .expect("rejected");
    println!("(b) {error:?}");
    assert!(matches!(error, CheckError::Unverified(_)), "{error:?}");
    assert!(
        !server.requested(&archive_name(&new)),
        "{:?}",
        server.requests
    );
    case.assert_untouched();

    // (c) A genuine signature whose trusted comment names another version or file.
    let case = fresh_install("other-comment");
    for (version, filename) in [
        ("9.9.9".to_owned(), archive_name(&new)),
        (new.clone(), archive_name("9.9.9")),
    ] {
        let manifest_bytes = manifest(&new, &new_archive);
        let signature = sign(&signer, &manifest_bytes, &comment(&version, &filename));
        let server = Server::feed(&new_archive, &new, manifest_bytes, signature);
        let error = case
            .check(std::slice::from_ref(&server.url), false)
            .err()
            .expect("rejected");
        println!("(c) {error:?}");
        assert!(matches!(error, CheckError::Unverified(_)), "{error:?}");
        assert!(!server.requested(&archive_name(&new)));
    }
    case.assert_untouched();

    // (d) A signed manifest for the installed version offers nothing.
    let case = fresh_install("downgrade");
    let server = signed_feed(&old_archive, &old, &signer);
    assert!(
        case.check(std::slice::from_ref(&server.url), false)
            .unwrap()
            .is_none()
    );
    assert!(!server.requested(&archive_name(&old)));
    case.assert_untouched();

    // (e) A correctly signed archive with a path-escaping or link member is refused.
    let root = format!("voidview-{new}-{TARGET}");
    let cases = [
        ("../escape".to_owned(), tar::EntryType::Regular, ""),
        ("/absolute".to_owned(), tar::EntryType::Regular, ""),
        ("voidview-outside".to_owned(), tar::EntryType::Regular, ""),
        (
            format!("{root}/bin/symlink"),
            tar::EntryType::Symlink,
            "/etc/passwd",
        ),
        (
            format!("{root}/bin/hardlink"),
            tar::EntryType::Link,
            "/etc/passwd",
        ),
    ];
    for (index, (name, kind, link)) in cases.into_iter().enumerate() {
        let case = fresh_install(&format!("member-{index}"));
        let evil = repack(
            &new_archive,
            |_, data| data,
            |builder| raw_member(builder, &name, kind, link),
        );
        let server = signed_feed(&evil, &new, &signer);
        let error = case
            .install_from(std::slice::from_ref(&server.url))
            .unwrap_err();
        println!("(e) {name} {kind:?}: {error}");
        case.assert_untouched();
        assert!(!case.prefix.parent().unwrap().join("escape").exists());
    }

    // (f) A re-signed release whose installer fails: reported, nothing selected.
    let case = fresh_install("installer-fails");
    let failing = repack(
        &new_archive,
        |name, data| {
            if name.ends_with("/install-release.sh") {
                b"#!/bin/sh\necho 'forced failure' >&2\nexit 1\n".to_vec()
            } else {
                data
            }
        },
        |_| {},
    );
    let server = signed_feed(&failing, &new, &signer);
    let error = case
        .install_from(std::slice::from_ref(&server.url))
        .unwrap_err();
    println!("(f) {error}");
    case.assert_untouched();

    // (g) A plain HTTP feed is refused when HTTPS is required, without a request.
    let case = fresh_install("plain-http");
    let server = signed_feed(&new_archive, &new, &signer);
    let error = case
        .check(std::slice::from_ref(&server.url), true)
        .err()
        .expect("refused");
    println!("(g) {error:?}");
    assert!(
        matches!(&error, CheckError::Failed(text) if text == "update feed must use HTTPS"),
        "{error:?}"
    );
    assert_eq!(server.hits(), 0);
    case.assert_untouched();

    // (h) A dead primary feed falls back to the next one.
    let case = fresh_install("fallback");
    let dead = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}/", listener.local_addr().unwrap())
            .parse::<Url>()
            .unwrap()
    };
    let fallback = signed_feed(&new_archive, &new, &signer);
    let update = case
        .check(&[dead, fallback.url.clone()], false)
        .unwrap()
        .expect("update through the fallback");
    assert_eq!(update.version(), new);
    assert!(fallback.requested(LINUX.feed_file));
    case.assert_untouched();

    // (i) A bad signature on the primary is final: the fallback is never contacted.
    let case = fresh_install("no-fallback");
    let bad = signed_feed(&new_archive, &new, &stranger);
    let fallback = signed_feed(&new_archive, &new, &signer);
    let error = case
        .check(&[bad.url.clone(), fallback.url.clone()], false)
        .err()
        .expect("rejected");
    println!("(i) {error:?}");
    assert!(matches!(error, CheckError::Unverified(_)), "{error:?}");
    assert_eq!(fallback.hits(), 0);
    case.assert_untouched();
}
