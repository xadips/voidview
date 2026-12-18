use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json;
use tempfile::TempDir;

use super::{Mode, Scope, release, replay, select, select_release};

const PRODUCER: &str = "crates/producer/src/lib.rs";
const PRIVATE_TEST: &str = "crates/producer/tests/probe.rs";
const CONSUMER: &str = "crates/consumer/src/main.rs";
const OVERLAY_FIXTURE: &str = "crates/backends/src/overlay_host_riven_fixture.rs";

struct Repo {
    dir: TempDir,
    base: String,
}

impl Repo {
    fn new() -> Self {
        let mut repo = Self {
            dir: tempfile::tempdir().unwrap(),
            base: String::new(),
        };
        repo.git(&["init", "-qb", "main"]);
        repo.git(&["config", "user.name", "Fixture"]);
        repo.git(&["config", "user.email", "fixture@example.invalid"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo.git(&["config", "tag.gpgsign", "false"]);
        repo.git(&["config", "core.autocrlf", "false"]);
        repo.write(
            "Cargo.toml",
            "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\", \"crates/producer/tests/harness\"]\n\n[workspace.package]\nversion = \"1.2.0\"\n",
        );
        repo.package("producer", "producer", "");
        repo.package("producer/tests/harness", "harness", "");
        repo.replace(
            "crates/producer/tests/harness/Cargo.toml",
            "version.workspace = true",
            "version = \"1.2.0\"",
        );
        repo.package(
            "consumer",
            "consumer",
            "[target.'cfg(windows)'.dev-dependencies]\nproducer = { path = \"../producer\" }\n",
        );
        repo.write(PRIVATE_TEST, "#[test] fn probe() {}\n");
        fs::remove_file(repo.path("crates/consumer/src/lib.rs")).unwrap();
        repo.write(CONSUMER, "fn main() {}\n");
        repo.lock();
        repo.base = repo.commit();
        repo
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root().join(path)
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn replace(&self, path: &str, old: &str, new: &str) {
        let contents = fs::read_to_string(self.path(path)).unwrap();
        assert!(contents.contains(old));
        self.write(path, &contents.replace(old, new));
    }

    fn package(&self, dir: &str, name: &str, extra: &str) {
        self.write(
            &format!("crates/{dir}/Cargo.toml"),
            &format!("[package]\nname = \"{name}\"\nversion.workspace = true\nedition = \"2021\"\n{extra}"),
        );
        self.write(&format!("crates/{dir}/src/lib.rs"), "// fixture\n");
    }

    fn command(&self, program: &str, args: &[&str]) -> String {
        let output = Command::new(program)
            .current_dir(self.root())
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{program} {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    fn git(&self, args: &[&str]) -> String {
        self.command("git", args)
    }

    fn lock(&self) {
        self.command("cargo", &["generate-lockfile", "--offline"]);
    }

    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    fn commit(&self) -> String {
        self.git(&["add", "."]);
        self.git(&["commit", "-qm", "fixture"]);
        self.head()
    }

    fn scope(&self) -> Scope {
        self.scope_from(&self.base)
    }

    fn scope_from(&self, base: &str) -> Scope {
        select(self.root(), base, &self.head())
    }
}

#[test]
fn platform_dev_dependents_and_nested_member_are_routed() {
    let repo = Repo::new();
    repo.write(
        "crates/producer/tests/harness/src/lib.rs",
        "// harness changed\n",
    );
    repo.commit();
    assert_eq!(repo.scope().packages, ["harness"]);
    repo.write(PRODUCER, "// producer changed\n");
    repo.commit();
    assert_eq!(repo.scope().packages, ["consumer", "harness", "producer"]);
}

#[test]
fn platform_checks_are_scoped_to_native_paths() {
    let repo = Repo::new();
    for package in ["x11", "capture-windows", "warframe-acquisition"] {
        repo.package(package, package, "");
    }
    repo.lock();
    let base = repo.commit();

    repo.write("crates/x11/src/lib.rs", "// X11 edit\n");
    repo.write(
        "crates/capture-windows/src/lib.rs",
        "// Windows capture edit\n",
    );
    repo.write(
        "crates/warframe-acquisition/src/linux_proc.rs",
        "// Linux edit\n",
    );
    let head = repo.commit();
    let scope = repo.scope_from(&base);
    assert_eq!(scope.checks, ["xvfb"]);
    assert_eq!(scope.windows_packages, ["capture-windows"]);

    repo.write(
        "crates/warframe-acquisition/src/windows_proc.rs",
        "// Windows edit\n",
    );
    repo.commit();
    let scope = repo.scope_from(&head);
    assert!(scope.checks.is_empty());
    assert_eq!(scope.windows_packages, ["warframe-acquisition"]);
}

#[test]
fn shared_windows_crate_sources_select_native_checks() {
    let repo = Repo::new();
    for package in [
        "backends", "cli", "dbwin", "monitor", "platform", "ui", "xtask",
    ] {
        repo.package(package, package, "");
    }
    repo.lock();
    let base = repo.commit();

    for package in [
        "backends", "cli", "dbwin", "monitor", "platform", "ui", "xtask",
    ] {
        repo.write(
            &format!("crates/{package}/src/lib.rs"),
            "// shared code edit\n",
        );
    }
    repo.commit();
    let scope = repo.scope_from(&base);
    assert_eq!(scope.mode, Mode::Packages);
    assert_eq!(
        scope.windows_packages,
        [
            "backends", "cli", "dbwin", "monitor", "platform", "ui", "xtask"
        ]
    );
}

#[test]
fn packaging_build_module_is_scoped_to_xtask() {
    let repo = Repo::new();
    repo.replace("Cargo.toml", "members = [", "members = [\"xtask\", ");
    repo.write(
        "xtask/Cargo.toml",
        "[package]\nname = \"xtask\"\nversion = \"1.0.0\"\nedition = \"2021\"\n",
    );
    repo.write("xtask/src/main.rs", "fn main() {}\n");
    let path = "xtask/src/package/build.rs";
    repo.write(path, "// original module\n");
    repo.lock();
    let base = repo.commit();
    repo.write(path, "// modified module\n");
    repo.commit();
    let scope = repo.scope_from(&base);
    assert_eq!(scope.mode, Mode::Packages);
    assert_eq!(scope.packages, ["xtask"]);
    assert!(scope.checks.iter().any(|check| check == "packaging"));
}

#[test]
fn cargo_build_scripts_select_full_scope() {
    for (manifest, script) in [
        ("", "crates/producer/build.rs"),
        (
            "build = \"src/generated.rs\"\n",
            "crates/producer/src/generated.rs",
        ),
        ("build = false\n", "crates/producer/build.rs"),
    ] {
        let repo = Repo::new();
        repo.replace(
            "crates/producer/Cargo.toml",
            "edition = \"2021\"\n",
            &format!("edition = \"2021\"\n{manifest}"),
        );
        repo.write(script, "fn main() {}\n");
        repo.lock();
        let base = repo.commit();
        repo.write(script, "fn main() { println!(\"updated\"); }\n");
        repo.commit();
        let scope = repo.scope_from(&base);
        assert_eq!(scope.mode, Mode::Full, "{script}");
    }
}

#[test]
fn vendored_and_deleted_build_scripts_select_full_scope() {
    let repo = Repo::new();
    let vendor_manifest = "crates/producer/vendor/nested/Cargo.toml";
    let vendor_script = "crates/producer/vendor/nested/build.rs";
    repo.write(
        vendor_manifest,
        "[package]\nname = \"nested\"\nversion = \"1.0.0\"\n",
    );
    repo.write(vendor_script, "fn main() {}\n");
    repo.lock();
    let base = repo.commit();
    repo.write(vendor_script, "fn main() { println!(\"updated\"); }\n");
    repo.commit();
    assert_eq!(repo.scope_from(&base).mode, Mode::Full);

    let repo = Repo::new();
    let script = "crates/producer/build.rs";
    repo.write(script, "fn main() {}\n");
    repo.lock();
    let base = repo.commit();
    fs::remove_file(repo.path(script)).unwrap();
    repo.commit();
    assert_eq!(repo.scope_from(&base).mode, Mode::Full);
}

#[test]
fn packaged_ocr_harness_routes_to_packaging_without_replay() {
    let repo = Repo::new();
    repo.package("recognize", "recognize", "");
    let path = "crates/recognize/tests/release_model_smoke.rs";
    repo.write(path, "#[test] #[ignore] fn packaged_reward_model() {}\n");
    repo.lock();
    let base = repo.commit();
    repo.write(
        path,
        "#[test] #[ignore] fn packaged_reward_model() { assert!(true); }\n",
    );
    repo.commit();

    let scope = repo.scope_from(&base);
    assert!(scope.packages.iter().any(|package| package == "recognize"));
    assert!(scope.checks.iter().any(|check| check == "packaging"));
    assert!(scope.replay.is_empty());
}

#[test]
fn ocr_replay_uses_direct_test_inputs() {
    let repo = Repo::new();
    repo.package("recognize", "recognize", "");
    repo.package("corpus", "corpus", "");
    repo.package(
        "corpus-bench",
        "corpus-bench",
        "[dependencies]\ncorpus = { path = \"../corpus\" }\n",
    );
    repo.package(
        "backends",
        "backends",
        "[dependencies]\nrecognize = { path = \"../recognize\" }\n",
    );
    repo.replace(
        "crates/consumer/Cargo.toml",
        "producer = { path = \"../producer\" }\n",
        "producer = { path = \"../producer\" }\nbackends = { path = \"../backends\" }\n",
    );
    repo.write("crates/recognize/tests/cycle.rs", "#[test] fn cycle() {}\n");
    repo.lock();
    let base = repo.commit();

    repo.write(
        "crates/recognize/tests/cycle.rs",
        "#[test] fn cycle() { assert!(true); }\n",
    );
    let cycle = repo.commit();
    let scope = repo.scope_from(&base);
    assert_eq!(scope.replay, ["recognize/cycle"]);
    assert!(scope.models);
    assert!(!scope.replay_only);

    repo.write(
        "crates/recognize/tests/fixtures/cycle.txt",
        "shared fixture\n",
    );
    repo.write("crates/corpus-bench/src/lib.rs", "// corpus edit\n");
    let shared = repo.commit();
    assert_eq!(
        repo.scope_from(&cycle).replay,
        ["corpus-bench", "recognize"]
    );

    repo.write("crates/corpus/data/blank/manifest.json", "{}\n");
    repo.write(
        "crates/corpus-bench/src/lib.rs",
        "// mixed fixture and code edit\n",
    );
    let corpus = repo.commit();
    let scope = repo.scope_from(&shared);
    assert_eq!(scope.packages, ["corpus", "corpus-bench"]);
    assert_eq!(scope.replay, ["corpus-bench/full"]);

    repo.write(OVERLAY_FIXTURE, "// isolated test module\n");
    let overlay = repo.commit();
    let scope = repo.scope_from(&corpus);
    assert_eq!(scope.packages, ["backends"]);
    assert_eq!(scope.replay, ["backends/overlay_host_riven_fixture"]);
    assert!(scope.windows_packages.is_empty());
    assert!(scope.replay_only);

    fs::remove_file(repo.path(OVERLAY_FIXTURE)).unwrap();
    repo.commit();
    let scope = repo.scope_from(&overlay);
    assert_eq!(scope.packages, ["backends", "consumer"]);
    assert!(scope.replay.is_empty());
    assert!(!scope.replay_only);
}

#[test]
fn binary_only_scope_does_not_request_a_library() {
    let repo = Repo::new();
    repo.write(CONSUMER, "fn main() {} // changed\n");
    repo.commit();
    let scope = repo.scope();
    assert_eq!(scope.packages, ["consumer"]);
    assert!(!scope.has_library);
    repo.write(PRODUCER, "// changed\n");
    repo.commit();
    assert!(repo.scope().has_library);
}

#[test]
fn standalone_test_is_local_and_shared_input_expands() {
    let repo = Repo::new();
    repo.write(PRIVATE_TEST, "#[test] fn probe() { assert!(true); }\n");
    repo.commit();
    assert_eq!(repo.scope().packages, ["producer"]);

    repo.write(
        CONSUMER,
        "// consumes ../../producer/tests/probe.rs\nfn main() {}\n",
    );
    let shared = repo.commit();
    repo.write(PRIVATE_TEST, "#[test] fn probe() { assert_eq!(1, 1); }\n");
    repo.commit();
    assert_eq!(repo.scope_from(&shared).packages, ["consumer", "producer"]);
}

#[test]
fn grouped_test_stays_local_unless_consumed_elsewhere() {
    let repo = Repo::new();
    repo.replace(
        "crates/producer/Cargo.toml",
        "edition = \"2021\"\n",
        "edition = \"2021\"\nautotests = false\n\n[[test]]\nname = \"producer_suite\"\npath = \"tests/producer_suite.rs\"\n",
    );
    repo.write(
        "crates/producer/tests/producer_suite.rs",
        "pub mod probe;\n",
    );
    let base = repo.commit();
    repo.write(PRIVATE_TEST, "#[test] fn probe() { assert!(true); }\n");
    repo.commit();
    assert_eq!(repo.scope_from(&base).packages, ["producer"]);

    repo.write(
        CONSUMER,
        "// consumes ../../producer/tests/producer_suite.rs\nfn main() {}\n",
    );
    let shared = repo.commit();
    repo.write(PRIVATE_TEST, "#[test] fn probe() { assert_eq!(1, 1); }\n");
    repo.commit();
    assert_eq!(repo.scope_from(&shared).packages, ["consumer", "producer"]);
}

#[test]
fn docs_rename_and_non_rust_checks() {
    let repo = Repo::new();
    repo.write("docs/plan", "updated\n");
    repo.commit();
    assert_eq!(repo.scope().mode, Mode::Empty);

    repo.git(&["mv", "docs/plan", "unknown.config"]);
    let before_tools = repo.commit();
    assert_eq!(repo.scope().mode, Mode::Full);

    repo.write("README.md", "updated docs\n");
    repo.write("CONTRIBUTING.md", "updated guide\n");
    repo.write("SECURITY.md", "updated policy\n");
    repo.write("docs/reference/notes.md", "updated reference\n");
    repo.write(".githooks/pre-push", "hook\n");
    repo.write("packaging/linux/other.sh", "packaging\n");
    repo.commit();
    let scope = repo.scope_from(&before_tools);
    assert_eq!(scope.mode, Mode::Empty);
    assert_eq!(scope.checks, ["hook", "packaging"]);

    repo.write("packaging/desktop.desktop", "shared resource\n");
    repo.commit();
    assert_eq!(repo.scope_from(&before_tools).mode, Mode::Full);
}

#[test]
fn linux_installer_script_routes_packaging_and_ui_tests() {
    let repo = Repo::new();
    repo.package("ui", "ui", "");
    repo.lock();
    let installer = "packaging/linux/install-release.sh";
    let other_script = "packaging/linux/other.sh";
    repo.write(installer, "# installer\n");
    repo.write(other_script, "# other script\n");
    let base = repo.commit();

    repo.write(installer, "# installer changed\n");
    let installer_change = repo.commit();
    let scope = repo.scope_from(&base);
    assert_eq!(scope.mode, Mode::Packages);
    assert_eq!(scope.packages, ["ui"]);
    assert_eq!(scope.checks, ["packaging"]);
    assert!(scope.has_library);
    assert!(scope.windows_packages.is_empty());
    assert!(scope.replay.is_empty());
    assert!(!scope.replay_only);
    assert!(!scope.models);

    repo.write(other_script, "# other script changed\n");
    repo.commit();
    let scope = repo.scope_from(&installer_change);
    assert_eq!(scope.mode, Mode::Empty);
    assert!(scope.packages.is_empty());
    assert_eq!(scope.checks, ["packaging"]);
}

#[test]
fn release_cache_helper_routes_packaging_checks() {
    let repo = Repo::new();
    repo.package("ui", "ui", "");
    repo.lock();
    let base = repo.commit();

    repo.write(
        ".github/release-cache/linux_abi.py",
        "# native cache compatibility helper\n",
    );
    repo.commit();
    let scope = repo.scope_from(&base);
    assert_eq!(scope.mode, Mode::Empty);
    assert_eq!(scope.checks, ["packaging"]);
}

#[test]
fn package_cache_workflow_routes_packaging_and_routing_checks() {
    let repo = Repo::new();
    repo.package("ui", "ui", "");
    repo.lock();
    let base = repo.commit();

    repo.write(
        ".github/workflows/package-cache.yml",
        "name: package cache\n",
    );
    repo.commit();
    let scope = repo.scope_from(&base);
    assert_eq!(scope.mode, Mode::Empty);
    assert_eq!(scope.checks, ["packaging", "routing"]);
    assert!(scope.packages.is_empty());
}

#[test]
fn routing_sources_and_policy_select_routing_checks() {
    let repo = Repo::new();
    repo.write(
        "xtask/Cargo.toml",
        "[package]\nname = \"xtask\"\nversion.workspace = true\nedition = \"2021\"\n",
    );
    repo.write("xtask/src/main.rs", "fn main() {}\n");
    repo.replace("Cargo.toml", "members = [", "members = [\"xtask\", ");
    repo.lock();
    let base = repo.commit();

    repo.write("xtask/src/routing/replay.rs", "// changed routing helper\n");
    let routed = repo.commit();
    assert_eq!(repo.scope_from(&base).checks, ["routing"]);

    repo.write("xtask/src/checks.rs", "// changed local CI checks\n");
    let updated = repo.commit();
    let scope = repo.scope_from(&routed);
    assert_eq!(scope.mode, Mode::Packages);
    assert_eq!(scope.packages, ["xtask"]);
    assert_eq!(scope.checks, ["routing"]);
    assert_eq!(scope.windows_packages, ["xtask"]);

    repo.write("xtask/src/package/mod.rs", "// changed packaging helper\n");
    repo.write("xtask/src/release/mod.rs", "// changed release helper\n");
    let packaged = repo.commit();
    let scope = repo.scope_from(&updated);
    assert_eq!(scope.packages, ["xtask"]);
    assert_eq!(scope.checks, ["packaging"]);

    repo.write("xtask/tests/fixtures/installer-desktop.sh", "exit 0\n");
    let installer = repo.commit();
    assert_eq!(repo.scope_from(&packaged).checks, ["packaging"]);

    repo.write("xtask/tests/pre_push.rs", "// changed hook test\n");
    let hook = repo.commit();
    let scope = repo.scope_from(&installer);
    assert_eq!(scope.packages, ["xtask"]);
    assert_eq!(scope.checks, ["hook"]);

    repo.write("xtask/tests/support/repo.rs", "// changed Git fixture\n");
    let fixture = repo.commit();
    assert_eq!(repo.scope_from(&hook).checks, ["hook", "packaging"]);

    repo.write(".config/nextest.toml", "updated policy\n");
    repo.commit();
    let scope = repo.scope_from(&fixture);
    assert_eq!(scope.mode, Mode::Full);
    assert_eq!(scope.checks, ["routing"]);
}

#[test]
fn rename_checks_both_owners_and_nul_delimited_paths() {
    let repo = Repo::new();
    let moved = if cfg!(windows) {
        "crates/consumer/src/file with spaces.rs"
    } else {
        "crates/consumer/src/file\nwith newline.rs"
    };
    repo.git(&["mv", PRIVATE_TEST, moved]);
    repo.commit();
    assert_eq!(repo.scope().packages, ["consumer", "producer"]);
}

#[test]
fn uncertain_baseline_or_checkout_falls_back_to_full() {
    let repo = Repo::new();
    for base in ["0".repeat(40), "f".repeat(40)] {
        let scope = repo.scope_from(&base);
        assert_eq!(scope.mode, Mode::Full);
        assert!(scope.models && scope.has_library);
        assert_eq!(scope.checks, ["hook", "packaging", "routing"]);
    }
    repo.git(&["checkout", "-qb", "topic"]);
    repo.write(CONSUMER, "fn main() {} // topic\n");
    let topic = repo.commit();
    assert_eq!(select(repo.root(), &repo.base, &repo.base).mode, Mode::Full);
    repo.git(&["checkout", "-q", "main"]);
    assert_eq!(repo.scope_from(&topic).mode, Mode::Full);

    repo.write("untracked", "dirty checkout\n");
    assert_eq!(repo.scope().mode, Mode::Full);
}

#[test]
fn release_baseline_and_mechanical_version_bump() {
    let repo = Repo::new();
    repo.git(&["tag", "-am", "release", "v1.2.0"]);
    repo.replace("Cargo.toml", "version = \"1.2.0\"", "version = \"1.2.1\"");
    repo.lock();
    repo.write(PRODUCER, "// changed in patch\n");
    let head = repo.commit();
    assert_eq!(
        release::baseline(repo.root(), "1.2.1", None),
        Some(repo.base.clone())
    );
    assert_eq!(
        release::baseline(repo.root(), "v1.2.1", Some(&head)),
        Some(repo.base.clone())
    );
    assert_eq!(
        release::baseline(repo.root(), "1.2.1", Some(&repo.base)),
        None
    );
    for version in ["1.2.2", "1.3.0", "1.2.1-rc.1", "1.2.01"] {
        assert_eq!(release::baseline(repo.root(), version, None), None);
    }
    assert_eq!(repo.scope().mode, Mode::Full);
    assert_eq!(
        select_release(repo.root(), &repo.base, &head, Some("1.2.1")).packages,
        ["consumer", "producer"]
    );

    repo.replace("Cargo.toml", "resolver = \"2\"", "resolver = \"3\"");
    let head = repo.commit();
    assert_eq!(
        select_release(repo.root(), &repo.base, &head, Some("1.2.1")).mode,
        Mode::Full
    );
}

#[test]
fn release_baseline_rejects_shallow_history() {
    let repo = Repo::new();
    repo.write("README.md", "previous release\n");
    repo.commit();
    repo.git(&["tag", "v1.2.0"]);
    repo.write("README.md", "current release\n");
    let head = repo.commit();

    let shallow = tempfile::tempdir().unwrap();
    repo.git(&[
        "clone",
        "--quiet",
        "--no-local",
        "--depth",
        "2",
        repo.root().to_str().unwrap(),
        shallow.path().to_str().unwrap(),
    ]);
    assert_eq!(
        release::baseline(repo.root(), "1.2.1", Some(&head)),
        Some(repo.git(&["rev-parse", "v1.2.0"]))
    );
    assert_eq!(
        release::baseline(shallow.path(), "1.2.1", Some(&head)),
        None
    );
}

#[test]
fn version_only_patch_checks_build_info() {
    let repo = Repo::new();
    repo.package("build-info", "build-info", "");
    repo.lock();
    let base = repo.commit();
    repo.replace("Cargo.toml", "version = \"1.2.0\"", "version = \"1.2.1\"");
    repo.lock();
    let head = repo.commit();
    let scope = select_release(repo.root(), &base, &head, Some("1.2.1"));
    assert_eq!(scope.mode, Mode::Packages);
    assert_eq!(scope.packages, ["build-info"]);
}

#[test]
fn hosted_replay_union_respects_profiles_and_validates_binaries() {
    let nextest = include_str!("../../../.config/nextest.toml");
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    fs::create_dir(root.join(".config")).unwrap();
    fs::write(root.join(".config/nextest.toml"), nextest).unwrap();
    let config: toml::Value = toml::from_str(nextest).unwrap();
    let routine = config["profile"]["corpus-affected"]["default-filter"]
        .as_str()
        .unwrap();
    let allowed = config["profile"]["hosted-ocr"]["default-filter"]
        .as_str()
        .unwrap();
    let hosted = config["profile"]["hosted"]["default-filter"]
        .as_str()
        .unwrap();
    let filter = |replay_targets: &[&str]| {
        let input = json!({"mode": "packages", "replay": replay_targets}).to_string();
        replay::filter(root, input.as_bytes())
    };

    let expression = filter(&["corpus-bench", "recognize/riven_preview"]).unwrap();
    assert!(!expression.contains("default()"));
    assert!(expression.contains(hosted));
    assert!(expression.contains("package(=corpus-bench)"));
    assert!(expression.contains(routine));
    assert!(expression.contains("package(=recognize) & binary(=riven_preview)"));
    assert!(expression.contains(allowed));
    let full = filter(&["corpus-bench/full"]).unwrap();
    assert!(full.contains("package(=corpus-bench)"));
    assert!(!full.contains(routine));
    let overlay = "package(=backends) & test(/^overlay_host::riven_fixture::/)";
    let overlay_only = json!({"mode": "packages", "replay_only": true, "replay": ["backends/overlay_host_riven_fixture"]}).to_string();
    assert_eq!(
        replay::filter(root, overlay_only.as_bytes()).unwrap(),
        overlay
    );
    let ordinary_and_overlay = filter(&["backends/overlay_host_riven_fixture"]).unwrap();
    assert!(ordinary_and_overlay.contains(hosted));
    assert!(ordinary_and_overlay.contains(allowed));
    assert!(ordinary_and_overlay.ends_with(&format!("| ({overlay})")));
    let mixed = filter(&["backends/overlay_host_riven_fixture", "recognize/cycle"]).unwrap();
    assert!(mixed.contains("package(=recognize) & binary(=cycle)"));
    assert!(mixed.ends_with(&format!("| ({overlay})")));
    assert_eq!(filter(&[]).unwrap(), "");
    assert!(filter(&["recognize/x) | all()"]).is_err());
    assert_eq!(
        replay::filter(root, br#"{"mode":"full"}"#.as_slice()).unwrap(),
        ""
    );
}
