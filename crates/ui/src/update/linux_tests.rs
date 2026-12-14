//! The Linux updater against a local HTTP feed, a throwaway signing key and the real
//! `install-release.sh`. Nothing touches the network, the user's profile or a running app.

use sha2::{Digest, Sha256};

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use flate2::{Compression, write::GzEncoder};
use minisign::KeyPair;
use tar::{EntryType, Header};

use super::*;
use crate::update::WINDOWS;
use crate::update::channel::DEVELOPMENT_NOTICE;

const SCRIPT: &[u8] = include_bytes!("../../../../packaging/linux/install-release.sh");
const ICON: &str = "share/icons/hicolor/scalable/apps/io.github.xadips.voidview.svg";
const OLD: &str = "0.1.0";
const NEW: &str = "0.2.0";

fn stem(version: &str) -> String {
    format!("voidview-{version}-{}", LINUX.target)
}

#[derive(Clone)]
struct Entry {
    name: String,
    kind: u8,
    mode: u32,
    data: Vec<u8>,
    link: String,
}

fn entry(name: &str, kind: u8, mode: u32, data: &[u8]) -> Entry {
    Entry {
        name: name.to_owned(),
        kind,
        mode,
        data: data.to_vec(),
        link: String::new(),
    }
}

/// The members of a release archive as the packaging produces them.
fn release_entries(version: &str) -> Vec<Entry> {
    let root = stem(version);
    let mut entries = vec![entry(&format!("{root}/"), b'5', 0o755, b"")];
    for directory in [
        "bin",
        "share",
        "share/icons",
        "share/icons/hicolor",
        "share/icons/hicolor/scalable",
        "share/icons/hicolor/scalable/apps",
    ] {
        entries.push(entry(&format!("{root}/{directory}/"), b'5', 0o755, b""));
    }
    entries.push(entry(
        &format!("{root}/install-release.sh"),
        b'0',
        0o755,
        SCRIPT,
    ));
    entries.push(entry(
        &format!("{root}/bin/voidview"),
        b'0',
        0o755,
        format!("#!/bin/sh\n# {version}\n").as_bytes(),
    ));
    entries.push(entry(&format!("{root}/{ICON}"), b'0', 0o644, b"<svg/>"));
    entries
}

/// Writes members like the packaging does (long names included). Names a well-behaved writer
/// refuses, such as `..` and absolute paths, are written into the header by hand.
fn tarball(entries: &[Entry]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for member in entries {
        let mut header = Header::new_gnu();
        header.set_entry_type(EntryType::new(member.kind));
        header.set_mode(member.mode);
        header.set_size(member.data.len() as u64);
        if !member.link.is_empty() {
            let name = &mut header.as_old_mut().linkname;
            name[..member.link.len()].copy_from_slice(member.link.as_bytes());
        }
        if builder
            .append_data(&mut header, &member.name, &member.data[..])
            .is_err()
        {
            let old = header.as_old_mut();
            old.name = [0; 100];
            old.name[..member.name.len()].copy_from_slice(member.name.as_bytes());
            header.set_cksum();
            builder.append(&header, &member.data[..]).unwrap();
        }
    }
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(&builder.into_inner().unwrap()).unwrap();
    encoder.finish().unwrap()
}

struct Signer(KeyPair);

impl Signer {
    fn new() -> Self {
        Self(KeyPair::generate_unencrypted_keypair().unwrap())
    }

    fn key(&self) -> PublicKey {
        PublicKey::from_base64(&self.0.pk.to_base64()).unwrap()
    }

    fn sign(&self, data: &[u8], comment: &str) -> Vec<u8> {
        minisign::sign(Some(&self.0.pk), &self.0.sk, data, Some(comment), None)
            .unwrap()
            .to_bytes()
    }
}

type Files = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

/// Serves `files` over plain HTTP on a loopback port until the test process ends.
fn serve(files: &Files) -> Url {
    serve_counted(files).0
}

/// A body of `REDIRECT <location>` is served as a 302; the counter sees every request.
fn serve_counted(files: &Files) -> (Url, Arc<std::sync::atomic::AtomicUsize>) {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let files = Arc::clone(files);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut line = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            reader.read_line(&mut line).unwrap();
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap() <= 2 {
                    break;
                }
            }
            counter.fetch_add(1, Ordering::Relaxed);
            let name = line
                .split_whitespace()
                .nth(1)
                .unwrap_or("/")
                .trim_start_matches('/');
            let body = files.lock().unwrap().get(name).cloned();
            let mut location = String::new();
            let (status, body) = match body {
                Some(body) if body.starts_with(b"REDIRECT ") => {
                    location = format!("Location: {}\r\n", String::from_utf8_lossy(&body[9..]));
                    ("302 Found", Vec::new())
                }
                Some(body) if body == b"ERROR" => ("500 Internal Server Error", Vec::new()),
                Some(body) => ("200 OK", body),
                None => ("404 Not Found", Vec::new()),
            };
            let head = format!(
                "HTTP/1.1 {status}\r\nConnection: close\r\n{location}Content-Length: {}\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    (url.parse().unwrap(), hits)
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Fixture {
    _directory: tempfile::TempDir,
    root: PathBuf,
    prefix: PathBuf,
    env: InstallerEnv,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        fs::create_dir(root.join("home")).unwrap();
        let env = InstallerEnv {
            home: root.join("home"),
            data_home: Some(root.join("data")),
            config_home: Some(root.join("config")),
        };
        Self {
            prefix: root.join("prefix"),
            root,
            env,
            _directory: directory,
        }
    }

    /// Installs `version` with the real installer script, like a user's first install.
    fn install(&self, version: &str) -> Installation {
        let source = self.root.join(format!("source-{version}"));
        let tarball = self.root.join(format!("{version}.tar.gz"));
        fs::write(&tarball, tarball_of(version)).unwrap();
        let extracted = archive::extract(&tarball, &source, &stem(version)).unwrap();
        run_installer(
            &Installation {
                exe: PathBuf::new(),
                prefix: self.prefix.clone(),
                version: Version::parse(version).unwrap(),
                uid: process_uid().unwrap(),
                env: self.env.clone(),
            },
            &extracted,
            version,
            None,
            &self.root.join(format!("{version}.log")),
            INSTALL_TIMEOUT,
        )
        .unwrap();
        self.managed(version)
    }

    fn exe(&self, version: &str) -> PathBuf {
        self.prefix
            .join("releases")
            .join(version)
            .join("bin/voidview")
    }

    fn managed(&self, version: &str) -> Installation {
        Installation::at(
            &self.exe(version),
            version,
            process_uid().unwrap(),
            self.env.clone(),
        )
        .unwrap()
    }

    fn link(&self, name: &str) -> Option<PathBuf> {
        fs::read_link(self.prefix.join(name)).ok()
    }

    fn staging_left(&self) -> bool {
        fs::read_dir(&self.prefix).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".voidview-update-")
        })
    }
}

fn tarball_of(version: &str) -> Vec<u8> {
    tarball(&release_entries(version))
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Signature {
    Valid,
    Missing,
    OtherKey,
    WindowsComment,
}

struct Attempt {
    version: &'static str,
    tarball: Vec<u8>,
    /// What the server sends for the archive when it differs from what was signed.
    served: Option<Vec<u8>>,
    signature: Signature,
}

impl Attempt {
    fn new(version: &'static str) -> Self {
        Self {
            version,
            tarball: tarball_of(version),
            served: None,
            signature: Signature::Valid,
        }
    }

    fn with(version: &'static str, entries: &[Entry]) -> Self {
        Self {
            tarball: tarball(entries),
            ..Self::new(version)
        }
    }
}

#[derive(Debug)]
enum Outcome {
    NoUpdate,
    Installed,
    Rejected(String),
}

/// Runs one update from a managed `OLD` install against a feed offering `attempt`.
fn run(fixture: &Fixture, attempt: Attempt, ready_called: &AtomicBool) -> Outcome {
    run_with_timeout(fixture, attempt, ready_called, INSTALL_TIMEOUT)
}

fn run_with_timeout(
    fixture: &Fixture,
    attempt: Attempt,
    ready_called: &AtomicBool,
    timeout: Duration,
) -> Outcome {
    let install = if fixture.prefix.join("current").exists() {
        fixture.managed(OLD)
    } else {
        fixture.install(OLD)
    };
    let signer = Signer::new();
    let name = format!("{}.tar.gz", stem(attempt.version));
    let manifest = serde_json::to_vec(&serde_json::json!({
        "version": attempt.version,
        "filename": name,
        "sha256": sha256_hex(&attempt.tarball),
        "size": attempt.tarball.len(),
    }))
    .unwrap();
    let mut files = BTreeMap::from([
        (LINUX.feed_file.to_owned(), manifest.clone()),
        (
            name,
            attempt.served.unwrap_or_else(|| attempt.tarball.clone()),
        ),
    ]);
    let comment = LINUX.trusted_comment(
        attempt.version,
        &format!("{}.tar.gz", stem(attempt.version)),
    );
    let signature = match attempt.signature {
        Signature::Valid => Some(signer.sign(&manifest, &comment)),
        Signature::Missing => None,
        Signature::OtherKey => Some(Signer::new().sign(&manifest, &comment)),
        Signature::WindowsComment => {
            let windows = WINDOWS.trusted_comment(
                attempt.version,
                &format!("{}.tar.gz", stem(attempt.version)),
            );
            Some(signer.sign(&manifest, &windows))
        }
    };
    if let Some(signature) = signature {
        files.insert(LINUX.signature_file.to_owned(), signature);
    }
    let server = serve(&Arc::new(Mutex::new(files)));
    let update = match AvailableUpdate::check_feeds(&[server], &install, false, &[signer.key()]) {
        Ok(Some(update)) => update,
        Ok(None) => return Outcome::NoUpdate,
        Err(error) => return Outcome::Rejected(format!("{error:?}")),
    };
    match update.install_with_timeout(
        &install,
        || {
            ready_called.store(true, Ordering::Relaxed);
            Ok(())
        },
        timeout,
    ) {
        Ok(()) => Outcome::Installed,
        Err(error) => Outcome::Rejected(error),
    }
}

fn rejected(outcome: Outcome) -> String {
    match outcome {
        Outcome::Rejected(reason) => reason,
        other => panic!("expected a rejection, got {other:?}"),
    }
}

/// The failure left the old release selected, installed nothing and cleaned up.
fn assert_untouched(fixture: &Fixture) {
    assert_eq!(
        fixture.link("current"),
        Some(Path::new("releases").join(OLD))
    );
    assert_eq!(fixture.link("previous"), None);
    assert!(!fixture.prefix.join("releases").join(NEW).exists());
    assert!(!fixture.staging_left());
}

#[test]
fn signed_update_installs_the_new_release_and_keeps_the_old_one() {
    let fixture = Fixture::new();
    let ready = AtomicBool::new(false);
    assert!(matches!(
        run(&fixture, Attempt::new(NEW), &ready),
        Outcome::Installed
    ));
    assert!(ready.load(Ordering::Relaxed));
    assert_eq!(
        fixture.link("current"),
        Some(Path::new("releases").join(NEW))
    );
    assert_eq!(
        fixture.link("previous"),
        Some(Path::new("releases").join(OLD))
    );
    let marker =
        fs::read_to_string(fixture.prefix.join("releases").join(NEW).join(MARKER)).unwrap();
    assert_eq!(marker, format!("{NEW}\n"));
    assert!(fixture.exe(NEW).is_file());
    assert!(fixture.exe(OLD).is_file());
    assert_eq!(
        fs::read_to_string(fixture.prefix.join("current/bin/voidview")).unwrap(),
        format!("#!/bin/sh\n# {NEW}\n")
    );
    assert!(!fixture.staging_left());
    // The new release is itself a managed install, so it can update again.
    fixture.managed(NEW);
}

#[test]
fn update_after_rollback_reinstalls_the_signed_release() {
    let fixture = Fixture::new();
    let ready = AtomicBool::new(false);
    assert!(matches!(
        run(&fixture, Attempt::new(NEW), &ready),
        Outcome::Installed
    ));
    let output = Command::new("/bin/sh")
        .arg(fixture.prefix.join("current/install-release.sh"))
        .args(["rollback", "--prefix"])
        .arg(&fixture.prefix)
        .env("HOME", &fixture.env.home)
        .env("XDG_DATA_HOME", fixture.env.data_home.as_ref().unwrap())
        .env("XDG_CONFIG_HOME", fixture.env.config_home.as_ref().unwrap())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(matches!(
        run(&fixture, Attempt::new(NEW), &ready),
        Outcome::Installed
    ));
    assert_eq!(
        fixture.link("current"),
        Some(Path::new("releases").join(NEW))
    );
    assert_eq!(
        fixture.link("previous"),
        Some(Path::new("releases").join(OLD))
    );
}

#[test]
fn tampered_archive_is_refused_before_anything_is_installed() {
    let fixture = Fixture::new();
    let ready = AtomicBool::new(false);
    let mut attempt = Attempt::new(NEW);
    let mut other = attempt.tarball.clone();
    *other.last_mut().unwrap() ^= 1;
    attempt.served = Some(other);
    assert!(rejected(run(&fixture, attempt, &ready)).contains("signed digest"));
    assert!(!ready.load(Ordering::Relaxed));
    assert_untouched(&fixture);
}

#[test]
fn oversize_or_short_download_is_refused() {
    for (extra, expect) in [(true, "exceeds"), (false, "signed digest")] {
        let fixture = Fixture::new();
        let ready = AtomicBool::new(false);
        let mut attempt = Attempt::new(NEW);
        let mut served = attempt.tarball.clone();
        if extra {
            served.extend_from_slice(b"extra");
        } else {
            served.pop();
        }
        attempt.served = Some(served);
        assert!(rejected(run(&fixture, attempt, &ready)).contains(expect));
        assert!(!ready.load(Ordering::Relaxed));
        assert_untouched(&fixture);
    }
}

#[test]
fn missing_or_foreign_signatures_are_unverified() {
    for signature in [
        Signature::Missing,
        Signature::OtherKey,
        Signature::WindowsComment,
    ] {
        let fixture = Fixture::new();
        let ready = AtomicBool::new(false);
        let mut attempt = Attempt::new(NEW);
        attempt.signature = signature;
        let reason = rejected(run(&fixture, attempt, &ready));
        assert!(reason.starts_with("Unverified"), "{signature:?}: {reason}");
        assert!(!ready.load(Ordering::Relaxed));
        assert_untouched(&fixture);
    }
}

#[test]
fn equal_and_older_versions_offer_nothing() {
    for version in [OLD, "0.0.9"] {
        let fixture = Fixture::new();
        let ready = AtomicBool::new(false);
        assert!(matches!(
            run(&fixture, Attempt::new(version), &ready),
            Outcome::NoUpdate
        ));
        assert!(!ready.load(Ordering::Relaxed));
    }
}

#[test]
fn unsafe_archives_are_refused_before_the_installer_runs() {
    let root = stem(NEW);
    let mut cases: Vec<(&str, Vec<Entry>)> = Vec::new();
    let extra = |entry: Entry| {
        let mut entries = release_entries(NEW);
        entries.push(entry);
        entries
    };
    let mut symlink = entry(&format!("{root}/bin/link"), b'2', 0o777, b"");
    symlink.link = "/etc/passwd".to_owned();
    cases.push(("symlink", extra(symlink)));
    let mut hardlink = entry(&format!("{root}/bin/hard"), b'1', 0o644, b"");
    hardlink.link = format!("{root}/bin/voidview");
    cases.push(("hardlink", extra(hardlink)));
    cases.push((
        "device",
        extra(entry(&format!("{root}/bin/dev"), b'3', 0o644, b"")),
    ));
    cases.push((
        "parent directory",
        extra(entry(&format!("{root}/../escape"), b'0', 0o644, b"x")),
    ));
    cases.push(("absolute", extra(entry("/tmp/escape", b'0', 0o644, b"x"))));
    cases.push((
        "second top-level directory",
        extra(entry("other/file", b'0', 0o644, b"x")),
    ));
    cases.push((
        "setuid",
        extra(entry(&format!("{root}/bin/setuid"), b'0', 0o4755, b"x")),
    ));
    cases.push((
        "setgid directory",
        extra(entry(&format!("{root}/bin/setgid/"), b'5', 0o2755, b"")),
    ));
    cases.push((
        "world-writable",
        extra(entry(&format!("{root}/bin/open"), b'0', 0o666, b"x")),
    ));
    cases.push((
        "duplicate",
        extra(entry(&format!("{root}/bin/voidview"), b'0', 0o755, b"y")),
    ));
    cases.push((
        "orphan member",
        extra(entry(&format!("{root}/missing/file"), b'0', 0o644, b"x")),
    ));
    cases.push(("top-level file", extra(entry(&root, b'0', 0o644, b"x"))));
    cases.push((
        "no installer",
        release_entries(NEW)
            .into_iter()
            .filter(|member| !member.name.ends_with("install-release.sh"))
            .collect(),
    ));
    for (label, entries) in cases {
        let fixture = Fixture::new();
        let ready = AtomicBool::new(false);
        let reason = rejected(run(&fixture, Attempt::with(NEW, &entries), &ready));
        assert!(
            reason.contains("unsafe update archive"),
            "{label}: {reason}"
        );
        assert!(!ready.load(Ordering::Relaxed), "{label}");
        assert_untouched(&fixture);
        assert!(!fixture.root.join("escape").exists(), "{label}");
    }
}

#[test]
fn installer_failure_leaves_the_current_release_selected() {
    let fixture = Fixture::new();
    let ready = AtomicBool::new(false);
    let root = stem(NEW);
    let entries: Vec<_> = release_entries(NEW)
        .into_iter()
        .map(|mut member| {
            if member.name == format!("{root}/install-release.sh") {
                member.data = b"#!/bin/sh\necho no >&2\nexit 3\n".to_vec();
            }
            member
        })
        .collect();
    let reason = rejected(run(&fixture, Attempt::with(NEW, &entries), &ready));
    assert!(reason.contains("installer failed"), "{reason}");
    assert!(reason.contains("exit status: 3"), "{reason}");
    assert!(reason.ends_with("no"), "{reason}");
    assert!(ready.load(Ordering::Relaxed));
    assert_untouched(&fixture);
}

#[test]
fn installer_that_does_not_select_the_release_is_an_error() {
    let fixture = Fixture::new();
    let ready = AtomicBool::new(false);
    let root = stem(NEW);
    let entries: Vec<_> = release_entries(NEW)
        .into_iter()
        .map(|mut member| {
            if member.name == format!("{root}/install-release.sh") {
                member.data = b"#!/bin/sh\nexit 0\n".to_vec();
            }
            member
        })
        .collect();
    let reason = rejected(run(&fixture, Attempt::with(NEW, &entries), &ready));
    assert!(reason.contains("did not select"), "{reason}");
    assert_untouched(&fixture);
}

#[test]
fn timeout_after_activation_keeps_the_committed_release() {
    let fixture = Fixture::new();
    let ready = AtomicBool::new(false);
    let script = format!(
        "#!/bin/sh\nmkdir -p '{0}/releases/{1}/bin'\ncp bin/voidview '{0}/releases/{1}/bin/voidview'\nprintf '%s\\n' '{1}' > '{0}/releases/{1}/.voidview-release'\nln -s 'releases/{1}' '{0}/next'\nmv -Tf '{0}/next' '{0}/current'\nsleep 10\n",
        fixture.prefix.display(),
        NEW
    );
    let root = stem(NEW);
    let entries: Vec<_> = release_entries(NEW)
        .into_iter()
        .map(|mut member| {
            if member.name == format!("{root}/install-release.sh") {
                member.data = script.clone().into_bytes();
            }
            member
        })
        .collect();
    assert!(matches!(
        run_with_timeout(
            &fixture,
            Attempt::with(NEW, &entries),
            &ready,
            Duration::from_secs(1)
        ),
        Outcome::Installed
    ));
    assert!(ready.load(Ordering::Relaxed));
    assert_eq!(
        fixture.link("current"),
        Some(Path::new("releases").join(NEW))
    );
}

#[test]
fn installer_timeout_terminates_children_and_runs_cleanup() {
    let fixture = Fixture::new();
    let install = fixture.install(OLD);
    let source = fixture.root.join("timeout-source");
    fs::create_dir(&source).unwrap();
    let temporary = fixture.root.join("installer-partial");
    let leaked = fixture.root.join("late-child");
    let script = format!(
        "#!/bin/sh\ntouch '{}'\ntrap 'rm -f {}; exit 143' TERM\n(sleep 2; touch '{}') &\nwait\n",
        temporary.display(),
        temporary.display(),
        leaked.display()
    );
    fs::write(source.join(INSTALLER), script).unwrap();
    let error = run_installer(
        &install,
        &source,
        NEW,
        Some(&install.version),
        &fixture.root.join("timeout.log"),
        Duration::from_secs(1),
    )
    .unwrap_err();
    assert!(error.contains("timed out"), "{error}");
    assert!(!temporary.exists());
    std::thread::sleep(Duration::from_secs(2));
    assert!(!leaked.exists());
    assert_eq!(
        fixture.link("current"),
        Some(Path::new("releases").join(OLD))
    );
}

#[test]
fn installer_sees_only_a_minimal_environment() {
    let fixture = Fixture::new();
    let ready = AtomicBool::new(false);
    let root = stem(NEW);
    let probe = fixture.root.join("environment");
    let script = format!("#!/bin/sh\nenv | sort > '{}'\nexit 3\n", probe.display());
    let entries: Vec<_> = release_entries(NEW)
        .into_iter()
        .map(|mut member| {
            if member.name == format!("{root}/install-release.sh") {
                member.data = script.clone().into_bytes();
            }
            member
        })
        .collect();
    rejected(run(&fixture, Attempt::with(NEW, &entries), &ready));
    let seen = fs::read_to_string(probe).unwrap();
    let names: Vec<_> = seen
        .lines()
        .filter_map(|line| line.split('=').next())
        .filter(|name| !matches!(*name, "PWD" | "SHLVL" | "_" | "OLDPWD"))
        .collect();
    assert_eq!(names, ["HOME", "PATH", "XDG_CONFIG_HOME", "XDG_DATA_HOME"]);
    assert!(seen.contains("PATH=/usr/bin:/bin\n"));
}

#[test]
fn staging_directory_is_private() {
    let fixture = Fixture::new();
    let install = fixture.install(OLD);
    let staging = staging_dir(&install.prefix).unwrap();
    assert_eq!(
        fs::metadata(staging.path()).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn only_a_managed_archive_install_updates() {
    let uid = process_uid().unwrap();
    let fixture = Fixture::new();
    fixture.install(OLD);
    let exe = fixture.exe(OLD);
    let resolve = |channel, exe: &Path, version: &str, uid| {
        resolve(channel, exe, version, uid, fixture.env.clone()).map(|_| ())
    };
    assert_eq!(resolve(Channel::Archive, &exe, OLD, uid), Ok(()));
    for (channel, message) in [
        (Channel::Package, "Updates come from your package manager."),
        (Channel::Flatpak, "Updates come from Flatpak."),
        (Channel::Development, DEVELOPMENT_NOTICE),
    ] {
        assert_eq!(resolve(channel, &exe, OLD, uid), Err(message));
    }
    // A distro package ignores a managed layout: the channel decides first.
    assert!(resolve(Channel::Package, &exe, OLD, uid).is_err());
    let unmanaged = Err(UNMANAGED_NOTICE);
    // Wrong path, foreign owner, version that is not the marker's, pre-release.
    let stray = fixture.root.join("voidview");
    fs::write(&stray, "").unwrap();
    assert_eq!(resolve(Channel::Archive, &stray, OLD, uid), unmanaged);
    assert_eq!(resolve(Channel::Archive, &exe, OLD, uid + 1), unmanaged);
    assert_eq!(resolve(Channel::Archive, &exe, "0.1.1", uid), unmanaged);
    assert_eq!(
        resolve(Channel::Archive, &exe, "0.1.0-beta.1", uid),
        unmanaged
    );
    assert_eq!(
        resolve(Channel::Archive, Path::new("voidview"), OLD, uid),
        unmanaged
    );
}

#[test]
fn symlinks_and_loose_permissions_disable_updates() {
    let uid = process_uid().unwrap();
    let fixture = Fixture::new();
    fixture.install(OLD);
    let managed = |exe: &Path| Installation::at(exe, OLD, uid, fixture.env.clone()).map(|_| ());
    assert!(managed(&fixture.exe(OLD)).is_ok());

    let linked = fixture.root.join("linked-prefix");
    std::os::unix::fs::symlink(&fixture.prefix, &linked).unwrap();
    assert!(managed(&linked.join("releases").join(OLD).join("bin/voidview")).is_err());

    let release = fixture.prefix.join("releases").join(OLD);
    let moved = fixture.root.join("moved");
    fs::rename(release.join("bin"), &moved).unwrap();
    std::os::unix::fs::symlink(&moved, release.join("bin")).unwrap();
    assert!(managed(&fixture.exe(OLD)).is_err());
    fs::remove_file(release.join("bin")).unwrap();
    fs::rename(&moved, release.join("bin")).unwrap();
    assert!(managed(&fixture.exe(OLD)).is_ok());

    let other = fixture.root.join("other");
    fs::create_dir(&other).unwrap();
    fs::remove_file(fixture.prefix.join("current")).unwrap();
    std::os::unix::fs::symlink(&other, fixture.prefix.join("current")).unwrap();
    assert!(managed(&fixture.exe(OLD)).is_err());
    fs::remove_file(fixture.prefix.join("current")).unwrap();
    assert!(managed(&fixture.exe(OLD)).is_err());
    std::os::unix::fs::symlink(
        Path::new("releases").join(OLD),
        fixture.prefix.join("current"),
    )
    .unwrap();
    assert!(managed(&fixture.exe(OLD)).is_ok());

    for path in [fixture.prefix.clone(), fixture.prefix.join("releases")] {
        let original = fs::metadata(&path).unwrap().permissions();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o775)).unwrap();
        assert!(managed(&fixture.exe(OLD)).is_err());
        fs::set_permissions(&path, original).unwrap();
    }
    fs::write(release.join(MARKER), "0.1.1\n").unwrap();
    assert!(managed(&fixture.exe(OLD)).is_err());
}

#[path = "redirect_tests.rs"]
mod redirect;

#[path = "recovery_tests.rs"]
mod recovery;
