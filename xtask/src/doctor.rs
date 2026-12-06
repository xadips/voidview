//! Check prerequisites without installing software or changing Git configuration.
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

fn available(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(target_os = "linux")]
fn has_libclang() -> bool {
    fn has_library(path: &Path) -> bool {
        let is_lib = |p: &Path| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
                name.starts_with("libclang.so")
                    || (name.starts_with("libclang-") && name.contains(".so"))
            })
        };
        if path.is_file() {
            return is_lib(path);
        }
        path.read_dir()
            .is_ok_and(|entries| entries.flatten().any(|entry| is_lib(&entry.path())))
    }
    if let Some(path) = std::env::var_os("LIBCLANG_PATH") {
        return has_library(Path::new(&path));
    }
    if let Ok(output) = Command::new("llvm-config").arg("--libdir").output()
        && output.status.success()
        && has_library(Path::new(String::from_utf8_lossy(&output.stdout).trim()))
    {
        return true;
    }
    Command::new("ldconfig")
        .arg("-p")
        .output()
        .is_ok_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .filter_map(|line| line.rsplit_once(" => "))
                    .any(|(_, path)| has_library(Path::new(path)))
        })
}

#[derive(Clone, Copy, PartialEq)]
enum Purpose {
    Build,
    Ci,
    Release,
}

// Program, version arguments, display name and setup hint.
const CI_TOOLS: &[(&str, &[&str], &str, &str)] = &[
    (
        "cargo",
        &["nextest", "--version"],
        "cargo-nextest",
        "install cargo-nextest",
    ),
    (
        "cargo",
        &["deny", "--version"],
        "cargo-deny",
        "install cargo-deny",
    ),
    (
        "cargo-machete",
        &["--version"],
        "cargo-machete",
        "install cargo-machete",
    ),
    ("gitleaks", &["version"], "gitleaks", "install gitleaks"),
    (
        "bash",
        &["--version"],
        "Bash",
        "needed for release tooling tests",
    ),
];

pub fn run(root: &Path, args: &[String]) -> ExitCode {
    let purpose = match args {
        [] => Purpose::Build,
        [s] if s == "build" => Purpose::Build,
        [s] if s == "ci" => Purpose::Ci,
        [s] if s == "release" => Purpose::Release,
        _ => {
            eprintln!("usage: cargo xtask doctor [build|ci|release]");
            return ExitCode::from(2);
        }
    };
    let mut missing = 0;
    let mut report = |ok: bool, label: &str, hint: &str| {
        if ok {
            println!("  ok       {label}");
        } else {
            println!("  missing  {label} ({hint})");
            missing += 1;
        }
    };
    report(available("git", &["--version"]), "Git", "install git");
    report(
        available("cargo", &["--version"]),
        "Cargo",
        "use the pinned Rust toolchain",
    );
    #[cfg(target_os = "linux")]
    for lib in [
        "libpipewire-0.3",
        "xkbcommon",
        "fontconfig",
        "wayland-client",
    ] {
        report(
            available("pkg-config", &["--exists", lib]),
            lib,
            "install the development package and pkg-config",
        );
    }
    #[cfg(target_os = "linux")]
    report(
        has_libclang(),
        "libclang",
        "install the Clang development library for bindgen or set LIBCLANG_PATH",
    );
    if purpose != Purpose::Build {
        let hooks = Command::new("git")
            .current_dir(root)
            .args(["config", "--get", "core.hooksPath"])
            .output();
        report(
            hooks.is_ok_and(|o| {
                o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == ".githooks"
            }),
            "pre-push hook",
            "git config core.hooksPath .githooks",
        );
        for &(command, args, label, hint) in CI_TOOLS {
            report(available(command, args), label, hint);
        }
        #[cfg(target_os = "linux")]
        {
            report(
                available("cargo", &["xwin", "--version"]),
                "cargo-xwin",
                "install cargo-xwin for the Windows cross-build",
            );
            for tool in ["Xvfb", "sway"] {
                println!(
                    "  {:8} {tool} (optional private compositor checks)",
                    if super::checks::on_path(tool) {
                        "ok"
                    } else {
                        "absent"
                    }
                );
            }
        }
    }
    if purpose == Purpose::Release {
        report(
            available("gh", &["--version"]),
            "GitHub CLI",
            "install gh to dispatch and inspect hosted releases",
        );
    }
    if missing == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
