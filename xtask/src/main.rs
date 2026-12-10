//! Voidview maintainer commands.
use checks::{affected_ci, cargo_steps, ci_steps, fast_ci_steps, run_steps};
use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod checks;
mod doctor;
mod fetch;
mod file_budget;
mod guardrails;
mod loc;
mod package;
mod process;
mod registry;
mod release;
mod relic_index;
mod scope;

const HELP: &str = "\
Usage: cargo xtask <command>

  doctor [build|ci|release]          Check local prerequisites
  verify [STEP ...]                  Run local Cargo checks
  ci [STEP ...]                      Run the full gate or specific checks
  ci --fast [--base BASE HEAD]       Run routine checks, optionally for a Git range
  scope BASE HEAD [--release-version V]  Show the selected CI coverage
  release bump patch|minor|major [--dry-run]  Prepare Cargo.toml and Cargo.lock for review
  release tag [--dry-run]            Validate main and create the local annotated tag
  release draft --help               Create or resume a verified GitHub release draft
  package --help                    Inspect native archive and smoke-test commands
  fetch-models                      Fetch and verify the pinned recognition models
  loc                               Report source line counts
  relic-index INPUT_DIR OUTPUT      Regenerate the offline relic index

CI steps: models fmt clippy clippy-production file-budget test xvfb deny deps machete
          docs http-builders gitleaks windows sway routing packaging release hook draft installer
";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let root = workspace_root();
    if let Some(status) = scope::run(&root, &args) {
        return status;
    }
    match args.first().map(String::as_str) {
        Some("verify") => {
            // CI checks that the committed lockfile is current; locally cargo may update it.
            let locked = env::var_os("CI").is_some();
            run_steps("verify", &root, cargo_steps(locked), &args[1..])
        }
        Some("ci") if args.get(1).is_some_and(|a| a == "--fast") => {
            match args[2..]
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .as_slice()
            {
                ["--base", base, head] => affected_ci(&root, base, head),
                _ => run_steps("ci", &root, fast_ci_steps(&root), &args[2..]),
            }
        }
        Some("ci") => run_steps("ci", &root, ci_steps(&root), &args[1..]),
        Some("loc") if args.len() == 1 => match loc::run(&root, &mut io::stdout()) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::FAILURE,
            Err(err) => {
                eprintln!("loc: {err}");
                ExitCode::FAILURE
            }
        },
        Some("fetch-models") => {
            let dir = fetch::models_dir(&target_dir(&root));
            let result = match args.get(1).map(String::as_str) {
                None => fetch::fetch_product(&dir, &mut std::io::stdout()),
                _ => Err("usage: cargo xtask fetch-models".to_owned()),
            };
            match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("fetch-models: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("package") => package::run(&root, &args[1..]),
        Some("release") => match release::run(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("release: {error}");
                ExitCode::FAILURE
            }
        },
        Some("doctor") => doctor::run(&root, &args[1..]),
        Some("relic-index") if args.len() == 3 => {
            match relic_index::generate(Path::new(&args[1]), Path::new(&args[2])) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("relic-index: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        None | Some("--help" | "-h" | "help") => {
            print!("{HELP}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{HELP}");
            ExitCode::from(2)
        }
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives one level below the workspace root")
        .to_path_buf()
}

fn target_dir(root: &Path) -> PathBuf {
    env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .map(|dir| {
            if dir.is_absolute() {
                dir
            } else {
                root.join(dir)
            }
        })
        .unwrap_or_else(|| root.join("target"))
}
