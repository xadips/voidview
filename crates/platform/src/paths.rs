//! Resolve Voidview's own directories without reading other applications' directories.

use std::ffi::OsString;
use std::fs::DirBuilder;
use std::io;
use std::path::{Path, PathBuf};

#[path = "paths/privacy.rs"]
mod privacy;
pub use privacy::account_database_is_private;
#[cfg(windows)]
pub use privacy::{
    LocalDirectoryGuard, create_private_export, hold_local_directory, open_local_import,
    validate_export_path,
};

pub const APP_ID: &str = "io.github.xadips.voidview";
pub const APP_DIR: &str = "voidview";
/// When set and non-empty, every directory lives under it (`config`, `data`, `cache`, `state`).
pub const HOME_ENV: &str = "VOIDVIEW_HOME";

/// A stable OS-user directory for coordinating the shared Market keyring entry.
#[cfg(target_os = "linux")]
pub fn market_lock_dir() -> io::Result<PathBuf> {
    let user = nix::unistd::User::from_uid(nix::unistd::Uid::effective())
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "OS user has no home directory"))?;
    private_market_lock_dir(user.dir.join(".voidview-market-lock"))
}

#[cfg(windows)]
pub fn market_lock_dir() -> io::Result<PathBuf> {
    let directory = dirs::data_local_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no local data directory"))?
        .join("VoidviewMarketLock");
    private_market_lock_dir(directory)
}

#[cfg(any(target_os = "linux", windows))]
fn private_market_lock_dir(directory: PathBuf) -> io::Result<PathBuf> {
    create_private_dir(&directory)?;
    if !account_database_is_private(&directory.join("storage.lock")) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Market lock directory is not private",
        ));
    }
    Ok(directory)
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn market_lock_dir() -> io::Result<PathBuf> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Market keyring unavailable",
    ))
}

#[derive(Debug, thiserror::Error)]
pub enum PathsError {
    #[error("the platform has no {0} directory")]
    NoBaseDir(&'static str),
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
    pub state: PathBuf,
}

/// The platform base directories, before `voidview` is joined.
#[derive(Debug, Clone, Default)]
struct BaseDirs {
    config: Option<PathBuf>,
    data: Option<PathBuf>,
    cache: Option<PathBuf>,
    /// `None` on Windows and macOS, where the local data directory stands in.
    state: Option<PathBuf>,
    data_local: Option<PathBuf>,
}

impl BaseDirs {
    fn system() -> Self {
        Self {
            config: dirs::config_dir(),
            data: dirs::data_dir(),
            cache: dirs::cache_dir(),
            state: dirs::state_dir(),
            data_local: dirs::data_local_dir(),
        }
    }
}

impl Paths {
    /// Resolves from `VOIDVIEW_HOME` when set, otherwise from the platform directories.
    pub fn resolve() -> Result<Self, PathsError> {
        Self::resolve_with(std::env::var_os(HOME_ENV))
    }

    /// `resolve` with the `VOIDVIEW_HOME` value passed in; an empty value counts as unset.
    pub fn resolve_with(home: Option<OsString>) -> Result<Self, PathsError> {
        match home.filter(|home| !home.is_empty()) {
            Some(home) => {
                let root = std::path::absolute(&home).map_err(|source| PathsError::Io {
                    path: PathBuf::from(home),
                    source,
                })?;
                Ok(Self::under(root))
            }
            None => Self::from_base(BaseDirs::system()),
        }
    }

    fn from_base(base: BaseDirs) -> Result<Self, PathsError> {
        let app = |dir: Option<PathBuf>, what| {
            dir.map(|dir| dir.join(APP_DIR))
                .ok_or(PathsError::NoBaseDir(what))
        };
        Ok(Self {
            config: app(base.config, "config")?,
            data: app(base.data, "data")?,
            cache: app(base.cache, "cache")?,
            state: app(base.state.or(base.data_local), "state")?,
        })
    }

    /// The `VOIDVIEW_HOME` layout rooted at `root`.
    pub fn under(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();
        Self {
            config: root.join("config"),
            data: root.join("data"),
            cache: root.join("cache"),
            state: root.join("state"),
        }
    }

    /// Where live checks write their results for the current working directory.
    pub fn live_checks_dir(&self) -> PathBuf {
        match std::env::current_dir() {
            Ok(cwd) => self.live_checks_dir_from(&cwd),
            Err(_) => self.state.join("live-checks"),
        }
    }

    fn live_checks_dir_from(&self, cwd: &Path) -> PathBuf {
        if cwd.join("Cargo.toml").is_file()
            && cwd.join("crates/ui/Cargo.toml").is_file()
            && cwd.join("crates/cli/Cargo.toml").is_file()
        {
            cwd.join("target/live-checks")
        } else {
            self.state.join("live-checks")
        }
    }

    /// Written by the runtime's `SetupFile`.
    pub fn setup_file(&self) -> PathBuf {
        self.config.join("setup.json")
    }

    pub fn database(&self) -> PathBuf {
        self.data.join("voidview.sqlite3")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.state.join("logs")
    }

    pub fn crash_dir(&self) -> PathBuf {
        self.state.join("crashes")
    }

    pub fn thumbnails_dir(&self) -> PathBuf {
        self.cache.join("thumbnails")
    }

    /// The OCR models, one directory per model set (`recognize::models`).
    pub fn models_dir(&self) -> PathBuf {
        self.data.join("models")
    }

    /// Creates every directory, owner-only (0700) on Unix. Existing directories keep their mode.
    pub fn ensure(&self) -> Result<(), PathsError> {
        for dir in [
            &self.config,
            &self.data,
            &self.cache,
            &self.state,
            &self.logs_dir(),
            &self.crash_dir(),
            &self.thumbnails_dir(),
            &self.models_dir(),
        ] {
            create_private_dir(dir).map_err(|source| PathsError::Io {
                path: dir.clone(),
                source,
            })?;
        }
        Ok(())
    }
}

pub(crate) fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_checks_use_runtime_working_directory_or_state() {
        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("checkout");
        std::fs::create_dir_all(checkout.join("crates/ui")).unwrap();
        std::fs::create_dir_all(checkout.join("crates/cli")).unwrap();
        for file in [
            "Cargo.toml",
            "crates/ui/Cargo.toml",
            "crates/cli/Cargo.toml",
        ] {
            std::fs::write(checkout.join(file), "").unwrap();
        }
        let paths = Paths::under(dir.path().join("home"));
        assert_eq!(
            paths.live_checks_dir_from(&checkout),
            checkout.join("target/live-checks")
        );
        assert_eq!(
            paths.live_checks_dir_from(dir.path()),
            paths.state.join("live-checks")
        );
        assert_eq!(
            paths.live_checks_dir_from(&checkout.join("crates/ui")),
            paths.state.join("live-checks")
        );
    }

    #[test]
    fn layout_under_a_root() {
        let paths = Paths::under("/r");
        assert_eq!(paths.config, Path::new("/r/config"));
        assert_eq!(paths.data, Path::new("/r/data"));
        assert_eq!(paths.cache, Path::new("/r/cache"));
        assert_eq!(paths.state, Path::new("/r/state"));
        assert_eq!(paths.setup_file(), Path::new("/r/config/setup.json"));
        assert_eq!(paths.database(), Path::new("/r/data/voidview.sqlite3"));
        assert_eq!(paths.logs_dir(), Path::new("/r/state/logs"));
        assert_eq!(paths.crash_dir(), Path::new("/r/state/crashes"));
        assert_eq!(paths.thumbnails_dir(), Path::new("/r/cache/thumbnails"));
        assert_eq!(paths.models_dir(), Path::new("/r/data/models"));
    }

    #[test]
    fn home_override_wins_and_empty_counts_as_unset() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::resolve_with(Some(root.path().into())).unwrap();
        assert_eq!(paths, Paths::under(root.path()));
        assert_eq!(
            Paths::resolve_with(Some(OsString::new())).unwrap(),
            Paths::resolve_with(None).unwrap()
        );
    }

    #[test]
    fn relative_home_becomes_absolute() {
        let paths = Paths::resolve_with(Some("rel".into())).unwrap();
        assert!(paths.config.is_absolute());
        assert!(paths.config.ends_with("rel/config"));
    }

    #[test]
    fn system_dirs_are_joined_with_the_app_dir() {
        let paths = Paths::resolve_with(None).unwrap();
        for dir in [&paths.config, &paths.data, &paths.cache, &paths.state] {
            assert_eq!(dir.file_name().unwrap(), APP_DIR, "{}", dir.display());
        }
    }

    #[test]
    fn state_falls_back_to_the_local_data_dir() {
        let base = BaseDirs {
            config: Some("/roaming".into()),
            data: Some("/roaming".into()),
            cache: Some("/local".into()),
            state: None,
            data_local: Some("/local".into()),
        };
        let paths = Paths::from_base(base).unwrap();
        assert_eq!(paths.config, Path::new("/roaming/voidview"));
        assert_eq!(paths.data, Path::new("/roaming/voidview"));
        assert_eq!(paths.cache, Path::new("/local/voidview"));
        assert_eq!(paths.state, Path::new("/local/voidview"));
    }

    #[test]
    fn missing_base_dir_is_an_error() {
        assert!(matches!(
            Paths::from_base(BaseDirs::default()),
            Err(PathsError::NoBaseDir("config"))
        ));
    }

    #[test]
    fn ensure_creates_every_directory() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path().join("nested"));
        paths.ensure().unwrap();
        paths.ensure().unwrap();
        for dir in [
            &paths.config,
            &paths.data,
            &paths.cache,
            &paths.state,
            &paths.logs_dir(),
            &paths.crash_dir(),
            &paths.thumbnails_dir(),
            &paths.models_dir(),
        ] {
            assert!(dir.is_dir(), "{}", dir.display());
        }
    }

    #[cfg(unix)]
    #[test]
    fn ensure_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path().join("home"));
        paths.ensure().unwrap();
        for dir in [
            &paths.state,
            &paths.logs_dir(),
            &paths.thumbnails_dir(),
            &paths.models_dir(),
        ] {
            let mode = dir.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{}", dir.display());
        }
    }
}
