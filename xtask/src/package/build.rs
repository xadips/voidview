use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use memchr::memmem;
use recognize::models::PPOCR_V6_TINY;
use regex::Regex;
use serde::Deserialize;

use super::{
    BuildArgs, PackageArgs, Result, Target, archive, capture, command, layout, run_command,
};

const BUILD_ARGS: [&str; 3] = ["--locked", "-p", "ui"];

pub(super) fn build(root: &Path, args: &BuildArgs) -> Result<()> {
    let target_dir = std::path::absolute(&args.target_dir)?;
    let target = args.native.target;
    let paths = forbidden_paths(
        root,
        [&target_dir].into_iter().chain(&args.native.forbid_paths),
    )?;
    let features = capture(command(root, "cargo").arg("tree").args(BUILD_ARGS).args([
        "--target",
        target.triple(),
        "-e",
        "normal,build,features",
    ]))?;
    if features.contains("feature \"live-checks\"") {
        return Err("unexpected release feature \"live-checks\"".into());
    }
    let mut cargo = command(root, "cargo");
    cargo
        .arg("build")
        .args(BUILD_ARGS)
        .args(["--release", "--target", target.triple(), "--target-dir"])
        .arg(&target_dir)
        .args(["--bin", "voidview"]);
    run_command(release_env(&mut cargo, &paths))?;
    let binary = target_dir
        .join(target.triple())
        .join("release")
        .join(target.executable("voidview"));
    native_format(&binary, target, true)?;
    scan_binary(&binary, &paths)?;
    let inspect = match target {
        Target::Linux => "readelf -d and readelf --version-info",
        Target::Windows => "dumpbin /DEPENDENTS and dumpbin /IMPORTS",
    };
    println!(
        "Built {}. Inspect linkage with {inspect}, then run the native extracted-archive smoke.",
        target.triple()
    );
    Ok(())
}

pub(super) fn build_smoke(root: &Path, args: &BuildArgs) -> Result<()> {
    let target_dir = std::path::absolute(&args.target_dir)?;
    let target = args.native.target;
    let paths = forbidden_paths(
        root,
        [&target_dir].into_iter().chain(&args.native.forbid_paths),
    )?;
    // Keep development dependencies out of the shipped GUI's Cargo invocation.
    let mut cargo = command(root, "cargo");
    cargo
        .args([
            "test",
            "--locked",
            "--release",
            "--target",
            target.triple(),
            "--target-dir",
        ])
        .arg(target_dir)
        .args([
            "-p",
            "recognize",
            "--test",
            "release_model_smoke",
            "--no-run",
            "--message-format=json-render-diagnostics",
        ]);
    let output = capture(release_env(&mut cargo, &paths))?;
    let mut executables = Vec::new();
    for line in output.lines() {
        let event: serde_json::Value = serde_json::from_str(line)?;
        if event["reason"] == "compiler-artifact"
            && event["target"]["name"] == "release_model_smoke"
            && let Some(executable) = event["executable"].as_str()
        {
            executables.push(PathBuf::from(executable));
        }
    }
    let [executable] = executables.as_slice() else {
        return Err("expected one release model test executable".into());
    };
    native_format(executable, target, false)?;
    println!("{}", executable.display());
    Ok(())
}

pub(super) fn package(root: &Path, args: &PackageArgs) -> Result<()> {
    let version = ui_version(root)?;
    let target = args.native.target;
    let output_dir = std::path::absolute(&args.output_dir)?;
    let bin_dir = std::path::absolute(&args.bin_dir)?;
    fs::create_dir_all(&output_dir)?;
    let paths = forbidden_paths(
        root,
        [&bin_dir].into_iter().chain(&args.native.forbid_paths),
    )?;
    let stage = tempfile::Builder::new()
        .prefix(".voidview-stage-")
        .tempdir_in(&output_dir)?;
    let app_dir = target.app_dir(stage.path());
    let name = target.executable("voidview");
    let binary = app_dir.join(&name);
    layout::copy(&bin_dir.join(name), &binary, 0o755)?;
    native_format(&binary, target, true)?;
    verify_currency_art(root, &binary)?;
    scan_binary(&binary, &paths)?;
    let gui_version = super::smoke::read_version(&binary, stage.path())?;
    let archive_id = package_identity(&version, &gui_version)?;
    let licenses = match &args.licenses {
        Some(path) => std::path::absolute(path)?,
        None => {
            let path = stage.path().join(".licenses").join(super::licenses::FILE);
            super::licenses::generate(root, target, &path)?;
            path
        }
    };
    layout::stage_assets(root, stage.path(), target, &licenses)?;
    // The bundle is staged in the archive layout; drop the scratch copy.
    let _ = fs::remove_dir_all(stage.path().join(".licenses"));
    stage_models(stage.path())?;
    let stem = archive::stem(&archive_id, target);
    let filename = format!("{stem}{}", target.suffix());
    let staged_archive = stage.path().join(&filename);
    archive::write(&staged_archive, stage.path(), &stem, target)?;
    let destination = output_dir.join(filename);
    fs::rename(staged_archive, &destination)?;
    println!("{}", destination.display());
    Ok(())
}

fn ui_version(root: &Path) -> Result<String> {
    #[derive(Deserialize)]
    struct Metadata {
        packages: Vec<Package>,
    }
    #[derive(Deserialize)]
    struct Package {
        name: String,
        version: String,
    }
    let output = capture(command(root, "cargo").args([
        "metadata",
        "--locked",
        "--no-deps",
        "--format-version",
        "1",
    ]))?;
    let metadata: Metadata = serde_json::from_str(&output)?;
    metadata
        .packages
        .into_iter()
        .find(|package| package.name == "ui")
        .map(|package| package.version)
        .ok_or_else(|| "workspace metadata is missing the desktop package".into())
}

pub(super) fn development_suffix<'a>(version: &str, identity: &'a str) -> Option<&'a str> {
    let separator = if version.contains('+') {
        ".dev."
    } else {
        "-dev+"
    };
    identity.strip_prefix(version)?.strip_prefix(separator)
}

fn package_identity(version: &str, gui_version: &str) -> Result<String> {
    static DEVELOPMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^g(?:[0-9a-f]{7,64}|unknown)(?:\.dirty)?\.release$").unwrap()
    });
    if let Some(tag) = release_tag() {
        verify_release_tag(version, &tag)?;
        check_version(gui_version, version)?;
        return Ok(version.to_owned());
    }
    if !development_suffix(version, gui_version).is_some_and(|suffix| DEVELOPMENT.is_match(suffix))
    {
        return Err(format!("unexpected development build identity: {gui_version:?}").into());
    }
    Ok(gui_version.to_owned())
}

fn release_tag() -> Option<String> {
    env::var_os("VOIDVIEW_RELEASE_TAG")
        .filter(|tag| !tag.is_empty())
        .map(|tag| tag.to_string_lossy().into_owned())
}

pub(super) fn check_archive_tag(identity: &str) -> Result<()> {
    if let Some(tag) = release_tag() {
        verify_release_tag(identity, &tag)?;
    }
    Ok(())
}

fn verify_release_tag(identity: &str, tag: &str) -> Result<()> {
    if tag.strip_prefix('v') != Some(identity) {
        return Err(
            format!("archive identity {identity:?} does not match release tag {tag:?}").into(),
        );
    }
    Ok(())
}

pub(super) fn check_version(actual: &str, expected: &str) -> Result<()> {
    if actual != expected {
        return Err(format!("voidview build identity {actual:?} differs from {expected:?}").into());
    }
    Ok(())
}

pub(super) fn native_format(path: &Path, target: Target, desktop: bool) -> Result<()> {
    let mut binary = File::open(path)?;
    let label = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    let invalid = || format!("{label} is not an x86-64 {} executable", target.triple());
    let mut header = [0; 64];
    read_header(&mut binary, &mut header, &invalid)?;
    match target {
        Target::Linux if header[..6] != *b"\x7fELF\x02\x01" || header[18..20] != *b"\x3e\x00" => {
            Err(invalid().into())
        }
        Target::Linux => Ok(()),
        Target::Windows => {
            if header[..2] != *b"MZ" {
                return Err(invalid().into());
            }
            let offset = u32::from_le_bytes(header[60..64].try_into()?);
            binary.seek(SeekFrom::Start(u64::from(offset)))?;
            let mut pe = [0; 94];
            read_header(&mut binary, &mut pe, &invalid)?;
            if pe[..6] != *b"PE\x00\x00\x64\x86" {
                return Err(invalid().into());
            }
            if desktop && (pe[24..26] != *b"\x0b\x02" || pe[92..94] != *b"\x02\x00") {
                return Err(format!("{label} is not a Windows GUI subsystem executable").into());
            }
            Ok(())
        }
    }
}

fn read_header(file: &mut File, bytes: &mut [u8], invalid: &impl Fn() -> String) -> Result<()> {
    match file.read_exact(bytes) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Err(invalid().into()),
        Err(err) => Err(err.into()),
    }
}

fn forbidden_paths<'a>(
    root: &Path,
    extra: impl IntoIterator<Item = &'a PathBuf>,
) -> Result<BTreeMap<String, &'static str>> {
    let cargo = env::var_os("CARGO_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|dir| dir.join(".cargo")))
        .ok_or("cannot locate Cargo home")?;
    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let sysroot = capture(command(root, rustc).args(["--print", "sysroot"]))?;
    let mut candidates = vec![
        (root.to_path_buf(), "/source/voidview"),
        (cargo, "/source/cargo"),
        (PathBuf::from(sysroot.trim()), "/source/rust"),
    ];
    if let Some(workspace) = env::var_os("GITHUB_WORKSPACE").filter(|dir| !dir.is_empty()) {
        candidates.push((PathBuf::from(workspace), "/source/voidview"));
    }
    candidates.extend(
        extra
            .into_iter()
            .cloned()
            .map(|path| (path, "/source/build")),
    );
    let mut paths = BTreeMap::new();
    for (path, replacement) in candidates {
        let absolute = std::path::absolute(&path)?;
        let canonical = path.canonicalize().unwrap_or_else(|_| absolute.clone());
        for path in [absolute, canonical] {
            let text = path.to_string_lossy();
            let without_extended_prefix = text.strip_prefix(r"\\?\").unwrap_or(&text);
            let unc = without_extended_prefix
                .strip_prefix(r"UNC\")
                .map(|remote| format!(r"\\{remote}"));
            let normalized = unc.as_deref().unwrap_or(without_extended_prefix);
            for variant in [text.as_ref(), normalized, &normalized.replace('\\', "/")] {
                if variant.len() >= 4 {
                    paths.entry(variant.to_owned()).or_insert(replacement);
                }
            }
        }
    }
    Ok(paths)
}

fn release_env<'a>(command: &'a mut Command, paths: &BTreeMap<String, &str>) -> &'a mut Command {
    // rustc applies the last matching prefix. Put narrower paths after their parents.
    let mut ordered: Vec<_> = paths.iter().collect();
    ordered.sort_by_key(|(prefix, _)| (prefix.len(), *prefix));
    let flags = ordered
        .into_iter()
        .map(|(prefix, replacement)| format!("--remap-path-prefix={prefix}={replacement}"))
        .collect::<Vec<_>>()
        .join("\x1f");
    command
        .env("CARGO_ENCODED_RUSTFLAGS", flags)
        .env("CARGO_PROFILE_RELEASE_DEBUG", "0")
        .env("CARGO_PROFILE_RELEASE_STRIP", "symbols")
}

fn scan_binary(path: &Path, forbidden: &BTreeMap<String, &str>) -> Result<()> {
    let mut data = fs::read(path)?;
    data.make_ascii_lowercase();
    for prefix in forbidden.keys() {
        for variant in [
            prefix.clone(),
            prefix.replace('/', "\\"),
            prefix.replace('\\', "/"),
        ] {
            let lower = variant.to_ascii_lowercase();
            let wide: Vec<_> = lower.encode_utf16().flat_map(u16::to_le_bytes).collect();
            if memmem::find(&data, lower.as_bytes()).is_some()
                || memmem::find(&data, &wide).is_some()
            {
                return Err(format!("build path leak in {}: {prefix}", path.display()).into());
            }
        }
    }
    Ok(())
}

fn verify_currency_art(root: &Path, path: &Path) -> Result<()> {
    let bytes = fs::read(path)?;
    for name in ["platinum.svg", "ducats.svg"] {
        let artwork = fs::read(root.join("crates/overlay/assets").join(name))?;
        if memmem::find(&bytes, &artwork).is_none() {
            return Err(format!("missing embedded {name} in {}", path.display()).into());
        }
    }
    Ok(())
}

fn stage_models(stage: &Path) -> Result<()> {
    if let Some(model_cache) = env::var_os("VOIDVIEW_MODELS_DIR").filter(|dir| !dir.is_empty()) {
        let model_cache = PathBuf::from(model_cache).join(PPOCR_V6_TINY.dir_name);
        for file in PPOCR_V6_TINY.files {
            let source = model_cache.join(file.name);
            if source.is_file() {
                layout::copy(&source, &stage.join(layout::model_path(file.name)), 0o644)?;
            }
        }
    }
    // Verify the copies themselves and fetch either pin if it was absent or invalid.
    crate::fetch::fetch_product(&stage.join(layout::MODEL_ROOT), &mut io::stdout())
        .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_requires_gui_pe32_plus() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("voidview.exe");
        let mut pe = [0; 64 + 94];
        pe[..2].copy_from_slice(b"MZ");
        pe[60..64].copy_from_slice(&64_u32.to_le_bytes());
        pe[64..70].copy_from_slice(b"PE\x00\x00\x64\x86");
        pe[88..90].copy_from_slice(b"\x0b\x02");
        pe[156..158].copy_from_slice(b"\x02\x00");
        fs::write(&path, pe).unwrap();
        native_format(&path, Target::Windows, true).unwrap();
        pe[156] = 3;
        fs::write(&path, pe).unwrap();
        native_format(&path, Target::Windows, false).unwrap();
        assert!(
            native_format(&path, Target::Windows, true)
                .unwrap_err()
                .to_string()
                .contains("Windows GUI subsystem")
        );
        pe[156] = 2;
        pe[89] = 1;
        fs::write(&path, pe).unwrap();
        assert!(
            native_format(&path, Target::Windows, true)
                .unwrap_err()
                .to_string()
                .contains("Windows GUI subsystem")
        );
    }

    #[test]
    fn desktop_requires_both_embedded_assets() {
        let root = crate::workspace_root();
        let assets = root.join("crates/overlay/assets");
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("voidview");
        let platinum = fs::read(assets.join("platinum.svg")).unwrap();
        let ducats = fs::read(assets.join("ducats.svg")).unwrap();
        fs::write(&binary, [&platinum[..], &ducats[..]].concat()).unwrap();
        verify_currency_art(&root, &binary).unwrap();
        for (missing, present) in [("platinum.svg", ducats), ("ducats.svg", platinum)] {
            fs::write(&binary, present).unwrap();
            assert!(
                verify_currency_art(&root, &binary)
                    .unwrap_err()
                    .to_string()
                    .contains(missing)
            );
        }
    }

    #[test]
    fn build_paths_are_checked_in_ascii_and_utf16() {
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("voidview.exe");
        let forbidden = BTreeMap::from([("c:/example/Checkout".to_owned(), "/source/voidview")]);
        fs::write(&binary, b"unrelated").unwrap();
        scan_binary(&binary, &forbidden).unwrap();
        for bytes in [
            b"C:/example/checkout/ui/main.rs".to_vec(),
            r"C:\EXAMPLE\Checkout\ui\main.rs"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect(),
        ] {
            fs::write(&binary, bytes).unwrap();
            assert!(
                scan_binary(&binary, &forbidden)
                    .unwrap_err()
                    .to_string()
                    .contains("build path leak")
            );
        }
    }
}
