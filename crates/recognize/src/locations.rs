use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const MODELS_ENV: &str = "VOIDVIEW_MODELS_DIR";

/// The explicit override wins, followed by a present executable-relative bundle, profile
/// models and finally a source checkout when the profile directory is empty.
/// Model files are always verified by the OCR loader.
pub fn ocr_locations(installed: &Path) -> crate::choice::Locations {
    let cwd = std::env::current_dir().ok();
    resolve(
        installed,
        std::env::var_os(MODELS_ENV),
        cwd.as_deref(),
        std::env::var_os("CARGO_TARGET_DIR"),
        std::env::current_exe().ok().as_deref(),
        cfg!(windows),
    )
}

fn resolve(
    installed: &Path,
    models_dir: Option<OsString>,
    cwd: Option<&Path>,
    target_dir: Option<OsString>,
    executable: Option<&Path>,
    windows_layout: bool,
) -> crate::choice::Locations {
    let models = models_dir
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if let Some(dir) = executable.and_then(Path::parent) {
                let candidates = [
                    windows_layout.then(|| dir.join("share/voidview/models")),
                    (!windows_layout
                        || dir
                            .file_name()
                            .is_some_and(|name| name.eq_ignore_ascii_case("bin")))
                    .then(|| dir.join("../share/voidview/models")),
                ];
                for bundle in candidates.into_iter().flatten() {
                    // A dangling symlink or inaccessible entry is still an installed bundle;
                    // the trusted loader must report its failure instead of falling back.
                    match std::fs::symlink_metadata(&bundle) {
                        Ok(_) => return bundle,
                        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                            return bundle;
                        }
                        Err(_) => {}
                    }
                }
            }
            // Do not mask a partially installed or invalid model with the checkout copy.
            let installed_has_entries = match std::fs::read_dir(installed) {
                Ok(mut entries) => entries.next().is_some(),
                Err(error) => error.kind() != std::io::ErrorKind::NotFound,
            };
            if installed_has_entries {
                return installed.to_path_buf();
            }
            let root = cwd.and_then(|cwd| {
                cwd.ancestors().find(|dir| {
                    dir.join("Cargo.toml").is_file()
                        && dir.join("crates/backends/Cargo.toml").is_file()
                        && dir.join("xtask/Cargo.toml").is_file()
                })
            });
            let Some(root) = root else {
                return installed.to_path_buf();
            };
            let target = target_dir
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from)
                .map(|dir| {
                    if dir.is_absolute() {
                        dir
                    } else {
                        root.join(dir)
                    }
                })
                .unwrap_or_else(|| root.join("target"));
            let fetched = target.join("models");
            if fetched.is_dir() {
                fetched
            } else {
                installed.to_path_buf()
            }
        });
    crate::choice::Locations::with_models(models)
}

/// Resolve model locations with controlled inputs for the backend's resolver tests.
#[cfg(feature = "test-support")]
pub fn locations(
    installed: &Path,
    models_dir: Option<OsString>,
    cwd: Option<&Path>,
    target_dir: Option<OsString>,
    executable: Option<&Path>,
    windows_layout: bool,
) -> crate::choice::Locations {
    resolve(
        installed,
        models_dir,
        cwd,
        target_dir,
        executable,
        windows_layout,
    )
}
