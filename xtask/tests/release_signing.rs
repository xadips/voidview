#![cfg(unix)]

#[path = "support/repo.rs"]
mod repo;
#[path = "support/signing.rs"]
mod signing;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Mutex, OnceLock};

use minisign::{KeyPair, SecretKey};
use minisign_verify::{PublicKey, Signature};
use recognize::models::sha256_hex;
use repo::{Repo, ok};
use serde_json::{Value, json};

const VERSION: &str = "0.1.0";
const PASSWORD: &str = "fixture password";
const MOCK: &str = r#"#!/bin/sh
set -eu
printf '%s\0' "$@" > "$MOCK_GH_DIR/args"
if ! "$MOCK_GH_TEST" --exact fake_gh > "$MOCK_GH_DIR/test.log" 2>&1; then
    cat "$MOCK_GH_DIR/test.log" >&2
    exit 1
fi
cat "$MOCK_GH_DIR/stdout"
"#;

/// A fake `secret-tool` for `VOIDVIEW_SECRET_TOOL`. It records argv and the stdin of `store`
/// in `$FAKE_KEYRING_DIR`, and serves `lookup` from the `keyring` file there.
const SECRET_TOOL: &str = r#"#!/bin/sh
d="$FAKE_KEYRING_DIR"
printf '%s\n' "$*" >> "$d/secret-tool.argv"
case "$1" in
    lookup) test -f "$d/keyring" && cat "$d/keyring" || exit 1 ;;
    store) test ! -e "$d/store-fails" || exit 1; cat > "$d/keyring" ;;
    *) exit 2 ;;
esac
"#;

fn fake_secret_tool(dir: &Path) -> PathBuf {
    let path = dir.join("secret-tool");
    fs::write(&path, SECRET_TOOL).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// One password-protected key for the whole run: minisign's key derivation is deliberately slow
/// and memory-hungry, so tests share it and serialize the commands that unlock it.
struct TestKey {
    public: String,
    secret_box: Vec<u8>,
    secret: SecretKey,
}

fn test_key() -> &'static TestKey {
    static KEY: OnceLock<TestKey> = OnceLock::new();
    KEY.get_or_init(|| {
        let pair = KeyPair::generate_encrypted_keypair(Some(PASSWORD.into())).unwrap();
        TestKey {
            public: pair.pk.to_base64(),
            secret_box: pair.sk.to_box(None).unwrap().to_bytes(),
            secret: SecretKey::from_box(pair.sk.to_box(None).unwrap(), Some(PASSWORD.into()))
                .unwrap(),
        }
    })
}

fn unlock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn manifest_comment(version: &str) -> String {
    format!("voidview windows-update {version} {}", zip_name(version))
}

fn linux_comment(version: &str) -> String {
    format!("voidview linux-update {version} {}", linux_name(version))
}

fn linux_name(version: &str) -> String {
    format!("voidview-{version}-x86_64-unknown-linux-gnu.tar.gz")
}

fn zip_name(version: &str) -> String {
    format!("voidview-{version}-x86_64-pc-windows-msvc.zip")
}

struct Release {
    repo: Repo,
    bin: PathBuf,
    secret: PathBuf,
    tag: String,
    version: String,
    manifest: Vec<u8>,
    linux_manifest: Vec<u8>,
    sums: Vec<u8>,
}

impl Release {
    fn new() -> Self {
        Self::build(VERSION, Some(&test_key().public))
    }

    fn build(version: &str, keys: Option<&str>) -> Self {
        Self::build_with(version, keys, [], [])
    }

    /// `commit_flags` and `tag_flags` are extra `git -c` settings, for example an unsigned commit.
    fn build_with<const C: usize, const T: usize>(
        version: &str,
        keys: Option<&str>,
        commit_flags: [&str; C],
        tag_flags: [&str; T],
    ) -> Self {
        let repo = Repo::new();
        repo.enable_signing();
        fs::write(
            repo.path.join("Cargo.toml"),
            format!("[workspace.package]\nversion = \"{version}\"\n"),
        )
        .unwrap();
        let key_dir = repo.path.join("packaging/keys");
        fs::create_dir_all(&key_dir).unwrap();
        let mut pub_file = String::from("# fixture keys\nuntrusted comment: fixture\n");
        pub_file.extend(keys.map(|key| format!("{key}\n")));
        fs::write(key_dir.join("update-signing.pub"), pub_file).unwrap();
        repo.git(["add", "."]);
        let flags = |flags: &[&str]| -> Vec<String> {
            flags
                .iter()
                .flat_map(|flag| ["-c".to_owned(), (*flag).to_owned()])
                .collect()
        };
        repo.git(flags(&commit_flags).into_iter().chain([
            "commit".into(),
            "-qm".into(),
            "fixture".into(),
        ]));
        // Preflight also wants the commit on published main.
        let origin = repo.temp.path().join("origin.git");
        ok(repo
            .command("git", repo.temp.path())
            .args(["init", "-q", "--bare", "-b", "main"])
            .arg(&origin)
            .output()
            .unwrap());
        repo.git([
            "remote".as_ref(),
            "add".as_ref(),
            "origin".as_ref(),
            origin.as_os_str(),
        ]);
        repo.git(["push", "-q", "origin", "main"]);
        let tag = format!("v{version}");
        repo.git(flags(&tag_flags).into_iter().chain([
            "tag".into(),
            "-a".into(),
            tag.clone(),
            "-m".into(),
            "fixture".into(),
        ]));
        let archive = format!("archive {version}");
        let others = [
            (format!("voidview-{version}-source.tar.gz"), "source"),
            (linux_name(version), "linux"),
            (format!("voidview-{version}-windows-x64-setup.exe"), "setup"),
            (
                format!("voidview-{version}-windows-x64-portable.zip"),
                archive.as_str(),
            ),
            (format!("voidview-{version}-linux-x64.tar.gz"), "linux"),
        ];
        let manifest = serde_json::to_vec(&json!({
            "version": version, "filename": zip_name(version),
            "sha256": sha256_hex(archive.as_bytes()), "size": archive.len(),
        }))
        .unwrap();
        let linux_manifest = serde_json::to_vec(&json!({
            "version": version, "filename": linux_name(version),
            "sha256": sha256_hex(b"linux"), "size": 5,
        }))
        .unwrap();
        let mut lines = vec![
            (zip_name(version), sha256_hex(archive.as_bytes())),
            ("windows-update.json".to_owned(), sha256_hex(&manifest)),
            ("linux-update.json".to_owned(), sha256_hex(&linux_manifest)),
        ];
        lines.extend(
            others
                .iter()
                .map(|(name, body)| (name.clone(), sha256_hex(body.as_bytes()))),
        );
        lines.sort();
        let sums = lines
            .iter()
            .map(|(name, hash)| format!("{hash}  {name}\n"))
            .collect::<String>()
            .into_bytes();
        let annotation = repo.git(["rev-parse", &tag]);

        let bin = repo.temp.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let fake = bin.join("gh");
        fs::write(&fake, MOCK).unwrap();
        fs::set_permissions(fake, fs::Permissions::from_mode(0o755)).unwrap();
        let secret = repo.temp.path().join("config/update-signing.key");
        fs::create_dir_all(secret.parent().unwrap()).unwrap();
        fs::write(&secret, &test_key().secret_box).unwrap();
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();

        let release = Self {
            repo,
            bin,
            secret,
            tag,
            version: version.to_owned(),
            manifest,
            linux_manifest,
            sums,
        };
        fs::create_dir(release.dir().join("blobs")).unwrap();
        release.write(&json!({
            "releases": [{"id": 1, "tag_name": release.tag, "draft": true,
                          "target_commitish": "main", "html_url": "fixture draft"}],
            "assets": [],
            "tag_ref": {"ref": format!("refs/tags/{}", release.tag),
                        "object": {"type": "tag", "sha": annotation}},
        }));
        release.put("windows-update.json", &release.manifest);
        release.put("SHA256SUMS", &release.sums);
        release.put("linux-update.json", &release.linux_manifest);
        release.put(&zip_name(version), archive.as_bytes());
        for (name, body) in &others {
            release.put(name, body.as_bytes());
        }
        release
    }

    fn dir(&self) -> &Path {
        self.repo.temp.path()
    }

    fn write(&self, state: &Value) {
        fs::write(self.dir().join("state.json"), state.to_string()).unwrap();
    }

    fn read(&self) -> Value {
        serde_json::from_slice(&fs::read(self.dir().join("state.json")).unwrap()).unwrap()
    }

    /// Puts an uploaded asset on the draft, replacing any asset of that name.
    fn put(&self, name: &str, bytes: &[u8]) {
        let mut state = self.read();
        let assets = state["assets"].as_array_mut().unwrap();
        assets.retain(|asset| asset["name"] != name);
        let id = assets
            .iter()
            .filter_map(|a| a["id"].as_u64())
            .max()
            .unwrap_or(0)
            + 1;
        assets.push(json!({"id": id, "name": name, "state": "uploaded",
                           "digest": format!("sha256:{}", sha256_hex(bytes))}));
        fs::write(self.dir().join("blobs").join(id.to_string()), bytes).unwrap();
        self.write(&state);
    }

    fn remove(&self, name: &str) {
        let mut state = self.read();
        state["assets"]
            .as_array_mut()
            .unwrap()
            .retain(|asset| asset["name"] != name);
        self.write(&state);
    }

    fn blob(&self, name: &str) -> Vec<u8> {
        let state = self.read();
        let asset = state["assets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|asset| asset["name"] == name)
            .unwrap_or_else(|| panic!("no asset {name}"));
        fs::read(self.dir().join("blobs").join(asset["id"].to_string())).unwrap()
    }

    /// The recorded `gh attestation verify` calls, one per line.
    fn attested(&self) -> String {
        fs::read_to_string(self.dir().join("attest.log")).unwrap_or_default()
    }

    fn has(&self, name: &str) -> bool {
        self.read()["assets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|asset| asset["name"] == name)
    }

    fn xtask(&self, args: &[&str]) -> Output {
        self.xtask_with(args, Some(PASSWORD))
    }

    /// Runs xtask with the fake `gh` and `secret-tool`; `password` is the automation variable.
    fn xtask_with(&self, args: &[&str], password: Option<&str>) -> Output {
        let _guard = unlock();
        let path = std::env::join_paths(
            std::iter::once(self.bin.clone())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        self.repo
            .command(env!("CARGO_BIN_EXE_xtask"), &self.repo.path)
            .args(args)
            .env("PATH", path)
            .env("GITHUB_REPOSITORY", "fixture/voidview")
            .env_remove("VOIDVIEW_SIGNING_PASSWORD")
            .envs(password.map(|password| ("VOIDVIEW_SIGNING_PASSWORD", password)))
            .env("VOIDVIEW_SECRET_TOOL", fake_secret_tool(self.dir()))
            .env("FAKE_KEYRING_DIR", self.dir())
            .env("MOCK_GH_DIR", self.dir())
            .env("MOCK_GH_TEST", std::env::current_exe().unwrap())
            .output()
            .unwrap()
    }

    fn sign(&self) -> Output {
        let secret = self.secret.to_str().unwrap();
        self.xtask(&["release", "sign", "--tag", &self.tag, "--secret", secret])
    }

    fn sign_without_env(&self) -> Output {
        let secret = self.secret.to_str().unwrap();
        let args = ["release", "sign", "--tag", &self.tag, "--secret", secret];
        self.xtask_with(&args, None)
    }

    fn keyring_log(&self) -> String {
        fs::read_to_string(self.dir().join("secret-tool.argv")).unwrap_or_default()
    }

    fn publish(&self, flags: &[&str]) -> Output {
        let mut args = vec!["release", "publish", "--tag", &self.tag];
        args.extend(flags);
        self.xtask(&args)
    }

    fn signed(&self, data: &[u8], comment: &str) -> Vec<u8> {
        minisign::sign(None, &test_key().secret, data, Some(comment), None)
            .unwrap()
            .to_bytes()
    }

    fn put_valid_signatures(&self) {
        self.put(
            "windows-update.json.minisig",
            &self.signed(&self.manifest, &manifest_comment(&self.version)),
        );
        self.put(
            "linux-update.json.minisig",
            &self.signed(&self.linux_manifest, &linux_comment(&self.version)),
        );
        self.put(
            "SHA256SUMS.minisig",
            &self.signed(&self.sums, &format!("voidview sha256sums {}", self.version)),
        );
    }
}

const SIGNATURES: [&str; 3] = [
    "windows-update.json.minisig",
    "linux-update.json.minisig",
    "SHA256SUMS.minisig",
];

fn rejected(result: Output, expected: &str) {
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "unexpected success");
    assert!(error.contains(expected), "{error}");
}

#[test]
fn keygen_creates_a_private_key_appends_the_public_key_and_never_overwrites() {
    let repo = Repo::new();
    let work = repo.temp.path();
    let secret = work.join("config/voidview/update-signing.key");
    let public = work.join("update-signing.pub");
    fs::write(&public, "# comment only").unwrap();
    let keygen = |secret: &Path| {
        repo.command(env!("CARGO_BIN_EXE_xtask"), &repo.path)
            .args(["release", "keygen", "--secret"])
            .arg(secret)
            .arg("--public")
            .arg(&public)
            .env("VOIDVIEW_SIGNING_PASSWORD", PASSWORD)
            .output()
            .unwrap()
    };
    let _guard = unlock();
    ok(keygen(&secret));
    assert_eq!(
        fs::metadata(&secret).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let directory = fs::metadata(secret.parent().unwrap()).unwrap();
    assert_eq!(directory.permissions().mode() & 0o777, 0o700);
    let first = fs::read_to_string(&public).unwrap();
    assert!(first.starts_with("# comment only\n"));
    let key = first.lines().nth(1).unwrap();
    PublicKey::from_base64(key).unwrap();
    // The secret key is password protected and matches the appended public key.
    let sealed = fs::read_to_string(&secret).unwrap();
    assert!(SecretKey::from_box(sealed.clone().into(), Some("wrong".into())).is_err());
    let unsealed = SecretKey::from_box(sealed.clone().into(), Some(PASSWORD.into())).unwrap();
    assert_eq!(
        minisign::PublicKey::from_secret_key(&unsealed)
            .unwrap()
            .to_base64(),
        key
    );

    let secret_before = fs::read(&secret).unwrap();
    rejected(keygen(&secret), "refusing to overwrite");
    assert_eq!(fs::read(&secret).unwrap(), secret_before);
    assert_eq!(fs::read_to_string(&public).unwrap(), first);

    ok(keygen(&work.join("second.key")));
    assert_eq!(fs::read_to_string(&public).unwrap().lines().count(), 3);
    rejected(keygen(&work.join("third.key")), "already lists 2 keys");
    assert!(!work.join("third.key").exists());

    let empty = repo
        .command(env!("CARGO_BIN_EXE_xtask"), &repo.path)
        .args(["release", "keygen", "--secret"])
        .arg(work.join("empty.key"))
        .arg("--public")
        .arg(work.join("empty.pub"))
        .env("VOIDVIEW_SIGNING_PASSWORD", "")
        .output()
        .unwrap();
    rejected(empty, "non-empty password");
    assert!(!work.join("empty.key").exists());
}

#[test]
fn sign_uploads_verified_signatures_with_bound_comments() {
    let release = Release::new();
    ok(release.sign());
    let key = PublicKey::from_base64(&test_key().public).unwrap();
    for (data, name, comment) in [
        (
            &release.manifest,
            "windows-update.json.minisig",
            manifest_comment(VERSION),
        ),
        (
            &release.linux_manifest,
            "linux-update.json.minisig",
            linux_comment(VERSION),
        ),
        (
            &release.sums,
            "SHA256SUMS.minisig",
            format!("voidview sha256sums {VERSION}"),
        ),
    ] {
        let text = String::from_utf8(release.blob(name)).unwrap();
        let signature = Signature::decode(&text).unwrap();
        key.verify(data, &signature, false).unwrap();
        assert_eq!(signature.trusted_comment(), comment);
    }
}

#[test]
fn sign_is_resume_safe_and_stops_on_a_different_existing_signature() {
    let release = Release::new();
    ok(release.sign());
    let state = release.read();
    let output = release.sign();
    assert!(String::from_utf8_lossy(&ok_stdout(&output)).contains("already signed"));
    assert_eq!(release.read(), state, "a signed draft is left untouched");

    // An interrupted run left only one signature: keep it and add the missing one.
    let manifest_signature = release.blob("windows-update.json.minisig");
    let linux_signature = release.blob("linux-update.json.minisig");
    release.remove("SHA256SUMS.minisig");
    ok(release.sign());
    assert_eq!(
        release.blob("windows-update.json.minisig"),
        manifest_signature
    );
    assert_eq!(release.blob("linux-update.json.minisig"), linux_signature);
    assert!(release.has("SHA256SUMS.minisig"));

    // A signature that does not cover this release is never replaced or accepted.
    release.put(
        "SHA256SUMS.minisig",
        &release.signed(&release.sums, "voidview sha256sums 9.9.9"),
    );
    let before = release.read();
    rejected(release.sign(), "is not valid for this release");
    assert_eq!(release.read(), before);
}

fn ok_stdout(output: &Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout.clone()
}

#[test]
fn sign_refuses_unsigned_commits_and_unsigned_or_foreign_tags() {
    for (release, expected) in [
        (
            Release::build_with(
                VERSION,
                Some(&test_key().public),
                ["commit.gpgsign=false"],
                [],
            ),
            "unsigned or untrusted",
        ),
        (
            Release::build_with(VERSION, Some(&test_key().public), [], ["tag.gpgsign=false"]),
            "is unsigned or not signed",
        ),
    ] {
        rejected(release.sign(), expected);
        assert!(!release.has("SHA256SUMS.minisig"));
        assert!(!release.has("linux-update.json.minisig"));
    }
    let release = Release::new();
    // A signed release signs: the good path stays covered by the tests above.
    assert!(release.sign().status.success());
}

#[test]
fn sign_refuses_published_releases() {
    let release = Release::new();
    let mut state = release.read();
    state["releases"][0]["draft"] = json!(false);
    release.write(&state);
    rejected(release.sign(), "is published");
    assert!(!release.has("SHA256SUMS.minisig"));
}

#[test]
fn sign_refuses_inputs_that_disagree_with_the_tag_or_checksums() {
    let release = Release::new();
    let original = release.sums.clone();
    // The manifest digest in SHA256SUMS does not match the manifest on the draft.
    let altered = String::from_utf8(original.clone())
        .unwrap()
        .replace(&sha256_hex(&release.manifest), &"0".repeat(64));
    release.put("SHA256SUMS", altered.as_bytes());
    rejected(
        release.sign(),
        "windows-update.json differs from SHA256SUMS",
    );
    // The archive digest in SHA256SUMS does not match the archive.
    let altered = String::from_utf8(original.clone())
        .unwrap()
        .replace(&sha256_hex(b"archive 0.1.0"), &"1".repeat(64));
    release.put("SHA256SUMS", altered.as_bytes());
    rejected(release.sign(), "differs from SHA256SUMS");
    release.put("SHA256SUMS", &original);
    // A manifest for another version, even if listed in SHA256SUMS, is refused.
    let other = Release::build("0.2.0", Some(&test_key().public));
    release.put("windows-update.json", &other.manifest);
    release.put(
        "SHA256SUMS",
        format!(
            "{}  windows-update.json\n{}  linux-update.json\n",
            sha256_hex(&other.manifest),
            sha256_hex(&release.linux_manifest)
        )
        .as_bytes(),
    );
    rejected(release.sign(), "does not describe v0.1.0");
    assert!(!release.has("windows-update.json.minisig"));
}

#[test]
fn sign_refuses_a_swapped_archive_even_when_github_digests_agree_with_the_swap() {
    let release = Release::new();
    // `put` records GitHub's digest of the swapped bytes, as GitHub would for the attacker's
    // upload; SHA256SUMS and the manifest still describe the original archive.
    release.put(&zip_name(VERSION), b"attacker archive");
    rejected(release.sign(), "differs from SHA256SUMS");
    assert!(!release.has("windows-update.json.minisig"));
    assert!(!release.has("SHA256SUMS.minisig"));
    assert!(!release.attested().contains("attacker"));
}

#[test]
fn sign_refuses_a_manifest_whose_size_or_hash_disagrees_with_the_archive() {
    let release = Release::new();
    let mut manifest: Value = serde_json::from_slice(&release.manifest).unwrap();
    manifest["size"] = json!(1);
    let manifest = serde_json::to_vec(&manifest).unwrap();
    // Keep SHA256SUMS consistent with the altered manifest so only the size check can fail.
    let sums = String::from_utf8(release.sums.clone())
        .unwrap()
        .replace(&sha256_hex(&release.manifest), &sha256_hex(&manifest));
    release.put("windows-update.json", &manifest);
    release.put("SHA256SUMS", sums.as_bytes());
    rejected(release.sign(), "sha256/size do not match");
    assert!(!release.has("windows-update.json.minisig"));
}

#[test]
fn sign_refuses_a_linux_manifest_that_disagrees_with_the_linux_archive() {
    let release = Release::new();
    let mut manifest: Value = serde_json::from_slice(&release.linux_manifest).unwrap();
    manifest["sha256"] = json!(sha256_hex(b"not the linux archive"));
    let manifest = serde_json::to_vec(&manifest).unwrap();
    // SHA256SUMS agrees with the altered manifest, so only the archive comparison can fail.
    let sums = String::from_utf8(release.sums.clone())
        .unwrap()
        .replace(&sha256_hex(&release.linux_manifest), &sha256_hex(&manifest));
    release.put("linux-update.json", &manifest);
    release.put("SHA256SUMS", sums.as_bytes());
    rejected(
        release.sign(),
        "linux-update.json sha256/size do not match the downloaded voidview-0.1.0-x86_64-unknown-linux-gnu.tar.gz",
    );
    for signature in SIGNATURES {
        assert!(!release.has(signature), "{signature}");
    }
    // A manifest naming the Windows archive is not a Linux manifest.
    let mut named: Value = serde_json::from_slice(&release.linux_manifest).unwrap();
    named["filename"] = json!(zip_name(VERSION));
    let named = serde_json::to_vec(&named).unwrap();
    let sums = String::from_utf8(release.sums.clone())
        .unwrap()
        .replace(&sha256_hex(&release.linux_manifest), &sha256_hex(&named));
    release.put("linux-update.json", &named);
    release.put("SHA256SUMS", sums.as_bytes());
    rejected(release.sign(), "does not describe v0.1.0");
}

#[test]
fn sign_requires_the_linux_manifest_in_the_checksums() {
    let release = Release::new();
    let sums = String::from_utf8(release.sums.clone())
        .unwrap()
        .lines()
        .filter(|line| !line.ends_with("  linux-update.json"))
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    release.put("SHA256SUMS", sums.as_bytes());
    rejected(release.sign(), "SHA256SUMS does not list linux-update.json");
}

#[test]
fn sign_refuses_when_any_file_lacks_a_valid_attestation() {
    let names = [
        "SHA256SUMS",
        "windows-update.json",
        "linux-update.json",
        &zip_name(VERSION),
        "voidview-0.1.0-source.tar.gz",
        "voidview-0.1.0-x86_64-unknown-linux-gnu.tar.gz",
    ];
    for name in names {
        let release = Release::new();
        let mut state = release.read();
        state["attest_fail"] = json!([name]);
        release.write(&state);
        let output = release.sign();
        rejected(
            output,
            &format!("no valid build-provenance attestation for {name}"),
        );
        for signature in SIGNATURES {
            assert!(!release.has(signature), "{name}: {signature}");
        }
    }
}

#[test]
fn sign_verifies_every_file_against_the_workflow_tag_and_local_commit() {
    let release = Release::new();
    ok(release.sign());
    let commit = release.repo.git(["rev-parse", "v0.1.0^{commit}"]);
    let log = release.attested();
    let calls: Vec<&str> = log.lines().collect();
    assert_eq!(calls.len(), 9, "{log}");
    for expected in [
        "SHA256SUMS",
        "windows-update.json",
        "linux-update.json",
        &zip_name(VERSION),
        "voidview-0.1.0-source.tar.gz",
        "voidview-0.1.0-x86_64-unknown-linux-gnu.tar.gz",
        "voidview-0.1.0-windows-x64-setup.exe",
        "voidview-0.1.0-windows-x64-portable.zip",
        "voidview-0.1.0-linux-x64.tar.gz",
    ] {
        let call = calls
            .iter()
            .find(|call| call.split(' ').nth(1) == Some(expected))
            .unwrap_or_else(|| panic!("no attestation check for {expected}: {log}"));
        let args: Vec<&str> = call.split(' ').collect();
        let flag = |name: &str| {
            args.iter()
                .position(|arg| *arg == name)
                .map(|i| args[i + 1])
        };
        assert_eq!(flag("--repo"), Some("fixture/voidview"));
        assert_eq!(
            flag("--signer-workflow"),
            Some("fixture/voidview/.github/workflows/release.yml")
        );
        assert_eq!(flag("--source-ref"), Some("refs/tags/v0.1.0"));
        assert_eq!(flag("--source-digest"), Some(commit.as_str()));
        assert!(args.contains(&"--deny-self-hosted-runners"));
    }
}

#[test]
fn sign_refuses_when_github_has_a_different_tag_than_the_local_checkout() {
    let release = Release::new();
    let mut state = release.read();
    state["tag_ref"]["object"]["sha"] = json!("f".repeat(40));
    release.write(&state);
    rejected(release.sign(), "differs from the checked-out annotation");
    assert!(release.attested().is_empty());
    assert!(!release.has("windows-update.json.minisig"));
}

#[test]
fn publish_refuses_files_changed_after_signing() {
    let release = Release::new();
    ok(release.sign());
    let mut manifest: Value = serde_json::from_slice(&release.manifest).unwrap();
    manifest["size"] = json!(99);
    let manifest = serde_json::to_vec(&manifest).unwrap();
    // Keep SHA256SUMS consistent with the swap, so only the signatures can catch it.
    let sums = String::from_utf8(release.sums.clone())
        .unwrap()
        .replace(&sha256_hex(&release.manifest), &sha256_hex(&manifest));
    release.put("windows-update.json", &manifest);
    release.put("SHA256SUMS", sums.as_bytes());
    rejected(
        release.publish(&[]),
        "windows-update.json.minisig does not verify",
    );
    assert_eq!(release.read()["releases"][0]["draft"], true);
}

#[test]
fn sign_refuses_a_download_that_differs_from_the_recorded_digest() {
    let release = Release::new();
    let mut state = release.read();
    state["assets"][0]["digest"] = json!("sha256:different");
    release.write(&state);
    rejected(release.sign(), "differs from the draft's recorded digest");
}

#[test]
fn sign_refuses_a_key_that_is_not_in_the_committed_key_file() {
    let other = KeyPair::generate_unencrypted_keypair().unwrap();
    let release = Release::build(VERSION, Some(&other.pk.to_base64()));
    rejected(
        release.sign(),
        "not listed in packaging/keys/update-signing.pub",
    );
    assert!(!release.has("windows-update.json.minisig"));
    // Without any committed key the tag itself is not releasable.
    let empty = Release::build(VERSION, None);
    rejected(empty.sign(), "no update signing key");
}

#[test]
fn sign_refuses_a_secret_key_readable_by_others() {
    let release = Release::new();
    fs::set_permissions(&release.secret, fs::Permissions::from_mode(0o644)).unwrap();
    rejected(release.sign(), "must not be readable by others");
    assert!(!release.has("windows-update.json.minisig"));
}

#[test]
fn publish_requires_all_three_valid_signatures() {
    let release = Release::new();
    rejected(
        release.publish(&[]),
        "cannot publish without windows-update.json.minisig",
    );
    release.put_valid_signatures();
    release.remove("SHA256SUMS.minisig");
    rejected(
        release.publish(&[]),
        "cannot publish without SHA256SUMS.minisig",
    );
    release.put_valid_signatures();
    release.remove("linux-update.json.minisig");
    rejected(
        release.publish(&[]),
        "cannot publish without linux-update.json.minisig",
    );
    assert_eq!(release.read()["releases"][0]["draft"], true);

    // The Linux signature must be valid, and a Windows signature never stands in for it.
    release.put_valid_signatures();
    release.put("linux-update.json.minisig", b"not a signature");
    rejected(
        release.publish(&[]),
        "linux-update.json.minisig does not verify",
    );
    release.put(
        "linux-update.json.minisig",
        &release.signed(&release.linux_manifest, &manifest_comment(VERSION)),
    );
    rejected(
        release.publish(&[]),
        "linux-update.json.minisig does not verify",
    );
    release.put(
        "linux-update.json.minisig",
        &release.signed(&release.manifest, &linux_comment(VERSION)),
    );
    rejected(release.publish(&[]), "does not verify");
    release.put_valid_signatures();

    // Garbage, a tampered file, another key's signature and a replayed comment all fail.
    release.put_valid_signatures();
    release.put("windows-update.json.minisig", b"not a signature");
    rejected(
        release.publish(&[]),
        "windows-update.json.minisig does not verify",
    );
    release.put_valid_signatures();
    let mut tampered = release.manifest.clone();
    tampered.push(b'\n');
    release.put(
        "windows-update.json.minisig",
        &release.signed(&tampered, &manifest_comment(VERSION)),
    );
    rejected(release.publish(&[]), "does not verify");
    let stranger = KeyPair::generate_unencrypted_keypair().unwrap();
    let foreign = minisign::sign(
        None,
        &stranger.sk,
        &release.manifest[..],
        Some(&manifest_comment(VERSION)),
        None,
    )
    .unwrap()
    .to_bytes();
    release.put("windows-update.json.minisig", &foreign);
    rejected(release.publish(&[]), "does not match a trusted key");
    release.put(
        "windows-update.json.minisig",
        &release.signed(&release.manifest, "voidview windows-update 0.0.9 old.zip"),
    );
    rejected(release.publish(&[]), "expected");
    assert_eq!(release.read()["releases"][0]["draft"], true);
    assert!(release.read().get("edited").is_none());
}

#[test]
fn publish_undrafts_a_signed_release() {
    let release = Release::new();
    ok(release.sign());
    ok(release.publish(&[]));
    let state = release.read();
    assert_eq!(state["releases"][0]["draft"], false);
    let edited: Vec<_> = state["edited"].as_array().unwrap().iter().collect();
    assert!(edited.contains(&&json!("--draft=false")));
    assert!(edited.contains(&&json!("--prerelease=false")));
    assert!(!edited.contains(&&json!("--latest=false")));
    rejected(release.publish(&[]), "is published");
}

#[test]
fn publish_marks_prereleases_and_requires_the_flag_for_semver_prereleases() {
    let release = Release::new();
    ok(release.sign());
    ok(release.publish(&["--prerelease"]));
    let edited = release.read()["edited"].clone();
    for flag in ["--draft=false", "--prerelease", "--latest=false"] {
        assert!(edited.as_array().unwrap().contains(&json!(flag)), "{flag}");
    }

    let candidate = Release::build("0.3.0-rc.1", Some(&test_key().public));
    ok(candidate.sign());
    rejected(candidate.publish(&[]), "pass --prerelease");
    assert_eq!(candidate.read()["releases"][0]["draft"], true);
    ok(candidate.publish(&["--prerelease"]));
}

#[test]
fn tagged_preflight_requires_a_valid_update_signing_key() {
    let release = Release::new();
    let check = |release: &Release| {
        release
            .repo
            .command(env!("CARGO_BIN_EXE_xtask"), &release.repo.path)
            .args(["release", "check-tag", "--tag", &release.tag, "--commit"])
            .arg(release.repo.git(["rev-parse", "HEAD"]))
            .output()
            .unwrap()
    };
    assert_eq!(ok(check(&release)), VERSION);

    let empty = Release::build(VERSION, None);
    rejected(check(&empty), "no update signing key");
    let broken = Release::build(VERSION, Some("not-a-key"));
    rejected(check(&broken), "invalid key line");
    let key = &test_key().public;
    let crowded = Release::build(VERSION, Some(&format!("{key}\n{key}")));
    rejected(check(&crowded), "lists a key twice");
}

// Invoked by the fake gh executable, with a private state directory for each fixture.
#[test]
fn fake_gh() {
    let Some(directory) = std::env::var_os("MOCK_GH_DIR").map(PathBuf::from) else {
        return;
    };
    let args = fs::read_to_string(directory.join("args")).unwrap();
    let args = args.trim_end_matches('\0').split('\0').collect::<Vec<_>>();
    let state_path = directory.join("state.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    let blobs = directory.join("blobs");
    let output: Vec<u8> = match args.as_slice() {
        ["api", "--paginate", "--slurp", reference] => {
            let collection = if reference.contains("/assets?") {
                "assets"
            } else {
                "releases"
            };
            let entries = state[collection].as_array().unwrap();
            if entries.is_empty() {
                json!([[]]).to_string().into_bytes()
            } else {
                serde_json::to_vec(&entries.chunks(1).collect::<Vec<_>>()).unwrap()
            }
        }
        ["api", reference] => {
            let tag_ref = &state["tag_ref"];
            let tag = tag_ref["ref"]
                .as_str()
                .unwrap()
                .strip_prefix("refs/")
                .unwrap();
            assert_eq!(*reference, format!("repos/fixture/voidview/git/ref/{tag}"));
            tag_ref.to_string().into_bytes()
        }
        ["attestation", "verify", file, flags @ ..] => {
            use std::io::Write;
            let mut log = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(directory.join("attest.log"))
                .unwrap();
            writeln!(log, "verify {file} {}", flags.join(" ")).unwrap();
            assert!(flags.contains(&"json"), "{flags:?}");
            assert!(
                !state["attest_fail"]
                    .as_array()
                    .is_some_and(|names| names.contains(&json!(file))),
                "attestation refused for {file}"
            );
            b"[]".to_vec()
        }
        ["api", "-H", "Accept: application/octet-stream", reference] => {
            let id = reference.rsplit('/').next().unwrap();
            assert!(reference.starts_with("repos/fixture/voidview/releases/assets/"));
            fs::read(blobs.join(id)).unwrap()
        }
        [
            "release",
            "upload",
            "--repo",
            "fixture/voidview",
            tag,
            files @ ..,
        ] => {
            assert_eq!(state["releases"][0]["tag_name"], *tag);
            assert_eq!(state["releases"][0]["draft"], true);
            let assets = state["assets"].as_array_mut().unwrap();
            for file in files {
                assert!(!assets.iter().any(|asset| asset["name"] == *file));
                let bytes = fs::read(file).unwrap();
                let id = assets
                    .iter()
                    .filter_map(|a| a["id"].as_u64())
                    .max()
                    .unwrap_or(0)
                    + 1;
                fs::write(blobs.join(id.to_string()), &bytes).unwrap();
                assets.push(json!({"id": id, "name": file, "state": "uploaded",
                                   "digest": format!("sha256:{}", sha256_hex(&bytes))}));
            }
            Vec::new()
        }
        [
            "release",
            "edit",
            "--repo",
            "fixture/voidview",
            tag,
            flags @ ..,
        ] => {
            assert_eq!(state["releases"][0]["tag_name"], *tag);
            assert!(flags.contains(&"--draft=false"));
            state["releases"][0]["draft"] = json!(false);
            state["edited"] = json!(flags);
            Vec::new()
        }
        _ => panic!("unexpected gh arguments {args:?}"),
    };
    fs::write(directory.join("stdout"), output).unwrap();
    fs::write(state_path, state.to_string()).unwrap();
}

fn assert_no_password(output: &Output) {
    for stream in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(stream).contains(PASSWORD));
    }
}

#[test]
fn sign_reads_the_password_from_the_keyring_when_the_variable_is_unset() {
    let release = Release::new();
    fs::write(release.dir().join("keyring"), format!("{PASSWORD}\n")).unwrap();
    let output = release.sign_without_env();
    ok_stdout(&output);
    assert!(String::from_utf8_lossy(&output.stdout).contains("signing password: keyring"));
    assert_no_password(&output);
    assert!(release.has("windows-update.json.minisig"));
    assert_eq!(
        release.keyring_log(),
        "lookup service voidview credential update-signing\n"
    );
}

#[test]
fn the_variable_takes_precedence_over_the_keyring() {
    let release = Release::new();
    fs::write(release.dir().join("keyring"), "some other password\n").unwrap();
    let output = release.sign();
    ok_stdout(&output);
    assert!(String::from_utf8_lossy(&output.stdout).contains("signing password: environment"));
    assert!(
        release.keyring_log().is_empty(),
        "the keyring was not consulted"
    );
}

#[test]
fn sign_without_a_keyring_entry_or_terminal_names_the_store_command() {
    let release = Release::new();
    // Lookup failure, an empty entry and a missing binary all mean "no entry".
    rejected(release.sign_without_env(), "secret-tool store --label");
    fs::write(release.dir().join("keyring"), "\n").unwrap();
    rejected(release.sign_without_env(), "no signing password");
    let secret = release.secret.to_str().unwrap();
    let output = release
        .repo
        .command(env!("CARGO_BIN_EXE_xtask"), &release.repo.path)
        .args(["release", "sign", "--tag", &release.tag, "--secret", secret])
        .env("GITHUB_REPOSITORY", "fixture/voidview")
        .env(
            "VOIDVIEW_SECRET_TOOL",
            release.dir().join("missing-secret-tool"),
        )
        .env_remove("VOIDVIEW_SIGNING_PASSWORD")
        .env(
            "PATH",
            std::env::join_paths(
                std::iter::once(release.bin.clone())
                    .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
            )
            .unwrap(),
        )
        .env("MOCK_GH_DIR", release.dir())
        .env("MOCK_GH_TEST", std::env::current_exe().unwrap())
        .output()
        .unwrap();
    rejected(output, "no signing password");
    assert!(!release.has("windows-update.json.minisig"));
}

fn keygen_with_keyring(work: &Path, repo: &Repo, store_fails: bool) -> Output {
    fake_secret_tool(work);
    if store_fails {
        fs::write(work.join("store-fails"), "").unwrap();
    }
    let output = repo
        .command(env!("CARGO_BIN_EXE_xtask"), &repo.path)
        .args(["release", "keygen", "--keyring", "--secret"])
        .arg(work.join("update-signing.key"))
        .arg("--public")
        .arg(work.join("update-signing.pub"))
        .env("VOIDVIEW_SIGNING_PASSWORD", PASSWORD)
        .env("VOIDVIEW_SECRET_TOOL", work.join("secret-tool"))
        .env("FAKE_KEYRING_DIR", work)
        .output()
        .unwrap();
    assert_no_password(&output);
    output
}

#[test]
fn keygen_keyring_sends_the_password_on_stdin_and_never_in_argv() {
    let repo = Repo::new();
    let work = repo.temp.path();
    let _guard = unlock();
    let output = keygen_with_keyring(work, &repo, false);
    ok_stdout(&output);
    assert!(String::from_utf8_lossy(&output.stdout).contains("Stored the password"));
    assert_eq!(fs::read_to_string(work.join("keyring")).unwrap(), PASSWORD);
    let argv = fs::read_to_string(work.join("secret-tool.argv")).unwrap();
    assert_eq!(
        argv,
        "store --label Voidview update signing key service voidview credential update-signing\n"
    );
    assert!(!argv.contains(PASSWORD));
}

#[test]
fn keygen_keeps_the_key_and_warns_when_the_keyring_store_fails() {
    let repo = Repo::new();
    let work = repo.temp.path();
    let _guard = unlock();
    let output = keygen_with_keyring(work, &repo, true);
    ok_stdout(&output);
    let warning = String::from_utf8_lossy(&output.stderr);
    assert!(warning.contains("warning"), "{warning}");
    assert!(warning.contains("secret-tool store --label"), "{warning}");
    assert!(work.join("update-signing.key").exists());
    assert_eq!(
        fs::read_to_string(work.join("update-signing.pub"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert!(!work.join("keyring").exists());
}
