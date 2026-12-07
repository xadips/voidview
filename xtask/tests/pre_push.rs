#![cfg(unix)]

#[path = "support/repo.rs"]
mod repo;

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Output, Stdio};

use repo::{Repo, ok};

const HOOK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../.githooks/pre-push");
const ZERO: &str = "0000000000000000000000000000000000000000";

fn executable(path: &std::path::Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Fixture {
    repo: Repo,
    initial: String,
    bin: PathBuf,
    log: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let repo = Repo::new();
        let bin = repo.temp.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let log = repo.temp.path().join("cargo.log");
        executable(
            &bin.join("cargo"),
            r#"#!/bin/sh
printf '%s\n' "$*" >> "$CARGO_LOG"
if [ "$2" = release ]; then
    shift
    exec "$XTASK_BINARY" "$@"
fi
"#,
        );
        fs::write(
            repo.temp.path().join("gitleaks.toml"),
            r#"title = "fixture"
[[rules]]
id = "fixture"
description = "fictional fixture"
regex = "dummy-secret-[0-9]{5}"
"#,
        )
        .unwrap();
        let initial = commit(&repo, "file", "initial\n");
        Self {
            repo,
            initial,
            bin,
            log,
        }
    }

    fn git(&self, args: &[&str]) -> String {
        self.repo.git(args)
    }

    fn call(&self, refs: &[String], remote: &str) -> Output {
        let path = std::env::join_paths(
            std::iter::once(self.bin.clone())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        let mut child = self
            .repo
            .command(HOOK, &self.repo.path)
            .args(["origin", remote])
            .env("PATH", path)
            .env("XTASK_BINARY", env!("CARGO_BIN_EXE_xtask"))
            .env("CARGO_LOG", &self.log)
            .env(
                "GITLEAKS_CONFIG",
                self.repo.temp.path().join("gitleaks.toml"),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{}", refs.join("\n")).unwrap();
        child.wait_with_output().unwrap()
    }

    fn push(&self, refs: &[String]) -> Output {
        self.call(refs, ".")
    }

    fn main(&self, head: &str) -> String {
        format!("refs/heads/main {head} refs/heads/main {}", self.initial)
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn commit(repo: &Repo, filename: &str, body: &str) -> String {
    let path = repo.path.join(filename);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, body).unwrap();
    repo.git(["add", filename]);
    repo.git(["commit", "-qm", filename]);
    repo.git(["rev-parse", "HEAD"])
}

#[test]
#[ignore = "requires a POSIX shell and gitleaks"]
fn main_and_milestone_use_one_full_gate() {
    let fixture = Fixture::new();
    let head = commit(&fixture.repo, "file", "changed\n");
    fixture.git(&["tag", "-a", "milestone-test", "-m", "fixture"]);
    let milestone = fixture.git(&["rev-parse", "refs/tags/milestone-test"]);
    ok(fixture.push(&[
        fixture.main(&head),
        format!("refs/tags/milestone-test {milestone} refs/tags/milestone-test {ZERO}"),
    ]));
    assert_eq!(fixture.calls(), ["xtask ci"]);
}

#[test]
#[ignore = "requires a POSIX shell and gitleaks"]
fn main_gate_runs_fast_ci() {
    let fixture = Fixture::new();
    let head = commit(&fixture.repo, "rule", "update\n");
    ok(fixture.push(&[format!("refs/heads/main {head} refs/heads/main {ZERO}")]));
    assert_eq!(
        fixture.calls(),
        [format!("xtask ci --fast --base {ZERO} {head}")]
    );
}

#[test]
#[ignore = "requires a POSIX shell and gitleaks"]
fn dirty_main_and_a_different_milestone_checkout_are_rejected() {
    let fixture = Fixture::new();
    let head = commit(&fixture.repo, "file", "changed\n");
    fs::write(fixture.repo.path.join("file"), "dirty\n").unwrap();
    assert!(!fixture.push(&[fixture.main(&head)]).status.success());
    fixture.git(&["checkout", "--", "file"]);
    fixture.git(&["tag", "milestone-old", &fixture.initial]);
    assert!(
        !fixture
            .push(&[
                fixture.main(&head),
                format!(
                    "refs/tags/milestone-old {} refs/tags/milestone-old {ZERO}",
                    fixture.initial
                ),
            ])
            .status
            .success()
    );
    assert!(fixture.calls().is_empty());
}

#[test]
#[ignore = "requires a POSIX shell and gitleaks"]
fn merge_resolution_is_scanned_and_runs_the_main_gate() {
    let fixture = Fixture::new();
    fixture.git(&["checkout", "-qb", "topic"]);
    commit(&fixture.repo, "topic", "topic\n");
    fixture.git(&["checkout", "-q", "main"]);
    commit(&fixture.repo, "main-only", "main\n");
    fixture.git(&["merge", "--no-commit", "topic"]);
    let clean_head = commit(&fixture.repo, "file", "merged code\n");
    ok(fixture.push(&[fixture.main(&clean_head)]));
    fs::write(fixture.repo.path.join("file"), "dummy-secret-12345\n").unwrap();
    fixture.git(&["commit", "-qam", "fixture", "--amend"]);
    let head = fixture.git(&["rev-parse", "HEAD"]);
    let failure = fixture.push(&[fixture.main(&head)]);
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("gitleaks"));
    assert_eq!(
        fixture.calls(),
        [format!(
            "xtask ci --fast --base {} {clean_head}",
            fixture.initial
        )]
    );
}

#[test]
#[ignore = "requires a POSIX shell and gitleaks"]
fn ordinary_and_deleted_refs_do_not_run_cargo() {
    let fixture = Fixture::new();
    ok(fixture.push(&[format!(
        "refs/heads/main {} refs/heads/branch {ZERO}",
        fixture.initial
    )]));
    ok(fixture.push(&[format!(
        "(delete) {ZERO} refs/heads/main {}",
        fixture.initial
    )]));
    assert!(fixture.calls().is_empty());
}

#[test]
#[ignore = "requires a POSIX shell and gitleaks"]
fn scanner_failure_stops_push() {
    let fixture = Fixture::new();
    executable(&fixture.bin.join("gitleaks"), "#!/bin/sh\nexit 2\n");
    assert!(
        !fixture
            .push(&[format!(
                "refs/heads/main {} refs/heads/main {ZERO}",
                fixture.initial
            )])
            .status
            .success()
    );
    assert!(fixture.calls().is_empty());
}

#[test]
#[ignore = "requires a POSIX shell and gitleaks"]
fn unreachable_raw_commit_is_scanned() {
    let fixture = Fixture::new();
    fixture.git(&["checkout", "-qb", "temporary"]);
    let secret = commit(&fixture.repo, "fixture", "dummy-secret-12345\n");
    fixture.git(&["checkout", "-q", "main"]);
    fixture.git(&["branch", "-D", "temporary"]);
    let failure = fixture.push(&[format!("{secret} {secret} refs/heads/raw {ZERO}")]);
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("gitleaks"));
    assert!(fixture.calls().is_empty());
}

#[test]
#[ignore = "requires a POSIX shell and gitleaks"]
fn a_non_commit_object_is_rejected() {
    let fixture = Fixture::new();
    let blob = fixture.git(&["rev-parse", "HEAD:file"]);
    assert!(
        !fixture
            .push(&[format!("{blob} {blob} refs/tags/blob {ZERO}")])
            .status
            .success()
    );
    assert!(fixture.calls().is_empty());
}

#[test]
#[ignore = "requires a POSIX shell and gitleaks"]
fn a_release_requires_the_outgoing_annotation_and_published_destination_main() {
    let fixture = Fixture::new();
    let origin = fixture.repo.temp.path().join("bare origin");
    fixture.repo.git([
        "init".as_ref(),
        "--bare".as_ref(),
        "-q".as_ref(),
        origin.as_os_str(),
    ]);
    fixture.repo.git([
        "remote".as_ref(),
        "add".as_ref(),
        "origin".as_ref(),
        origin.as_os_str(),
    ]);
    fixture.git(&["push", "-q", "origin", "main"]);
    let tag = "refs/tags/v1.2.3";
    // A release tag needs the update trust root committed.
    commit(
        &fixture.repo,
        "packaging/keys/update-signing.pub",
        "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3\n",
    );
    let head = commit(
        &fixture.repo,
        "Cargo.toml",
        "[workspace.package]\nversion = \"1.2.3\"\n",
    );
    fixture.git(&["tag", "-a", "v1.2.3", "-m", "release"]);
    let annotated = fixture.git(&["rev-parse", tag]);
    let line = format!("{tag} {annotated} {tag} {ZERO}");
    let failed = fixture.call(
        &[fixture.main(&head), line.clone()],
        origin.to_str().unwrap(),
    );
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("reachable from published main"));
    fixture.git(&["push", "-q", "origin", "main"]);

    let failed = fixture.call(
        &[format!("{head} {head} {tag} {ZERO}")],
        origin.to_str().unwrap(),
    );
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("must be annotated"));
    ok(fixture.call(&[line], origin.to_str().unwrap()));
    assert_eq!(
        fixture
            .calls()
            .iter()
            .filter(|call| *call == "xtask ci")
            .count(),
        1
    );
}
