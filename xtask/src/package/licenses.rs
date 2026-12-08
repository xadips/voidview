//! Generate the dependency licence bundle shipped in every package.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use semver::Version;

use super::{Result, Target, capture, command, run_command};

/// File name of the bundle in every package layout.
pub(super) const FILE: &str = "THIRD_PARTY_LICENSES.txt";
/// Fewer bytes than this means the generator silently produced almost nothing.
const MIN_BYTES: usize = 100_000;
/// Older releases skip crates whose licence expression they cannot parse, even with `--fail`.
const MIN_VERSION: Version = Version::new(0, 9, 3);
const INSTALL: &str = "cargo install --locked cargo-about@0.9.3 --features cli";
/// Lets distribution packagers ship a bundle that misses some crates, with a warning.
const ALLOW_MISSING: &str = "VOIDVIEW_ALLOW_MISSING_LICENSES";

/// Write the licence texts and crate list for the desktop binary built for `target`.
///
/// The graph is the desktop package's own, so xtask and development-only crates are excluded.
/// Build-time crates stay in as a deliberate superset.
pub(super) fn generate(root: &Path, target: Target, output: &Path) -> Result<()> {
    let allow_missing = allow_missing(
        std::env::var_os(ALLOW_MISSING).as_deref(),
        std::env::var_os("VOIDVIEW_RELEASE_TAG").as_deref(),
    )?;
    check_tool(root)?;
    // Offline generation reads the licence files from the local registry sources, and
    // cargo-about resolves metadata for every platform, so fetch them all.
    run_command(command(root, "cargo").args([
        "fetch",
        "--locked",
        "--manifest-path",
        "crates/ui/Cargo.toml",
    ]))?;
    let parent = output
        .parent()
        .ok_or("licence output must have a parent directory")?;
    fs::create_dir_all(parent)?;
    let partial = tempfile::Builder::new()
        .prefix(".voidview-licenses-")
        .tempfile_in(parent)?;
    run_command(
        command(root, "cargo")
            .args(["about", "generate", "--locked", "--offline"])
            .args((!allow_missing).then_some("--fail"))
            .args([
                "--config",
                "about.toml",
                "--manifest-path",
                "crates/ui/Cargo.toml",
                "--target",
                target.triple(),
                "--output-file",
            ])
            .arg(partial.path())
            .arg("packaging/about.hbs"),
    )
    .map_err(|err| format!("cargo-about could not generate {FILE}: {err}"))?;
    let bytes = fs::read(partial.path())?;
    verify(&bytes)?;
    let expected = dependency_graph(root, target)?;
    match check_complete(&bytes, &expected) {
        Err(err) if allow_missing => eprintln!("warning: {err} ({ALLOW_MISSING} is set)"),
        result => result?,
    }
    partial
        .persist(output)
        .map_err(|err| format!("write {}: {}", output.display(), err.error))?;
    Ok(())
}

/// Whether `VOIDVIEW_ALLOW_MISSING_LICENSES=1` relaxes the completeness checks. Tagged release
/// builds always require a complete bundle.
fn allow_missing(
    value: Option<&std::ffi::OsStr>,
    release_tag: Option<&std::ffi::OsStr>,
) -> Result<bool> {
    let allow = value.is_some_and(|value| value == "1");
    if allow && release_tag.is_some_and(|tag| !tag.is_empty()) {
        return Err(format!("{ALLOW_MISSING} cannot be used for a tagged release build").into());
    }
    Ok(allow)
}

fn check_tool(root: &Path) -> Result<()> {
    let output = capture(command(root, "cargo").args(["about", "--version"])).map_err(|err| {
        format!(
            "cargo-about {MIN_VERSION} or later is required to bundle dependency licences; \
             install it with `{INSTALL}` ({err})"
        )
    })?;
    let version = output
        .split_whitespace()
        .nth(1)
        .and_then(|text| Version::parse(text).ok())
        .ok_or_else(|| format!("unrecognised cargo-about version output: {output:?}"))?;
    if version < MIN_VERSION {
        return Err(format!(
            "cargo-about {version} is too old: it can silently omit crates. \
             Version {MIN_VERSION} or later is required; install it with `{INSTALL}`"
        )
        .into());
    }
    Ok(())
}

/// Registry and git crates linked into `ui` for `target`, as `name version`.
///
/// Mirrors `about.toml`: normal and build dependencies with the features `ui` itself enables,
/// no development dependencies, and no workspace or other path packages.
fn dependency_graph(root: &Path, target: Target) -> Result<BTreeSet<String>> {
    let output = capture(command(root, "cargo").args([
        "tree",
        "--locked",
        "-p",
        "ui",
        "--target",
        target.triple(),
        "-e",
        "normal,build",
        "--prefix",
        "none",
        "--format",
        "{p}",
    ]))?;
    Ok(graph_from_tree(&output))
}

fn graph_from_tree(tree: &str) -> BTreeSet<String> {
    tree.lines()
        .filter_map(|line| {
            let line = line.trim_end().trim_end_matches(" (*)");
            let (name, rest) = line.split_once(" v")?;
            let (version, source) = rest.split_once(' ').unwrap_or((rest, ""));
            // Workspace and other path packages print their directory.
            let local = source
                .split(" (")
                .any(|part| part.trim_start_matches('(').starts_with('/') || part.contains(":\\"));
            (!local).then(|| format!("{name} {version}"))
        })
        .collect()
}

/// Require every crate in the dependency graph to appear in the generated bundle.
fn check_complete(bytes: &[u8], expected: &BTreeSet<String>) -> Result<()> {
    let text = String::from_utf8_lossy(bytes);
    let listed: BTreeSet<&str> = text
        .lines()
        .filter_map(|line| line.strip_prefix("  - "))
        .collect();
    let missing: Vec<_> = expected
        .iter()
        .filter(|entry| !listed.contains(entry.as_str()))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "{FILE} omits {} dependencies: {}",
            missing.len(),
            missing.join(", ")
        )
        .into());
    }
    Ok(())
}

/// Reject output that cannot be a complete bundle.
pub(super) fn verify(bytes: &[u8]) -> Result<()> {
    let text = std::str::from_utf8(bytes).map_err(|_| format!("{FILE} is not UTF-8"))?;
    if bytes.len() < MIN_BYTES
        || !text.contains("[MIT]")
        || !text.contains("[Apache-2.0]")
        || !text.contains("[GPL-3.0-only]")
        || text.contains("&quot;")
    {
        return Err(format!("{FILE} is incomplete: generated {} bytes", bytes.len()).into());
    }
    Ok(())
}

/// Copy a bundle generated earlier, for builds where `cargo-about` is not available.
pub(super) fn adopt(from: &Path, to: &Path) -> Result<()> {
    verify(&fs::read(from).map_err(|err| format!("read {}: {err}", from.display()))?)?;
    super::layout::copy(from, to, 0o644)
}

/// A minimal bundle that passes `verify`, for packaging tests that do not run cargo-about.
#[cfg(test)]
pub(super) fn fixture() -> Vec<u8> {
    let mut text = "[MIT] [Apache-2.0] [GPL-3.0-only]\nUsed by:\n  - fixture 1.0.0\n".to_owned();
    text.push_str(&"-".repeat(MIN_BYTES));
    text.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_or_unfamiliar_output_is_rejected() {
        assert!(verify(b"").unwrap_err().to_string().contains("incomplete"));
        let text = String::from_utf8(fixture()).unwrap();
        verify(text.as_bytes()).unwrap();
        assert!(verify(format!("{text}&quot;").as_bytes()).is_err());
        assert!(verify(&[0xff; MIN_BYTES]).is_err());
    }

    #[test]
    fn every_graph_crate_must_be_listed() {
        let tree = "ui v0.1.0 (/work/crates/ui)\n\
                    a v1.0.0\n\
                    macros v0.3.0 (proc-macro)\n\
                    a v1.0.0 (*)\n\
                    git-dep v2.0.0 (https://example.invalid/repo#abc)\n\
                    local v0.1.0 (/work/crates/local) (*)\n\
                    win v0.1.0 (C:\\work\\win)\n";
        let expected = graph_from_tree(tree);
        assert_eq!(
            expected,
            BTreeSet::from([
                "a 1.0.0".to_owned(),
                "git-dep 2.0.0".to_owned(),
                "macros 0.3.0".to_owned()
            ])
        );
        let listed =
            b"Used by:\n  - a 1.0.0\n  - git-dep 2.0.0\n  - macros 0.3.0\n  - extra 9.0.0\n";
        check_complete(listed, &expected).unwrap();
        let error = check_complete(b"Used by:\n  - a 1.0.0\n  - git-dep 2.0.1\n", &expected)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("omits 2 dependencies: git-dep 2.0.0, macros 0.3.0"),
            "{error}"
        );
    }

    #[test]
    fn missing_licences_are_allowed_only_outside_tagged_releases() {
        let some = |text: &'static str| Some(std::ffi::OsStr::new(text));
        assert!(!allow_missing(None, None).unwrap());
        assert!(!allow_missing(some("0"), some("v1.2.3")).unwrap());
        assert!(allow_missing(some("1"), None).unwrap());
        assert!(allow_missing(some("1"), some("")).unwrap());
        let error = allow_missing(some("1"), some("v1.2.3")).unwrap_err();
        assert!(error.to_string().contains("tagged release"), "{error}");
    }

    #[test]
    fn generation_names_the_missing_tool_or_covers_each_target() {
        let root = crate::workspace_root();
        let present = capture(command(&root, "cargo").args(["about", "--version"])).is_ok();
        if !present {
            assert!(
                std::env::var_os("VOIDVIEW_REQUIRE_CARGO_ABOUT").is_none(),
                "VOIDVIEW_REQUIRE_CARGO_ABOUT is set but cargo-about is not installed"
            );
            eprintln!("skipped: cargo-about is not installed");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        for target in [Target::Linux, Target::Windows] {
            let output = temp.path().join(target.triple()).join(FILE);
            generate(&root, target, &output).unwrap();
            let text = fs::read_to_string(output).unwrap();
            assert!(text.contains("Used by:"));
            assert!(text.contains("  - serde "));
            // The packaging tool is not part of the shipped binary.
            assert!(!text.contains("  - xtask "));
        }
    }
}
