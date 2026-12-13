use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use clap::Args;

use super::{
    Result, Target, archive, build, capture, checksum, command, linux_update, run_command,
    windows_update,
};
use crate::release::{check_tag, commit_version};

#[derive(Args)]
pub(super) struct AssembleArgs {
    #[arg(long)]
    tag: Option<String>,
    #[arg(long)]
    commit: String,
    #[arg(long)]
    linux: PathBuf,
    #[arg(long)]
    windows: PathBuf,
    #[arg(long)]
    windows_setup: PathBuf,
    #[arg(long)]
    output_dir: PathBuf,
}

pub(super) fn assemble(root: &Path, args: &AssembleArgs) -> Result<()> {
    let identity = match args.tag.as_deref().filter(|tag| !tag.is_empty()) {
        Some(tag) => check_tag(root, tag, &args.commit)?.to_string(),
        None => rehearsal_identity(root, &args.commit, &args.linux)?,
    };
    let output = std::path::absolute(&args.output_dir)?;
    let temp = archive::staging_dir(&output, ".voidview-assembly-")?;
    let assets = temp.path().join("assets");
    fs::create_dir(&assets)?;
    let mut names = vec![
        verify_input(&args.linux, temp.path(), &assets, &identity, Target::Linux)?,
        verify_input(
            &args.windows,
            temp.path(),
            &assets,
            &identity,
            Target::Windows,
        )?,
        source_asset(root, &args.commit, &identity, temp.path(), &assets)?,
    ];
    let installer = checksum::installer_name(&identity);
    let installer_input = &args.windows_setup;
    if installer_input.file_name().and_then(|name| name.to_str()) != Some(&installer)
        || !installer_input.is_file()
        || fs::metadata(installer_input)?.len() == 0
    {
        return Err(format!(
            "expected Windows installer {installer}: {}",
            installer_input.display()
        )
        .into());
    }
    archive::snapshot(installer_input, &assets.join(&installer))?;
    names.push(installer);
    for (original, alias) in [
        (names[0].clone(), checksum::linux_download_name(&identity)),
        (names[1].clone(), checksum::windows_portable_name(&identity)),
    ] {
        archive::snapshot(&assets.join(original), &assets.join(&alias))?;
        names.push(alias);
    }
    if args.tag.as_ref().is_some_and(|tag| !tag.is_empty()) {
        windows_update::write(&assets, &identity)?;
        names.push(windows_update::FEED.to_owned());
        linux_update::write(&assets, &identity)?;
        names.push(linux_update::FEED.to_owned());
    }
    let (manifest, digests) = checksum::manifest(&assets, &names)?;
    checksum::check_aliases(&digests, &identity)?;
    File::create_new(assets.join("SHA256SUMS"))?.write_all(manifest.as_bytes())?;
    archive::publish_dir(&assets, &output)?;
    println!("Assembled release assets in {}", output.display());
    Ok(())
}

fn rehearsal_identity(root: &Path, commit: &str, linux: &Path) -> Result<String> {
    let version = commit_version(root, commit)?.to_string();
    let head = capture(command(root, "git").args(["rev-parse", "HEAD"]))?;
    let status =
        capture(command(root, "git").args(["--no-optional-locks", "status", "--porcelain"]))?;
    if head.trim() != commit || !status.trim().is_empty() {
        return Err("rehearsal requires a clean checkout of the requested commit".into());
    }
    // Build runners can use different abbreviation lengths when either checkout is shallow.
    let (_, target, identity) = archive::identify(linux)?;
    if target != Target::Linux {
        return Err("expected a Linux archive".into());
    }
    let hash = build::development_suffix(&version, identity)
        .and_then(|suffix| suffix.strip_prefix('g'))
        .and_then(|suffix| suffix.strip_suffix(".release"));
    if !hash.is_some_and(|hash| (7..=64).contains(&hash.len()) && commit.starts_with(hash)) {
        return Err("development archive identity does not match the requested commit".into());
    }
    Ok(identity.to_owned())
}

fn verify_input(
    input: &Path,
    scratch: &Path,
    assets: &Path,
    identity: &str,
    target: Target,
) -> Result<String> {
    let stem = archive::stem(identity, target);
    let name = format!("{stem}{}", target.suffix());
    if input.file_name().and_then(|name| name.to_str()) != Some(&name) || !input.is_file() {
        return Err(format!("expected release archive {name}: {}", input.display()).into());
    }
    // Validate the same copy that is hashed and published, including when a download is replaced
    // while the command is running.
    let asset = assets.join(&name);
    archive::snapshot(input, &asset)?;
    archive::extract(&asset, &scratch.join(target.triple()), &stem, target)?;
    Ok(name)
}

fn source_asset(
    root: &Path,
    commit: &str,
    identity: &str,
    scratch: &Path,
    assets: &Path,
) -> Result<String> {
    let source_tar = scratch.join("source.tar");
    run_command(
        command(root, "git")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .args([
                "archive",
                "--format=tar",
                &format!("--prefix=voidview-{identity}/"),
                commit,
            ])
            .stdout(File::create_new(&source_tar)?),
    )?;
    let name = format!("voidview-{identity}-source.tar.gz");
    archive::gzip_file(&source_tar, &assets.join(&name))?;
    Ok(name)
}

#[cfg(test)]
#[path = "assembly_tests.rs"]
mod tests;
