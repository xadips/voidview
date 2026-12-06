use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use clap::Args;
use regex::Regex;

use super::{Result, Target, archive, build, command, command_error, layout, set_mode};

#[derive(Args)]
pub(super) struct SmokeArgs {
    #[arg(long)]
    archive: PathBuf,
    #[arg(long)]
    harness: PathBuf,
    /// Empty directory to retain the verified package.
    #[arg(long)]
    extract_dir: Option<PathBuf>,
}

#[derive(Args)]
#[group(skip)]
pub(super) struct LogArgs {
    #[arg(long)]
    archive: PathBuf,
    #[arg(long, required_unless_present = "log_dir", conflicts_with = "log_dir")]
    profile: Option<PathBuf>,
    #[arg(long)]
    log_dir: Option<PathBuf>,
}

pub(super) fn smoke(args: &SmokeArgs) -> Result<()> {
    let (stem, target, expected) = archive::identify(&args.archive)?;
    build::check_archive_tag(expected)?;
    let temp = tempfile::Builder::new()
        .prefix("Voidview release smoke ")
        .tempdir()?;
    let extract_dir = args
        .extract_dir
        .as_deref()
        .map(std::path::absolute)
        .transpose()?
        .unwrap_or_else(|| temp.path().join("extracted package"));
    archive::extract(&args.archive, &extract_dir, stem, target)?;
    let bundle = extract_dir.join(stem);
    let cwd = temp.path().join("unrelated working directory");
    fs::create_dir(&cwd)?;
    let app_dir = target.app_dir(&bundle);
    let desktop = app_dir.join(target.executable("voidview"));
    build::native_format(&desktop, target, true)?;
    build::check_version(&read_version(&desktop, &cwd)?, expected)?;
    let help = desktop_output(&desktop, &cwd, "--help")?;
    if Regex::new(r"(?m)--live-check\b|^\s*check\s{2,}")?.is_match(&help) {
        return Err("voidview was built with development live checks".into());
    }
    let harness = app_dir.join(target.executable("release-model-smoke"));
    layout::copy(&args.harness, &harness, 0o755)?;
    let result = smoke_models(&harness, &cwd, temp.path(), &bundle, target);
    let removed = fs::remove_file(harness);
    result?;
    removed?;
    println!("Verified packaged GUI build identity: {expected}");
    if args.extract_dir.is_some() {
        println!("Verified extracted package: {}", bundle.display());
    }
    Ok(())
}

pub(super) fn read_version(binary: &Path, cwd: &Path) -> Result<String> {
    let output = desktop_output(binary, cwd, "--version")?;
    let line = output.trim_end_matches(['\r', '\n']);
    let Some(version) = line
        .strip_prefix("voidview ")
        .filter(|text| !text.contains(['\r', '\n']))
    else {
        return Err(format!("unexpected voidview --version output: {output:?}").into());
    };
    Ok(version.to_owned())
}

fn desktop_output(binary: &Path, cwd: &Path, arg: &str) -> Result<String> {
    // Use a file so the child can write a full help screen while the parent waits.
    let stdout = tempfile::NamedTempFile::new()?;
    let mut desktop = command(cwd, binary);
    desktop.arg(arg).stdout(stdout.reopen()?);
    run_with_timeout(&mut desktop, Duration::from_secs(30))?;
    Ok(fs::read_to_string(stdout.path())?)
}

fn run_with_timeout(command: &mut Command, timeout: Duration) -> Result<()> {
    let mut child = command.spawn().map_err(|err| command_error(command, err))?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(());
                }
                return Err(command_error(command, status).into());
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                let err = result.err().map_or_else(
                    || format!("timed out after {} seconds", timeout.as_secs()),
                    |err| err.to_string(),
                );
                return Err(command_error(command, err).into());
            }
        }
    }
}

fn smoke_models(
    harness: &Path,
    cwd: &Path,
    temp: &Path,
    bundle: &Path,
    target: Target,
) -> Result<()> {
    let verify = |case: &str| -> Result<()> {
        println!("Checking packaged OCR model: {case}");
        let profile = temp.join(format!("profile {case}"));
        fs::create_dir(&profile)?;
        run_with_timeout(
            command(cwd, harness)
                .env_remove("VOIDVIEW_MODELS_DIR")
                .env_remove("CARGO_TARGET_DIR")
                .env_remove("CARGO_BUILD_BUILD_DIR")
                .env("VOIDVIEW_HOME", profile)
                .env("VOIDVIEW_RELEASE_MODEL_SMOKE", case)
                .args([
                    "--ignored",
                    "--exact",
                    "packaged_reward_model",
                    "--nocapture",
                ]),
            Duration::from_secs(120),
        )
    };
    verify("valid")?;
    let model = bundle.join(layout::model_path("inference.onnx"));
    let original = fs::read(&model)?;
    let Some((&first, remaining)) = original.split_first() else {
        return Err("packaged ONNX model is empty".into());
    };
    let folder = model
        .parent()
        .ok_or("packaged model must have a parent directory")?;
    let result = (|| -> Result<()> {
        fs::remove_file(&model)?;
        verify("missing")?;
        let mut tampered = File::create_new(&model)?;
        use std::io::Write;
        tampered.write_all(&[first ^ 1])?;
        tampered.write_all(remaining)?;
        drop(tampered);
        set_mode(&model, 0o644)?;
        verify("tampered")?;
        if target == Target::Linux {
            fs::write(&model, &original)?;
            set_mode(&model, 0o664)?;
            verify("group-writable")?;
            set_mode(&model, 0o644)?;
            set_mode(folder, 0o775)?;
            verify("group-writable-dir")?;
        }
        Ok(())
    })();
    let restore = (|| -> io::Result<()> {
        set_mode(folder, 0o755)?;
        fs::write(&model, &original)?;
        set_mode(&model, 0o644)
    })();
    result?;
    restore?;
    Ok(())
}

pub(super) fn smoke_log(args: &LogArgs) -> Result<()> {
    let (_, _, expected) = archive::identify(&args.archive)?;
    build::check_archive_tag(expected)?;
    let event = Regex::new(&format!(
        r#"\bvoidview starting version=(?:"{0}"|{0})(?:\s|$)"#,
        regex::escape(expected)
    ))?;
    let directory = match (&args.log_dir, &args.profile) {
        (Some(directory), None) => directory.clone(),
        (None, Some(profile)) => profile.join("state/logs"),
        _ => return Err("specify exactly one of --log-dir and --profile".into()),
    };
    if directory.is_dir() {
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "log")
                && fs::read_to_string(path)?
                    .lines()
                    .any(|line| event.is_match(line))
            {
                println!("Verified packaged GUI startup identity: {expected}");
                return Ok(());
            }
        }
    }
    Err(format!(
        "no Voidview startup record with identity {expected:?} in {}",
        directory.display()
    )
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::Cli;
    use clap::Parser;

    #[test]
    fn startup_identity_matches_the_complete_build_version() {
        let temp = tempfile::tempdir().unwrap();
        let log_dir = temp.path().join("Profile with spaces/state/logs");
        fs::create_dir_all(&log_dir).unwrap();
        let args = LogArgs {
            archive: PathBuf::from(
                "voidview-0.1.0-dev+g123abcd.release-x86_64-unknown-linux-gnu.tar.gz",
            ),
            profile: Some(temp.path().join("Profile with spaces")),
            log_dir: None,
        };
        let log = log_dir.join("voidview.log");
        fs::write(
            &log,
            "voidview starting version=0.1.0-dev+g123abcd.release.more\n",
        )
        .unwrap();
        assert!(smoke_log(&args).is_err());
        for event in [
            "INFO voidview starting version=0.1.0-dev+g123abcd.release profile=\"default\"\n",
            "INFO voidview starting version=\"0.1.0-dev+g123abcd.release\"\n",
        ] {
            fs::write(&log, event).unwrap();
            smoke_log(&args).unwrap();
        }
    }

    #[test]
    fn smoke_log_requires_one_log_location() {
        let args = ["package", "smoke-log", "--archive", "release.zip"];
        assert!(Cli::try_parse_from(args).is_err());
        assert!(Cli::try_parse_from(args.into_iter().chain(["--profile", "dir"])).is_ok());
        assert!(Cli::try_parse_from(args.into_iter().chain(["--log-dir", "dir"])).is_ok());
        assert!(
            Cli::try_parse_from(
                args.into_iter()
                    .chain(["--profile", "dir", "--log-dir", "dir"])
            )
            .is_err()
        );
    }
}
