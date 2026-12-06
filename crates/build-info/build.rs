use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(workspace: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .current_dir(workspace)
        .arg("--no-optional-locks")
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn watch(path: &Path) {
    let path = path.to_string_lossy();
    if !path.contains(['\r', '\n']) {
        println!("cargo:rerun-if-changed={path}");
    }
}

fn watch_checkout(workspace: &Path) {
    // Watch top-level inputs recursively, excluding the workspace root and target directory.
    if let Some(paths) = git(
        workspace,
        &[
            "ls-files",
            "--full-name",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ],
    ) {
        let mut inputs = BTreeSet::new();
        for path in paths.split('\0').filter(|path| !path.is_empty()) {
            if let Some(first) = Path::new(path).components().next() {
                let input = workspace.join(first.as_os_str());
                if input.exists() {
                    inputs.insert(input);
                }
            }
        }
        for input in inputs {
            watch(&input);
        }
    }
    // Linked worktrees keep HEAD and index separately from the shared refs.
    for args in [
        ["rev-parse", "--absolute-git-dir"],
        ["rev-parse", "--git-common-dir"],
    ] {
        if let Some(dir) = git(workspace, &args) {
            let dir = workspace.join(dir);
            for entry in ["HEAD", "index", "refs", "packed-refs"] {
                let path = dir.join(entry);
                if path.exists() {
                    watch(&path);
                }
            }
        }
    }
}

fn development_id(version: &str, revision: &str, dirty: bool, profile: &str) -> String {
    let suffix = if version.contains('+') {
        ".dev.g"
    } else {
        "-dev+g"
    };
    format!(
        "{version}{suffix}{revision}{}.{profile}",
        if dirty { ".dirty" } else { "" }
    )
}

fn main() {
    println!("cargo:rerun-if-env-changed=VOIDVIEW_RELEASE_TAG");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let profile = std::env::var("PROFILE").unwrap();
    let identity = match std::env::var("VOIDVIEW_RELEASE_TAG") {
        Ok(tag) if !tag.is_empty() => {
            assert_eq!(
                tag,
                format!("v{version}"),
                "VOIDVIEW_RELEASE_TAG must match the workspace version"
            );
            assert_eq!(
                profile, "release",
                "VOIDVIEW_RELEASE_TAG requires the release profile"
            );
            version
        }
        Ok(_) | Err(std::env::VarError::NotPresent) => {
            let workspace = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
                .join("../..")
                .canonicalize()
                .unwrap();
            let is_checkout = git(&workspace, &["rev-parse", "--show-toplevel"])
                .and_then(|path| Path::new(&path).canonicalize().ok())
                .is_some_and(|root| root == workspace);
            if is_checkout {
                watch_checkout(&workspace);
            } else {
                watch(Path::new("build.rs"));
            }
            let revision = is_checkout
                .then(|| git(&workspace, &["rev-parse", "--short=7", "HEAD"]))
                .flatten()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".into());
            let dirty = is_checkout
                && git(
                    &workspace,
                    &["status", "--porcelain", "--untracked-files=normal"],
                )
                .is_some_and(|s| !s.is_empty());
            development_id(&version, &revision, dirty, &profile)
        }
        Err(error) => panic!("invalid VOIDVIEW_RELEASE_TAG: {error}"),
    };
    println!("cargo:rustc-env=VOIDVIEW_BUILD_ID={identity}");
}

#[cfg(test)]
mod tests {
    use super::development_id;

    #[test]
    fn preserves_version_suffixes() {
        assert_eq!(
            development_id("1.2.3", "abc1234", true, "debug"),
            "1.2.3-dev+gabc1234.dirty.debug"
        );
        assert_eq!(
            development_id("1.2.3-rc.1", "abc1234", false, "release"),
            "1.2.3-rc.1-dev+gabc1234.release"
        );
        assert_eq!(
            development_id("1.2.3-rc.1+build.2", "abc1234", false, "release"),
            "1.2.3-rc.1+build.2.dev.gabc1234.release"
        );
    }
}
