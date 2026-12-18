//! Shared affected CI routing for local hooks and hosted verification.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use serde::{Deserialize, Serialize};

#[path = "routing/git.rs"]
mod git;
#[path = "routing/release.rs"]
mod release;
#[path = "routing/replay.rs"]
mod replay;
#[path = "routing/workspace.rs"]
mod workspace;

use workspace::Workspace;

const MODEL_PACKAGES: &[&str] = &["backends", "corpus-bench", "recognize"];
const WINDOWS_PACKAGES: &[&str] = &[
    "backends",
    "capture-windows",
    "cli",
    "dbwin",
    "monitor",
    "overlay-windows",
    "platform",
    "ui",
    "windows-privacy",
    "xtask",
];
const WINDOWS_ACQUISITION: &[&str] = &[
    "src/windows_proc.rs",
    "tests/windows_proc.rs",
    "tests/live_windows_proc.rs",
];
const TOOLING_CHECKS: [&str; 3] = ["hook", "packaging", "routing"];
const OVERLAY_FIXTURE: &str = "backends/overlay_host_riven_fixture";
const LINUX_INSTALLER: &str = "packaging/linux/install-release.sh";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Full,
    Empty,
    Packages,
}

#[derive(Debug, Serialize)]
pub struct Scope {
    pub mode: Mode,
    pub packages: Vec<String>,
    pub models: bool,
    pub has_library: bool,
    pub reason: String,
    pub checks: Vec<String>,
    pub windows_packages: Vec<String>,
    pub replay: Vec<String>,
    pub replay_only: bool,
}

impl Scope {
    fn new(mode: Mode, reason: impl Into<String>, checks: BTreeSet<&'static str>) -> Self {
        Self {
            mode,
            packages: Vec::new(),
            models: mode == Mode::Full,
            has_library: mode == Mode::Full,
            reason: reason.into(),
            checks: checks.into_iter().map(str::to_owned).collect(),
            windows_packages: Vec::new(),
            replay: Vec::new(),
            replay_only: false,
        }
    }
}

struct Changes<'a> {
    root: &'a Path,
    base: &'a str,
    head: &'a str,
}

impl Changes<'_> {
    fn private_test(
        &self,
        path: &str,
        owner_root: &Path,
        relative: &Path,
        owner: &str,
        workspace: &Workspace,
    ) -> Result<bool, String> {
        let file = Path::new(path);
        if relative.parent() != Some(Path::new("tests")) || !path.ends_with(".rs") {
            return Ok(false);
        }
        let source = relative
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("invalid test path")?;
        let mut patterns = vec!["-e".into(), source.to_owned()];
        let tests = &workspace.packages[owner].tests;
        if !tests.contains_key(file) {
            // A registered suite can keep its constituent test files beside the harness.
            let suite_name = format!("{}_suite.rs", owner.replace('-', "_"));
            let suite = file.with_file_name(&suite_name);
            let stem = source.strip_suffix(".rs").ok_or("invalid test path")?;
            if !tests.contains_key(&suite) || !module_ident(stem) {
                return Ok(false);
            }
            let declaration = format!("mod {stem};");
            let contents =
                fs::read_to_string(self.root.join(&suite)).map_err(|error| error.to_string())?;
            if !contents
                .lines()
                .any(|line| line.strip_prefix("pub ").unwrap_or(line) == declaration)
            {
                return Ok(false);
            }
            patterns.extend(["-e".into(), suite_name]);
        }
        // Check both endpoints. A test file can also be used as a module or fixture.
        let manifest = owner_root.join("Cargo.toml");
        let manifest = manifest
            .iter()
            .map(|part| part.to_str().ok_or("invalid package manifest path"))
            .collect::<Result<Vec<_>, _>>()?
            .join("/");
        let status = git::command(self.root)
            .args(["grep", "-q", "-F"])
            .args(patterns)
            .args([self.base, self.head, "--", "crates", "xtask"])
            .args([
                format!(":(top,exclude,literal){path}"),
                format!(":(top,exclude,literal){manifest}"),
            ])
            .status()
            .map_err(|error| error.to_string())?;
        match status.code() {
            Some(0) => Ok(false),
            Some(1) => Ok(true),
            _ => Err("cannot check whether integration test is shared".into()),
        }
    }
}

fn module_ident(stem: &str) -> bool {
    let mut chars = stem.chars();
    chars
        .next()
        .is_some_and(|ch| ch == '_' || ch.is_ascii_alphabetic())
        && chars.all(|ch| ch == '_' || ch.is_alphanumeric())
}

fn classify(path: &str, checks: &mut BTreeSet<&'static str>) -> bool {
    if matches!(path, "README.md" | "CONTRIBUTING.md" | "SECURITY.md") {
        return false;
    }
    match path.split('/').next().unwrap_or(path) {
        "docs" => return false,
        ".githooks" => {
            checks.insert("hook");
            return false;
        }
        "packaging" => {
            checks.insert("packaging");
            // Resources and package metadata can affect the shipped application.
            return path == LINUX_INSTALLER
                || !matches!(
                    Path::new(path).extension().and_then(|ext| ext.to_str()),
                    Some("py" | "sh")
                );
        }
        _ => {}
    }
    match path {
        ".github/release-linux.Dockerfile"
        | ".github/release-linux.sh"
        | ".github/release-windows.ps1"
        | ".github/release-windows-update.ps1" => {
            checks.insert("packaging");
            false
        }
        _ if path.starts_with(".github/release-cache/") => {
            checks.insert("packaging");
            false
        }
        "about.toml" => {
            checks.insert("packaging");
            false
        }
        ".github/workflows/release.yml" | ".github/workflows/package-cache.yml" => {
            checks.extend(["packaging", "routing"]);
            false
        }
        "crates/recognize/tests/release_model_smoke.rs" => {
            checks.insert("packaging");
            true
        }
        "xtask/tests/pre_push.rs" => {
            checks.insert("hook");
            true
        }
        "xtask/tests/draft_release.rs"
        | "xtask/tests/fixtures/installer-desktop.sh"
        | "xtask/tests/install_release.rs"
        | "xtask/tests/support/installer.rs"
        | "xtask/tests/support/packaged_desktop.rs"
        | "xtask/tests/release_commands.rs" => {
            checks.insert("packaging");
            true
        }
        _ if path.starts_with("xtask/tests/support/") => {
            checks.extend(["hook", "packaging"]);
            true
        }
        _ if path.starts_with("xtask/src/package/") || path.starts_with("xtask/src/release/") => {
            checks.insert("packaging");
            true
        }
        // Removing the former scripts still exercises their replacement.
        ".github/ci_scope.py"
        | ".github/ci_replay_filter.py"
        | ".github/release-baseline.py"
        | ".github/test_ci_scope.py" => {
            checks.insert("routing");
            false
        }
        ".github/workflows/ci.yml"
        | ".github/workflows/windows.yml"
        | ".config/nextest.toml"
        | ".cargo/config.toml"
        | "rust-toolchain.toml"
        | "xtask/Cargo.toml"
        | "xtask/src/checks.rs"
        | "xtask/src/main.rs"
        | "xtask/src/scope.rs" => {
            checks.insert("routing");
            true
        }
        _ if path.starts_with("xtask/src/routing/") => {
            checks.insert("routing");
            true
        }
        _ => true,
    }
}

fn replay_target(
    root: &Path,
    path: &str,
    relative: &Path,
    owner: &str,
    workspace: &Workspace,
) -> Option<String> {
    match owner {
        "corpus-bench" => Some("corpus-bench".into()),
        "corpus"
            if relative
                .parent()
                .is_some_and(|parent| parent.starts_with("data")) =>
        {
            Some("corpus-bench/full".into())
        }
        "recognize"
            if path != "crates/recognize/tests/release_model_smoke.rs"
                && relative
                    .parent()
                    .is_some_and(|parent| parent.starts_with("tests")) =>
        {
            let binary = workspace.packages[owner]
                .tests
                .get(Path::new(path))
                .filter(|target| replay::valid_binary(target));
            Some(match binary {
                Some(binary) => format!("recognize/{binary}"),
                None => owner.into(),
            })
        }
        "backends"
            if relative == Path::new("src/overlay_host_riven_fixture.rs")
                && root.join(path).is_file() =>
        {
            Some(OVERLAY_FIXTURE.into())
        }
        _ => None,
    }
}

fn route_packages(
    changes: &Changes<'_>,
    paths: &[String],
    workspace: &Workspace,
    version_bump: bool,
    mut checks: BTreeSet<&'static str>,
) -> Result<Scope, String> {
    let mut packages = BTreeSet::new();
    let mut replay = BTreeSet::new();
    let mut windows_packages = BTreeSet::new();
    let mut pending = Vec::new();
    if version_bump && workspace.packages.contains_key("build-info") {
        // Release smoke covers both published versions; build the version resolver too.
        packages.insert("build-info");
    }
    for path in paths {
        if path == LINUX_INSTALLER {
            // The Linux updater tests embed the installer script from outside the crate.
            if !workspace.packages.contains_key("ui") {
                return Err("cannot select Linux installer tests: missing ui package".into());
            }
            packages.insert("ui");
            continue;
        }
        let file = Path::new(path);
        let Some((owner_root, owner)) = workspace.owner(file) else {
            return Ok(Scope::new(
                Mode::Full,
                format!("unowned path changed: {path}"),
                checks,
            ));
        };
        packages.insert(owner);
        let relative = file
            .strip_prefix(owner_root)
            .map_err(|error| error.to_string())?;
        if let Some(target) = replay_target(changes.root, path, relative, owner, workspace) {
            let fixture = target == OVERLAY_FIXTURE;
            replay.insert(target);
            if fixture {
                continue;
            }
        }
        if path.ends_with(".rs")
            && (WINDOWS_PACKAGES.contains(&owner)
                || (owner == "warframe-acquisition"
                    && WINDOWS_ACQUISITION
                        .iter()
                        .any(|entry| relative == Path::new(entry))))
        {
            windows_packages.insert(owner);
        }
        if !changes.private_test(path, owner_root, relative, owner, workspace)? {
            pending.push(owner);
        }
    }
    let mut visited = BTreeSet::new();
    while let Some(owner) = pending.pop() {
        if visited.insert(owner) {
            pending.extend(
                workspace.packages[owner]
                    .dependents
                    .iter()
                    .map(String::as_str),
            );
        }
    }
    packages.extend(visited);
    if packages.is_empty() {
        return Ok(Scope::new(Mode::Empty, "patch version bump only", checks));
    }
    if replay.contains("corpus-bench/full") {
        replay.remove("corpus-bench");
    }
    if packages.contains("x11") {
        checks.insert("xvfb");
    }
    Ok(Scope {
        models: MODEL_PACKAGES
            .iter()
            .any(|package| packages.contains(package)),
        has_library: packages
            .iter()
            .any(|name| workspace.packages[*name].has_library),
        packages: packages.into_iter().map(str::to_owned).collect(),
        windows_packages: windows_packages.into_iter().map(str::to_owned).collect(),
        replay_only: paths.len() == 1 && replay.contains(OVERLAY_FIXTURE),
        replay: replay.into_iter().collect(),
        ..Scope::new(Mode::Packages, "workspace package changes", checks)
    })
}

fn try_select(changes: &Changes<'_>, release_version: Option<&str>) -> Result<Scope, String> {
    let mut checks = BTreeSet::new();
    let mut paths = git::changed_paths(changes.root, changes.base, changes.head)?;
    paths.retain(|path| classify(path, &mut checks));
    if paths.is_empty() {
        return Ok(Scope::new(Mode::Empty, "no Rust inputs changed", checks));
    }
    let mut workspace = None;
    let mut version_bump = false;
    if let Some(version) = release_version.filter(|_| paths.iter().any(|path| path == "Cargo.toml"))
    {
        let info = Workspace::load(changes.root)?;
        version_bump =
            release::is_version_bump(changes.root, changes.base, changes.head, version, &info)?;
        if version_bump {
            paths.retain(|path| !matches!(path.as_str(), "Cargo.toml" | "Cargo.lock"));
        }
        workspace = Some(info);
    }
    if paths
        .iter()
        .any(|path| matches!(path.rsplit('/').next(), Some("Cargo.toml" | "Cargo.lock")))
    {
        return Ok(Scope::new(
            Mode::Full,
            "Cargo manifest, lockfile or build script changed",
            checks,
        ));
    }
    let workspace = match workspace {
        Some(workspace) => workspace,
        None => Workspace::load(changes.root)?,
    };
    if paths.iter().any(|path| {
        let path = Path::new(path);
        workspace.build_scripts.contains(path)
            || (path.file_name().is_some_and(|name| name == "build.rs")
                && path
                    .parent()
                    .is_some_and(|parent| changes.root.join(parent).join("Cargo.toml").is_file()))
    }) {
        return Ok(Scope::new(
            Mode::Full,
            "Cargo manifest, lockfile or build script changed",
            checks,
        ));
    }
    route_packages(changes, &paths, &workspace, version_bump, checks)
}

fn select_release(root: &Path, base: &str, head: &str, release_version: Option<&str>) -> Scope {
    try_select(&Changes { root, base, head }, release_version).unwrap_or_else(|reason| {
        Scope::new(Mode::Full, reason, TOOLING_CHECKS.into_iter().collect())
    })
}

pub fn select(root: &Path, base: &str, head: &str) -> Scope {
    select_release(root, base, head, None)
}

pub fn run(root: &Path, args: &[String]) -> Option<ExitCode> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let output: Result<String, Box<dyn std::error::Error>> = match args.as_slice() {
        ["scope", base, head] => {
            serde_json::to_string(&select(root, base, head)).map_err(Into::into)
        }
        ["scope", base, head, "--release-version", version] => {
            serde_json::to_string(&select_release(root, base, head, Some(version)))
                .map_err(Into::into)
        }
        ["release-baseline", version] => {
            if let Some(previous) = release::baseline(root, version, None) {
                println!("{previous}");
            }
            return Some(ExitCode::SUCCESS);
        }
        ["release-baseline", version, head] => {
            if let Some(previous) = release::baseline(root, version, Some(head)) {
                println!("{previous}");
            }
            return Some(ExitCode::SUCCESS);
        }
        ["replay-filter"] => replay::filter(root, io::stdin().lock()),
        ["scope" | "release-baseline" | "replay-filter", ..] => {
            eprintln!("Usage: cargo xtask scope BASE HEAD [--release-version VERSION]");
            eprintln!("       cargo xtask release-baseline VERSION [HEAD]");
            eprintln!("       cargo xtask replay-filter < scope.json");
            return Some(ExitCode::from(2));
        }
        _ => return None,
    };
    let status = match output
        .and_then(|output| writeln!(io::stdout().lock(), "{output}").map_err(Into::into))
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}: {error}", args[0]);
            ExitCode::FAILURE
        }
    };
    Some(status)
}

#[cfg(test)]
#[path = "routing/tests.rs"]
mod tests;
