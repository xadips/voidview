#[path = "support/repo.rs"]
mod repo;
#[path = "support/signing.rs"]
mod signing;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use repo::{Repo, ok};

const VERSION: &str = "1.2.3";
const TAG: &str = "v1.2.3";
const REF: &str = "refs/tags/v1.2.3";
const MANIFEST: &str = "[workspace]\nresolver = \"3\"\nmembers = [\"app\", \"pinned\"]\n\n[workspace.package]\nversion = \"1.2.3\" # shared version\n";
const KEYS: &str = "packaging/keys/update-signing.pub";
const KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
const APP: &str = "[package]\nname = \"app\"\nversion.workspace = true\nedition = \"2024\"\n";
const PINNED: &str = "[package]\nname = \"pinned\"\nversion = \"1.2.3\"\nedition = \"2024\"\n\n[dependencies]\napp = { path = \"../app\", version = \"1.2.3\" }\n";

fn fixture() -> Repo {
    let repo = Repo::new();
    repo.enable_signing();
    fs::write(repo.path.join("Cargo.toml"), MANIFEST.replace('\n', "\r\n")).unwrap();
    for (name, manifest) in [("app", APP), ("pinned", PINNED)] {
        let dir = repo.path.join(name);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("Cargo.toml"), manifest).unwrap();
        fs::write(dir.join("src/lib.rs"), "").unwrap();
    }
    // Tagged preflight requires the update trust root.
    fs::create_dir_all(repo.path.join("packaging/keys")).unwrap();
    fs::write(repo.path.join(KEYS), format!("{KEY}\n")).unwrap();
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    ok(repo
        .command(cargo, &repo.path)
        .args(["generate-lockfile", "--offline"])
        .output()
        .unwrap());
    repo.git(["add", "."]);
    repo.git(["commit", "-qm", "fixture"]);
    repo
}

fn release(repo: &Repo, path: &Path, args: &[&str]) -> Output {
    let binary = std::env::var_os("CARGO_BIN_EXE_xtask")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_xtask").into());
    repo.command(binary, path)
        .arg("release")
        .args(args)
        .output()
        .unwrap()
}

fn check_tag(repo: &Repo, path: &Path, tag: &str, commit: &str) -> Output {
    release(repo, path, &["check-tag", "--tag", tag, "--commit", commit])
}

fn failure(output: Output, expected: &str) {
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        !output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(error.contains(expected), "{error}");
}

fn publish_main(repo: &Repo) -> PathBuf {
    let origin = repo.temp.path().join("bare origin");
    ok(repo
        .command("git", repo.temp.path())
        .args(["init", "--bare", "-q", "-b", "main"])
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
    origin
}

#[test]
fn bump_dry_run_and_patch_preserve_unrelated_versions_and_formatting() {
    let repo = fixture();
    let root = &repo.path;
    repo.git(["checkout", "-qb", "release-review"]);
    let before = fs::read_to_string(root.join("Cargo.lock")).unwrap();
    let output = ok(release(
        &repo,
        &root.join("app"),
        &["bump", "patch", "--dry-run"],
    ));
    assert!(output.contains("1.2.3 to 1.2.4"), "{output}");
    assert_eq!(repo.git(["status", "--porcelain"]), "");
    assert!(!root.join(".git/voidview-release.lock").exists());
    ok(release(&repo, root, &["bump", "patch"]));
    assert_eq!(
        fs::read_to_string(root.join("Cargo.toml")).unwrap(),
        MANIFEST.replace("1.2.3", "1.2.4").replace('\n', "\r\n")
    );
    assert_eq!(
        fs::read_to_string(root.join("Cargo.lock")).unwrap(),
        before.replace(
            "name = \"app\"\nversion = \"1.2.3\"",
            "name = \"app\"\nversion = \"1.2.4\""
        )
    );
    assert_eq!(repo.git(["diff", "--name-only"]), "Cargo.lock\nCargo.toml");
    failure(release(&repo, root, &["bump", "minor"]), "must be clean");
}

#[test]
fn failed_locked_resolution_restores_both_files_and_allows_retry() {
    let repo = fixture();
    let root = &repo.path;
    let manifest = fs::read(root.join("Cargo.toml")).unwrap();
    let lock = fs::read(root.join("Cargo.lock")).unwrap();
    failure(
        release(&repo, root, &["bump", "major"]),
        "failed to select a version",
    );
    assert_eq!(fs::read(root.join("Cargo.toml")).unwrap(), manifest);
    assert_eq!(fs::read(root.join("Cargo.lock")).unwrap(), lock);
    assert_eq!(repo.git(["status", "--porcelain"]), "");
    ok(release(&repo, root, &["bump", "minor"]));
    assert!(
        fs::read_to_string(root.join("Cargo.toml"))
            .unwrap()
            .contains("1.3.0")
    );
}

#[test]
fn major_resets_minor_and_patch_in_both_files() {
    let repo = fixture();
    let root = &repo.path;
    fs::write(
        root.join("pinned/Cargo.toml"),
        PINNED.replace(
            "path = \"../app\", version = \"1.2.3\"",
            "path = \"../app\"",
        ),
    )
    .unwrap();
    repo.git(["commit", "-qam", "allow the next major version of app"]);
    ok(release(&repo, root, &["bump", "major"]));
    assert!(
        fs::read_to_string(root.join("Cargo.toml"))
            .unwrap()
            .contains("\"2.0.0\"")
    );
    assert!(
        fs::read_to_string(root.join("Cargo.lock"))
            .unwrap()
            .contains("name = \"app\"\nversion = \"2.0.0\"")
    );
}

#[test]
fn stale_unrelated_lock_is_rejected_without_edits() {
    let repo = fixture();
    let root = &repo.path;
    fs::write(
        root.join("pinned/Cargo.toml"),
        PINNED.replacen("1.2.3", "1.2.4", 1),
    )
    .unwrap();
    repo.git(["commit", "-qam", "stale lock"]);
    failure(release(&repo, root, &["bump", "patch"]), "--locked");
    assert_eq!(repo.git(["status", "--porcelain"]), "");
}

#[test]
fn tag_preparation_requires_clean_published_main_and_is_idempotent() {
    let repo = fixture();
    let root = &repo.path;
    publish_main(&repo);
    let head = repo.git(["rev-parse", "HEAD"]);
    repo.git(["checkout", "-qb", "topic"]);
    failure(
        release(&repo, root, &["tag", "--dry-run"]),
        "check out main",
    );
    repo.git(["checkout", "-q", "main"]);
    fs::write(root.join("untracked"), "dirty").unwrap();
    failure(release(&repo, root, &["tag"]), "must be clean");
    fs::remove_file(root.join("untracked")).unwrap();
    repo.git(["commit", "-qm", "unpublished", "--allow-empty"]);
    failure(release(&repo, root, &["tag"]), "published origin/main tip");
    repo.git(["reset", "--hard", &head]);
    assert!(ok(release(&repo, root, &["tag", "--dry-run"])).contains("Would create annotated tag"));
    assert!(repo.git(["tag", "--list"]).is_empty());
    ok(release(&repo, root, &["tag"]));
    let object = repo.git(["rev-parse", REF]);
    assert_eq!(repo.git(["cat-file", "-t", &object]), "tag");
    assert!(ok(release(&repo, root, &["tag"])).contains("already prepared"));
    assert_eq!(repo.git(["rev-parse", REF]), object);
    assert!(repo.git(["ls-remote", "--tags", "origin"]).is_empty());
    repo.git(["push", "-q", "origin", REF]);
    assert!(ok(release(&repo, root, &["tag"])).contains("already published"));
}

#[test]
fn preflight_checks_annotation_version_and_detached_published_ancestry() {
    let repo = fixture();
    let root = &repo.path;
    publish_main(&repo);
    let head = repo.git(["rev-parse", "HEAD"]);
    repo.git(["-c", "tag.gpgsign=false", "tag", TAG]);
    failure(check_tag(&repo, root, TAG, &head), "must be annotated");
    repo.git(["tag", "-d", TAG]);
    repo.git(["tag", "-a", "v1.2.4", "-m", "different version"]);
    failure(
        check_tag(&repo, root, "v1.2.4", &head),
        "does not match workspace version",
    );
    repo.git(["tag", "-a", "alias", "-m", "annotation alias"]);
    let alias = repo.git(["rev-parse", "refs/tags/alias"]);
    repo.git(["update-ref", REF, &alias]);
    failure(
        check_tag(&repo, root, TAG, &head),
        "annotation name does not match",
    );
    repo.git(["tag", "-d", TAG]);
    repo.git(["tag", "-a", TAG, "-m", "fixture"]);
    repo.git(["commit", "-qm", "newer", "--allow-empty"]);
    let newer = repo.git(["rev-parse", "HEAD"]);
    failure(
        check_tag(&repo, root, TAG, &newer),
        "does not point directly",
    );
    repo.git(["push", "-q", "origin", "main"]);
    repo.git(["checkout", "-q", "--detach", &head]);
    assert_eq!(ok(check_tag(&repo, root, TAG, &head)), VERSION);
    failure(
        check_tag(&repo, root, TAG, &head[..12]),
        "full lowercase Git object ID",
    );
}

#[test]
fn shallow_clone_can_prepare_tag_at_tip_and_validate_its_fetched_ancestry() {
    let repo = fixture();
    let origin = publish_main(&repo);
    let head = repo.git(["rev-parse", "HEAD"]);
    let fresh = repo.temp.path().join("fresh clone");
    ok(repo
        .command("git", repo.temp.path())
        .args(["clone", "-q", "--no-local", "--no-tags", "--depth", "1"])
        .args([&origin, &fresh])
        .output()
        .unwrap());
    repo.use_signing_key(&fresh, &repo.temp.path().join("ssh/signer"));
    ok(repo
        .command("git", &fresh)
        .args(["config", "user.name", "Fresh fixture"])
        .output()
        .unwrap());
    ok(repo
        .command("git", &fresh)
        .args(["config", "user.email", "fixture@example.invalid"])
        .output()
        .unwrap());
    ok(release(&repo, &fresh, &["tag"]));
    assert_eq!(ok(check_tag(&repo, &fresh, TAG, &head)), VERSION);
    repo.git(["commit", "-qm", "newer", "--allow-empty"]);
    repo.git(["push", "-q", "origin", "main"]);
    failure(
        release(&repo, &fresh, &["tag", "--dry-run"]),
        "published origin/main tip",
    );
    ok(repo
        .command("git", &fresh)
        .args(["fetch", "-q", "--depth", "1", "origin"])
        .output()
        .unwrap());
    failure(
        check_tag(&repo, &fresh, TAG, &head),
        "reachable from published main",
    );
    ok(repo
        .command("git", &fresh)
        .args(["fetch", "-q", "--unshallow", "origin"])
        .output()
        .unwrap());
    assert_eq!(ok(check_tag(&repo, &fresh, TAG, &head)), VERSION);
}

fn simulate_interrupted_bump(repo: &Repo, install_lock: bool) -> PathBuf {
    let path = repo.path.join(".git/voidview-release-bump.json");
    let manifest = fs::read_to_string(repo.path.join("Cargo.toml")).unwrap();
    let lock = fs::read_to_string(repo.path.join("Cargo.lock")).unwrap();
    let new_manifest = manifest.replace("1.2.3", "1.2.4");
    let new_lock = lock.replace(
        "name = \"app\"\nversion = \"1.2.3\"",
        "name = \"app\"\nversion = \"1.2.4\"",
    );
    let record = serde_json::json!({
        "head": repo.git(["rev-parse", "HEAD"]),
        "kind": "patch",
        "manifest": {"before": manifest, "after": new_manifest},
        "lock": {"before": lock, "after": new_lock},
    });
    fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    fs::write(repo.path.join("Cargo.toml"), new_manifest).unwrap();
    if install_lock {
        fs::write(repo.path.join("Cargo.lock"), new_lock).unwrap();
    }
    path
}

#[test]
fn retry_finishes_interrupted_bump_without_incrementing_twice() {
    for install_lock in [false, true] {
        let repo = fixture();
        let root = &repo.path;
        let journal = simulate_interrupted_bump(&repo, install_lock);
        let lockfile = root.join("Cargo.lock");
        let before = fs::read(&lockfile).unwrap();
        let saved_journal = fs::read(&journal).unwrap();
        let output = ok(release(&repo, root, &["bump", "patch", "--dry-run"]));
        assert!(output.contains("pending bump from 1.2.3 to 1.2.4"));
        assert_eq!(fs::read(&lockfile).unwrap(), before);
        assert_eq!(fs::read(&journal).unwrap(), saved_journal);
        assert!(!root.join(".git/voidview-release.lock").exists());
        failure(
            release(&repo, root, &["bump", "minor"]),
            "retry the pending release bump patch",
        );
        ok(release(&repo, root, &["bump", "patch"]));
        assert!(!journal.exists());
        assert_eq!(
            fs::read_to_string(root.join("Cargo.toml")).unwrap(),
            MANIFEST.replace("1.2.3", "1.2.4").replace('\n', "\r\n")
        );
        assert!(
            fs::read_to_string(&lockfile)
                .unwrap()
                .contains("name = \"app\"\nversion = \"1.2.4\"")
        );
        assert_eq!(repo.git(["diff", "--name-only"]), "Cargo.lock\nCargo.toml");
        failure(release(&repo, root, &["bump", "patch"]), "must be clean");
    }
}

#[test]
fn retry_preserves_later_edits_and_rejects_a_different_head() {
    let repo = fixture();
    let root = &repo.path;
    let journal = simulate_interrupted_bump(&repo, false);
    let lockfile = root.join("Cargo.lock");
    let saved_lock = fs::read_to_string(&lockfile).unwrap();
    let edited = format!("{saved_lock}\n# user edit\n");
    fs::write(&lockfile, &edited).unwrap();

    let manifest = fs::read(root.join("Cargo.toml")).unwrap();
    failure(
        release(&repo, root, &["bump", "patch"]),
        "changed since the pending release bump",
    );
    assert_eq!(fs::read_to_string(&lockfile).unwrap(), edited);
    assert_eq!(fs::read(root.join("Cargo.toml")).unwrap(), manifest);
    assert!(journal.exists());

    fs::write(&lockfile, &saved_lock).unwrap();
    repo.git(["commit", "-qm", "new HEAD", "--allow-empty"]);
    failure(release(&repo, root, &["bump", "patch"]), "HEAD changed");
    assert_eq!(fs::read_to_string(&lockfile).unwrap(), saved_lock);
    assert_eq!(fs::read(root.join("Cargo.toml")).unwrap(), manifest);
    assert!(journal.exists());
}

fn push_main(repo: &Repo) {
    repo.git(["push", "-q", "origin", "main"]);
}

fn verify_tag_with_allowed_signers(repo: &Repo) {
    let allowed = repo.path.join("packaging/keys/allowed-signers");
    ok(repo
        .command("git", &repo.path)
        .args(["-c", "gpg.format=ssh", "-c"])
        .arg(format!("gpg.ssh.allowedSignersFile={}", allowed.display()))
        .args(["verify-tag", TAG])
        .output()
        .unwrap());
}

#[test]
fn tag_creates_a_signed_tag_when_commits_are_signed() {
    let repo = fixture();
    publish_main(&repo);
    let output = ok(release(&repo, &repo.path, &["tag"]));
    assert!(output.contains("Created annotated tag"), "{output}");
    verify_tag_with_allowed_signers(&repo);
}

#[test]
fn tag_refuses_unsigned_or_untrusted_commits_and_lists_them() {
    let repo = fixture();
    publish_main(&repo);
    repo.git([
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "unsigned change",
        "--allow-empty",
    ]);
    push_main(&repo);
    failure(release(&repo, &repo.path, &["tag"]), "unsigned change");
    failure(
        release(&repo, &repo.path, &["tag", "--dry-run"]),
        "unsigned or untrusted",
    );
    assert!(repo.git(["tag", "--list"]).is_empty());
    // A commit signed by a key that is not allowed is refused the same way.
    repo.git(["reset", "-q", "--hard", "HEAD~1"]);
    let stranger = repo.new_key("stranger");
    repo.git([
        "-c".to_owned(),
        format!("user.signingkey={}", stranger.display()),
        "commit".to_owned(),
        "-qm".to_owned(),
        "foreign signer".to_owned(),
        "--allow-empty".to_owned(),
    ]);
    repo.git(["push", "-q", "--force", "origin", "main"]);
    failure(release(&repo, &repo.path, &["tag"]), "foreign signer");
    assert!(repo.git(["tag", "--list"]).is_empty());
}

#[test]
fn tag_checks_only_commits_since_the_previous_release_tag() {
    // Without an earlier release only the tag commit is checked.
    let repo = fixture();
    publish_main(&repo);
    repo.git([
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "early unsigned",
        "--allow-empty",
    ]);
    repo.git(["commit", "-qm", "signed tip", "--allow-empty"]);
    push_main(&repo);
    ok(release(&repo, &repo.path, &["tag", "--dry-run"]));
    // With one, history up to it is not rechecked but everything after it is.
    repo.git(["-c", "tag.gpgsign=false", "tag", "v1.2.2", "HEAD~1"]);
    ok(release(&repo, &repo.path, &["tag", "--dry-run"]));
    repo.git(["-c", "tag.gpgsign=false", "tag", "-f", "v1.2.2", "HEAD~2"]);
    failure(
        release(&repo, &repo.path, &["tag", "--dry-run"]),
        "early unsigned",
    );
}

#[test]
fn tag_refuses_an_existing_unsigned_tag_and_a_missing_signer_list() {
    let repo = fixture();
    publish_main(&repo);
    repo.git(["-c", "tag.gpgsign=false", "tag", "-a", TAG, "-m", "fixture"]);
    failure(
        release(&repo, &repo.path, &["tag"]),
        "is unsigned or not signed",
    );
    repo.git(["tag", "-d", TAG]);
    repo.git(["rm", "-q", "packaging/keys/allowed-signers"]);
    repo.git(["commit", "-qm", "drop signers"]);
    push_main(&repo);
    failure(
        release(&repo, &repo.path, &["tag"]),
        "allowed-signers is missing",
    );
}
