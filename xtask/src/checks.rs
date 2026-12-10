//! Select and execute local workspace checks.
use super::{fetch, file_budget, guardrails, registry, scope, target_dir};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

const TAIL_LINES: usize = 15;

type Builtin = fn(&Path, &mut File) -> io::Result<bool>;

pub(super) struct Step {
    name: &'static str,
    program: &'static str,
    args: Vec<OsString>,
    builtin: Option<Builtin>,
    env: &'static [(&'static str, &'static str)],
    /// Skip the step, without failing, when this program is not on PATH.
    needs: Option<&'static str>,
}

fn step(name: &'static str, program: &'static str, args: &[&str]) -> Step {
    Step {
        name,
        program,
        args: args.iter().map(OsString::from).collect(),
        builtin: None,
        env: &[],
        needs: None,
    }
}

fn models_step() -> Step {
    builtin("models", fetch_models)
}

fn builtin(name: &'static str, check: Builtin) -> Step {
    Step {
        builtin: Some(check),
        ..step(name, name, &[])
    }
}

pub(super) fn cargo_steps(locked: bool) -> Vec<Step> {
    let lock: &[&'static str] = if locked { &["--locked"] } else { &[] };
    let with_lock = |head: &[&'static str], tail: &[&'static str]| {
        head.iter()
            .chain(lock)
            .chain(tail)
            .copied()
            .collect::<Vec<_>>()
    };
    vec![
        models_step(),
        step("fmt", "cargo", &["fmt", "--all", "--check"]),
        step(
            "clippy",
            "cargo",
            &with_lock(
                &["clippy", "--workspace", "--all-targets"],
                &["--features=ui/live-checks", "--", "-D", "warnings"],
            ),
        ),
        step(
            "clippy-production",
            "cargo",
            &with_lock(
                &["clippy", "--workspace", "--lib", "--bins"],
                &["--", "-D", "clippy::too_many_lines", "-D", "warnings"],
            ),
        ),
        builtin("file-budget", file_budget::check),
        step(
            "test",
            "cargo",
            &with_lock(
                &["nextest", "run", "--workspace", "--no-fail-fast"],
                &["--features=ui/live-checks"],
            ),
        ),
        Step {
            env: &[("VOIDVIEW_XVFB_SMOKE", "1")],
            needs: Some("Xvfb"),
            ..step(
                "xvfb",
                "cargo",
                &with_lock(&["nextest", "run"], &["-p", "x11", "--run-ignored", "only"]),
            )
        },
        // The fresh registry check owns yank policy. cargo-deny's cached index can otherwise
        // reject a version that has since been restored.
        step(
            "deny",
            "cargo",
            &["deny", "--locked", "check", "--allow", "yanked"],
        ),
    ]
}

/// Checks used for routine alpha pushes. Full `ci` retains all milestone checks.
const FAST_STEPS: [&str; 5] = [
    "fmt",
    "clippy-production",
    "file-budget",
    "deps",
    "http-builders",
];

pub(super) fn ci_steps(root: &Path) -> Vec<Step> {
    let mut gitleaks = step(
        "gitleaks",
        "gitleaks",
        &["git", "--redact", "--no-banner", "--exit-code", "1"],
    );
    gitleaks.args.push(root.into());
    let windows = step(
        "windows",
        "cargo",
        &[
            "xwin",
            "build",
            "--workspace",
            "--all-targets",
            "--features=ui/live-checks",
            "--locked",
            "--target",
            "x86_64-pc-windows-msvc",
        ],
    );
    let sway = Step {
        env: &[("VOIDVIEW_SWAY_SMOKE", "1")],
        needs: Some("sway"),
        ..step(
            "sway",
            "cargo",
            &[
                "nextest",
                "run",
                "--locked",
                "-p",
                "capture-wayland",
                "-p",
                "overlay-wayland",
                "-p",
                "placement",
                "-p",
                "cli",
                "-p",
                "ui",
                "--features=ui/live-checks",
                "--run-ignored",
                "only",
            ],
        )
    };
    let mut all = cargo_steps(true);
    let docs = Step {
        env: &[("RUSTDOCFLAGS", "-D warnings")],
        ..step(
            "docs",
            "cargo",
            &[
                "doc",
                "--workspace",
                "--no-deps",
                "--locked",
                "--keep-going",
            ],
        )
    };
    all.extend([
        builtin("deps", guardrails::dependencies),
        step("machete", "cargo-machete", &["crates", "xtask"]),
        docs,
        builtin("http-builders", guardrails::http_builders),
        gitleaks,
        windows,
        sway,
    ]);
    all.extend(tooling_steps());
    all
}

/// The tooling tests under their own names: the hosted workflows and path-only routing select
/// them by name, where no workspace `nextest` step runs.
fn tooling_steps() -> Vec<Step> {
    let xtask_test = |name: &'static str, selection: &[&str]| {
        let mut args = vec!["test", "--locked", "-p", "xtask"];
        args.extend(selection);
        step(name, "cargo", &args)
    };
    vec![
        xtask_test("routing", &["--bin", "xtask", "scope::tests"]),
        xtask_test("packaging", &["--bin", "xtask", "package::"]),
        xtask_test("release", &["--test", "release_commands"]),
        xtask_test("hook", &["--test", "pre_push", "--", "--ignored"]),
        xtask_test(
            "draft",
            &["--test", "draft_release", "--test", "release_signing"],
        ),
        xtask_test("installer", &["--test", "install_release"]),
    ]
}

pub(super) fn fast_ci_steps(root: &Path) -> Vec<Step> {
    let mut steps = ci_steps(root);
    steps.retain(|s| FAST_STEPS.contains(&s.name));
    steps
}

fn ordinary_test_filter(replay: &[String]) -> Option<String> {
    if replay.iter().any(|target| target == "recognize") {
        return Some("not package(recognize)".into());
    }
    let binaries: Vec<_> = replay
        .iter()
        .filter_map(|target| target.strip_prefix("recognize/"))
        .map(|binary| format!("binary(={binary})"))
        .collect();
    (!binaries.is_empty()).then(|| format!("not (package(recognize) & ({}))", binaries.join(" | ")))
}

fn replay_steps(replay: &[String]) -> Vec<Step> {
    let mut steps = Vec::new();
    let all_recognize = replay.iter().any(|target| target == "recognize");
    let mut recognize = step(
        "replay-recognize",
        "cargo",
        &[
            "nextest",
            "run",
            "--locked",
            "--no-tests=fail",
            "-p",
            "recognize",
        ],
    );
    for replay in replay {
        match replay.as_str() {
            "corpus-bench" | "corpus-bench/full" => steps.push(step(
                "replay-corpus",
                "cargo",
                &[
                    "nextest",
                    "run",
                    "--locked",
                    "--no-tests=fail",
                    "--profile",
                    if replay == "corpus-bench/full" {
                        "default"
                    } else {
                        "corpus-affected"
                    },
                    "-p",
                    "corpus-bench",
                ],
            )),
            "backends/overlay_host_riven_fixture" => steps.push(step(
                "replay-overlay-fixture",
                "cargo",
                &[
                    "nextest",
                    "run",
                    "--locked",
                    "--no-tests=fail",
                    "-p",
                    "backends",
                    "--features",
                    "backends/live-checks",
                    "-E",
                    "test(overlay_host::riven_fixture::)",
                ],
            )),
            target if !all_recognize => {
                if let Some(binary) = target.strip_prefix("recognize/") {
                    recognize.args.extend(["--test".into(), binary.into()]);
                }
            }
            _ => {}
        }
    }
    if all_recognize || recognize.args.iter().any(|arg| arg == "--test") {
        steps.push(recognize);
    }
    steps
}

pub(super) fn affected_ci(root: &Path, base: &str, head: &str) -> ExitCode {
    let scope = scope::select(root, base, head);
    println!("ci: {}", scope.reason);
    if scope.mode == scope::Mode::Empty && scope.checks.is_empty() {
        return ExitCode::SUCCESS;
    }
    if !scope.packages.is_empty() {
        println!("ci: affected packages: {}", scope.packages.join(", "));
    }
    run_steps("ci", root, affected_steps(root, &scope), &[])
}

fn affected_steps(root: &Path, scope: &scope::Scope) -> Vec<Step> {
    let mut steps: Vec<_> = ci_steps(root)
        .into_iter()
        .filter(|_| scope.mode != scope::Mode::Empty)
        .filter_map(|mut step| {
            match step.name {
                "models" if scope.models => return Some(step),
                "xvfb"
                    if scope.mode == scope::Mode::Full
                        || scope.checks.iter().any(|check| check == "xvfb") =>
                {
                    return Some(step);
                }
                "deny" => return Some(step),
                "windows" if scope.mode == scope::Mode::Full => {
                    step.args[1] = "check".into();
                    return Some(step);
                }
                "windows" if !scope.windows_packages.is_empty() => {
                    step.args[1] = "check".into();
                    step.args.retain(|arg| arg != "--workspace");
                    if !scope.windows_packages.iter().any(|p| p == "ui") {
                        step.args.retain(|arg| arg != "--features=ui/live-checks");
                    }
                    for package in &scope.windows_packages {
                        step.args.extend(["-p".into(), package.into()]);
                    }
                    if scope
                        .windows_packages
                        .iter()
                        .any(|p| p == "warframe-acquisition")
                    {
                        step.args
                            .extend(["--features".into(), "warframe-acquisition/live".into()]);
                    }
                    return Some(step);
                }
                "test" if scope.replay_only => return None,
                "test" | "clippy-production" => {}
                name if FAST_STEPS.contains(&name) => return Some(step),
                _ => return None,
            }
            let mut cargo_args = Vec::new();
            if step.name == "test" {
                cargo_args.extend(["--profile".into(), "hosted".into()]);
                if let Some(filter) = ordinary_test_filter(&scope.replay) {
                    cargo_args.extend(["-E".into(), filter.into()]);
                }
                if scope.mode == scope::Mode::Packages {
                    cargo_args.push("--no-tests=pass".into());
                }
            }
            if step.name == "test"
                && scope.mode == scope::Mode::Packages
                && !scope.packages.iter().any(|p| p == "ui")
            {
                step.args.retain(|arg| arg != "--features=ui/live-checks");
            }
            if scope.mode == scope::Mode::Packages {
                step.args
                    .retain(|arg| arg != "--workspace" && (scope.has_library || arg != "--lib"));
                for package in &scope.packages {
                    cargo_args.extend(["-p".into(), package.into()]);
                }
            }
            let separator = step
                .args
                .iter()
                .position(|arg| arg == "--")
                .unwrap_or(step.args.len());
            step.args.splice(separator..separator, cargo_args);
            Some(step)
        })
        .collect();
    steps.extend(replay_steps(&scope.replay));
    steps.extend(tooling_steps().into_iter().filter(|step| {
        scope.checks.iter().any(|name| {
            name == step.name
                || (name == "packaging" && matches!(step.name, "installer" | "draft" | "release"))
        })
    }));
    steps
}

pub(super) fn run_steps(label: &str, root: &Path, all: Vec<Step>, only: &[String]) -> ExitCode {
    let log_dir = target_dir(root).join("test-output");
    if let Err(err) = fs::create_dir_all(&log_dir) {
        eprintln!("{label}: cannot create {}: {err}", log_dir.display());
        return ExitCode::FAILURE;
    }

    if let Some(unknown) = only
        .iter()
        .find(|n| !all.iter().any(|s| s.name == n.as_str()))
    {
        eprintln!("{label}: unknown step `{unknown}`");
        return ExitCode::from(2);
    }

    let width = all.iter().map(|s| s.name.len()).max().unwrap_or(0);
    let mut failed = Vec::new();
    let mut skipped = Vec::new();
    // The tests read the cached models, so selecting `test` also selects `models`.
    let wanted = |name: &str| {
        only.is_empty()
            || only.iter().any(|n| n == name)
            || (name == "models" && only.iter().any(|n| n == "test"))
            || (matches!(name, "draft" | "release" | "installer")
                && only.iter().any(|n| n == "packaging"))
    };
    for step in all.iter().filter(|s| wanted(s.name)) {
        if let Some(program) = step.needs.filter(|p| !on_path(p)) {
            if only.iter().any(|name| name == step.name) {
                println!(
                    "{label}: {:<width$} FAILED (requested check needs `{program}` on PATH)",
                    step.name
                );
                failed.push(step.name);
            } else {
                println!(
                    "{label}: {:<width$} skipped (no `{program}` on PATH)",
                    step.name
                );
                skipped.push(step.name);
            }
            continue;
        }
        let log_path = log_dir.join(format!("{label}-{}.log", step.name));
        let started = Instant::now();
        let outcome = run(root, step, &log_path);
        let secs = started.elapsed().as_secs_f32();
        match outcome {
            Ok(true) => println!("{label}: {:<width$} ok      {secs:>6.1}s", step.name),
            Ok(false) => {
                println!(
                    "{label}: {:<width$} FAILED  {secs:>6.1}s  {}",
                    step.name,
                    log_path.display()
                );
                print_tail(&log_path);
                failed.push(step.name);
            }
            Err(err) => {
                println!(
                    "{label}: {:<width$} ERROR   could not run {}: {err}",
                    step.name, step.program
                );
                failed.push(step.name);
            }
        }
    }

    if !skipped.is_empty() {
        println!("{label}: skipped: {}", skipped.join(", "));
    }
    if failed.is_empty() {
        println!("{label}: selected checks completed");
        ExitCode::SUCCESS
    } else {
        println!("{label}: failed: {}", failed.join(", "));
        ExitCode::FAILURE
    }
}

fn fetch_models(root: &Path, log: &mut File) -> io::Result<bool> {
    let models = fetch::models_dir(&target_dir(root));
    match fetch::fetch_product(&models, log) {
        Ok(()) => Ok(true),
        Err(err) => {
            writeln!(log, "fetch-models: {err}")?;
            Ok(false)
        }
    }
}

fn run(root: &Path, step: &Step, log_path: &Path) -> io::Result<bool> {
    let mut log = File::create(log_path)?;
    if let Some(check) = step.builtin {
        return check(root, &mut log);
    }
    if step.name == "deny" && !registry::check(root, &mut log)? {
        return Ok(false);
    }
    let models = fetch::models_dir(&target_dir(root));
    let status = Command::new(step.program)
        .args(&step.args)
        .current_dir(root)
        .env("CARGO_TERM_COLOR", "never")
        // Model-dependent tests find the cache here and fail, rather than skip, when it is empty.
        .env("VOIDVIEW_MODELS_DIR", &models)
        .env("VOIDVIEW_REQUIRE_MODELS", "1")
        .envs(step.env.iter().copied())
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .status()?;
    Ok(status.success())
}

pub(super) fn on_path(program: &str) -> bool {
    env::var_os("PATH")
        .is_some_and(|path| env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

fn print_tail(log_path: &Path) {
    let Ok(file) = File::open(log_path) else {
        return;
    };
    let lines: Vec<String> = BufReader::new(file).lines().map_while(Result::ok).collect();
    for line in &lines[lines.len().saturating_sub(TAIL_LINES)..] {
        println!("    {line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_ci_keeps_only_the_routine_checks() {
        let steps = fast_ci_steps(Path::new("."));
        let names: Vec<_> = steps.iter().map(|step| step.name).collect();
        assert_eq!(
            names,
            [
                "fmt",
                "clippy-production",
                "file-budget",
                "deps",
                "http-builders"
            ]
        );
        let clippy = &steps[1];
        assert!(clippy.args.iter().any(|arg| arg == "--locked"));
        assert!(
            clippy
                .args
                .iter()
                .any(|arg| arg == "clippy::too_many_lines")
        );
    }

    #[test]
    fn affected_packages_also_check_current_dependency_policy() {
        let scope = scope::Scope {
            mode: scope::Mode::Packages,
            packages: vec!["xtask".into()],
            models: false,
            has_library: false,
            reason: String::new(),
            checks: Vec::new(),
            windows_packages: Vec::new(),
            replay: Vec::new(),
            replay_only: false,
        };
        let steps = affected_steps(Path::new("."), &scope);
        assert_eq!(steps.iter().filter(|step| step.name == "deny").count(), 1);
    }

    #[test]
    fn full_fallback_includes_dependency_policy_and_windows() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let selected = scope::select(root, "bad-base", "bad-head");
        let steps = affected_steps(root, &selected);
        for name in [
            "deny",
            "windows",
            "hook",
            "routing",
            "packaging",
            "draft",
            "installer",
        ] {
            assert_eq!(steps.iter().filter(|s| s.name == name).count(), 1, "{name}");
        }
        let deny = steps.iter().find(|step| step.name == "deny").unwrap();
        assert!(
            deny.args
                .windows(2)
                .any(|args| args == ["--allow", "yanked"])
        );
        let windows = steps.iter().find(|step| step.name == "windows").unwrap();
        assert!(windows.args.iter().any(|arg| arg == "--workspace"));
    }

    #[test]
    fn an_explicitly_requested_unavailable_check_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let unavailable = || Step {
            needs: Some("voidview-no-such-fixture-program"),
            ..step("optional", "unused", &[])
        };
        assert_eq!(
            run_steps("fixture", tmp.path(), vec![unavailable()], &[]),
            ExitCode::SUCCESS
        );
        assert_eq!(
            run_steps(
                "fixture",
                tmp.path(),
                vec![unavailable()],
                &["optional".into()]
            ),
            ExitCode::FAILURE
        );
    }

    #[test]
    fn full_ci_retains_milestone_checks() {
        let steps = ci_steps(Path::new("."));
        let names: Vec<_> = steps.iter().map(|step| step.name).collect();
        assert_eq!(
            names,
            [
                "models",
                "fmt",
                "clippy",
                "clippy-production",
                "file-budget",
                "test",
                "xvfb",
                "deny",
                "deps",
                "machete",
                "docs",
                "http-builders",
                "gitleaks",
                "windows",
                "sway",
                "routing",
                "packaging",
                "release",
                "hook",
                "draft",
                "installer",
            ]
        );
    }
}
