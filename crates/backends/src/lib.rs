//! Construct runtime backends with one request pacer shared by market and item data. Debug-only
//! `VOIDVIEW_PROC_ROOT` and `VOIDVIEW_HOME` overrides isolate tests from the user's game and logs.

pub mod account_profiles;
pub mod arbitrations;
pub mod collection;
mod crafting;
mod dataset_freshness;
mod kiosk_poller;
pub mod market;
mod ocr_text;
#[cfg(any(target_os = "linux", windows))]
pub mod overlay_host;
mod public_catalog;
mod public_drops;
mod public_relics;
mod regular_file;
mod reward_session;
#[cfg(any(target_os = "linux", windows))]
mod riven_chat_preview;
#[cfg(any(target_os = "linux", windows))]
mod riven_overlay;
pub mod rivens;
pub mod screen;
pub mod setup;
mod storage_lease;
#[cfg(test)]
mod test_fixtures;
#[cfg(test)]
mod test_models;
pub mod worldstate;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use collection::{LiveInventory, LiveItemData};
use market::LiveMarket;
use monitor::discovery::Env;
use monitor::{LogMonitor, Procfs};
use net::RequestPacer;
use platform::paths::{HOME_ENV, Paths};
use rivens::LiveRivenData;
use runtime::market::{MarketBackend, PresenceConnector, PresenceLink};
use runtime::worldstate::{NoWorldstate, WorldstateBackend};
use runtime::{Backends, CancelToken, MonitorBackend, ObservationSink, Secret, SecretError};
use screen::Screen;
use setup::SetupFile;
use warframe_status::Presence;
use worldstate::LiveWorldstate;

#[cfg(target_os = "linux")]
mod overlay_host_sway;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(target_os = "linux")]
mod portal_gnome;
#[cfg(target_os = "linux")]
mod portal_niri;
#[cfg(target_os = "linux")]
mod portal_niri_lease;
#[cfg(target_os = "linux")]
mod x11_session;

/// Debug-only process root override used by isolated tests.
pub const PROC_ROOT_ENV: &str = "VOIDVIEW_PROC_ROOT";

/// Files an import leaves next to the database; they hold the same private data.
pub use local_store::import_backup_files;

/// OCR model directory override.
pub use recognize::locations::MODELS_ENV;

/// Resolve the OCR model location for the active profile.
pub fn ocr_locations(paths: &Paths) -> recognize::choice::Locations {
    recognize::locations::ocr_locations(&paths.models_dir())
}

/// Whether both are absent or both point at the same allocation.
pub(crate) fn same_arc<T>(left: &Option<Arc<T>>, right: &Option<Arc<T>>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => Arc::ptr_eq(left, right),
        (None, None) => true,
        _ => false,
    }
}

#[cfg(test)]
fn locations(
    paths: &Paths,
    models_dir: Option<OsString>,
    cwd: Option<&Path>,
    target_dir: Option<OsString>,
    executable: Option<&Path>,
    windows_layout: bool,
) -> recognize::choice::Locations {
    recognize::locations::locations(
        &paths.models_dir(),
        models_dir,
        cwd,
        target_dir,
        executable,
        windows_layout,
    )
}

/// Which game monitor a session runs with.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Monitor {
    /// Observe process presence and `EE.log` as the access mode allows.
    Log,
    /// Observe nothing; keeps fake sessions, live checks and market commands isolated.
    Idle,
}

/// Worldstate polling and cache policy.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WorldstateSource {
    /// No requests; the slice stays empty.
    #[default]
    None,
    /// Poll without a persistent cache; disabled offline.
    Live,
    /// Use validated cache; offline reads the saved generation.
    LiveCached,
}

#[derive(Clone, Debug)]
pub struct Options {
    /// Disable network and keyring access; read item data from cache only.
    pub offline: bool,
    pub monitor: Monitor,
    /// Process root for inventory and monitor access (`/proc` in production).
    pub proc_root: PathBuf,
    /// Debug-only home override for log discovery; absent means the system home.
    pub home: Option<OsString>,
    /// Worldstate polling policy.
    pub worldstate: WorldstateSource,
    #[cfg(target_os = "linux")]
    desktop_portal: Option<Arc<portal::DesktopPortal>>,
}

impl Options {
    pub fn new(monitor: Monitor, offline: bool) -> Self {
        Self {
            offline,
            monitor,
            proc_root: PathBuf::from("/proc"),
            home: None,
            worldstate: WorldstateSource::None,
            #[cfg(target_os = "linux")]
            desktop_portal: None,
        }
    }

    /// Build options with debug-only process-root and home overrides from the environment.
    pub fn from_env(monitor: Monitor, offline: bool) -> Self {
        Self {
            proc_root: proc_root(),
            home: std::env::var_os(HOME_ENV),
            ..Self::new(monitor, offline)
        }
    }

    #[must_use]
    pub fn with_worldstate(mut self, worldstate: WorldstateSource) -> Self {
        self.worldstate = worldstate;
        self
    }

    /// Keep a desktop app's capture selection shared by its runtime and overlay host.
    #[must_use]
    pub fn with_desktop_capture(self) -> Self {
        #[cfg(target_os = "linux")]
        {
            let mut options = self;
            if !x11_session::selected() {
                options.desktop_portal = portal::DesktopPortal::for_session();
            }
            options
        }
        #[cfg(not(target_os = "linux"))]
        self
    }

    fn screen(&self, private_window: bool) -> Screen {
        #[cfg(target_os = "linux")]
        if let Some(portal) = &self.desktop_portal {
            return Screen::portal(Arc::clone(portal));
        }
        #[cfg(any(target_os = "linux", windows))]
        if private_window {
            return Screen::private_window();
        }
        Screen::production()
    }

    /// The worldstate backend without a cache path, for callers that do not use `build`.
    #[cfg(test)]
    pub fn worldstate_backend(&self) -> Arc<dyn WorldstateBackend> {
        self.worldstate_backend_at(None)
    }

    fn worldstate_backend_at(&self, cache: Option<&Path>) -> Arc<dyn WorldstateBackend> {
        match (self.worldstate, self.offline, cache) {
            (WorldstateSource::LiveCached, false, Some(dir)) => {
                Arc::new(LiveWorldstate::new().with_cache(dir))
            }
            (WorldstateSource::LiveCached, true, Some(dir)) => {
                Arc::new(LiveWorldstate::offline(dir))
            }
            (WorldstateSource::Live | WorldstateSource::LiveCached, false, _) => {
                Arc::new(LiveWorldstate::new())
            }
            _ => Arc::new(NoWorldstate),
        }
    }

    #[must_use]
    pub fn with_proc_root(mut self, proc_root: impl Into<PathBuf>) -> Self {
        self.proc_root = proc_root.into();
        self
    }
}

/// Observes nothing and returns when cancelled.
struct IdleMonitor;

impl MonitorBackend for IdleMonitor {
    fn run(&self, _sink: ObservationSink, cancel: &CancelToken) {
        while cancel.sleep(Duration::from_secs(86_400)) {}
    }
}

/// The home directory and environment the log monitor looks for `EE.log` under.
///
/// Release builds, and debug builds without `VOIDVIEW_HOME`, use this user's home and
/// environment. In a debug build `VOIDVIEW_HOME` stands in for the home directory with an empty
/// environment, so a test never discovers the real `EE.log`.
fn monitor_config(voidview_home: Option<OsString>) -> monitor::Config {
    match voidview_home.filter(|home| !home.is_empty()) {
        Some(home) if cfg!(debug_assertions) => {
            let root = std::path::absolute(&home).unwrap_or_else(|_| PathBuf::from(home));
            monitor::Config::new(root, Env::new())
        }
        _ => monitor::Config::system(),
    }
}

/// Build a monitor that reads only the supplied process root.
fn monitor_with(
    kind: Monitor,
    proc_root: &Path,
    config: monitor::Config,
) -> Arc<dyn MonitorBackend> {
    match kind {
        Monitor::Idle => Arc::new(IdleMonitor),
        Monitor::Log => {
            let log = LogMonitor::new(config);
            if proc_root == Path::new("/proc") {
                Arc::new(log)
            } else {
                Arc::new(log.with_probe(Procfs::new(proc_root)))
            }
        }
    }
}

#[derive(Debug)]
struct NoLink;

impl PresenceLink for NoLink {
    fn committed(&self) -> Option<Presence> {
        None
    }

    fn set(&self, _status: Presence) {}
}

struct NoPresence;

impl PresenceConnector for NoPresence {
    fn connect(&self, _token: &Secret, _initial: Presence) -> Arc<dyn PresenceLink> {
        Arc::new(NoLink)
    }
}

/// A market with no keyring and no way out: nothing is read from the user's keyring and nothing
/// is sent.
fn offline_market() -> LiveMarket {
    LiveMarket::with_parts(
        Err(SecretError("offline run".into())),
        Box::new(warframe_market::NullTransport),
        Arc::new(NoPresence),
    )
}

/// The `/proc` directory to inspect. In debug builds, `VOIDVIEW_PROC_ROOT` overrides it for
/// tests; in release builds it is ignored and one warning is printed to stderr.
pub fn proc_root() -> PathBuf {
    if let Some(root) = std::env::var_os(PROC_ROOT_ENV).filter(|root| !root.is_empty()) {
        if cfg!(debug_assertions) {
            return PathBuf::from(root);
        }
        eprintln!("{PROC_ROOT_ENV} is ignored in release builds");
    }
    PathBuf::from("/proc")
}

/// Failure to construct a backend or select the installed reward model.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("cannot acquire profile storage lease: {0}")]
    StorageLease(#[source] std::io::Error),
    #[error("cannot open the local store: {0}")]
    Store(#[source] runtime::BackendError),
    #[error("{} (models: {})", reward_model_message(.source), .path.display())]
    RewardModel {
        #[source]
        source: recognize::OcrError,
        path: PathBuf,
    },
}

fn reward_model_message(error: &recognize::OcrError) -> String {
    match error {
        recognize::OcrError::ModelMissing => {
            runtime::reward_session::ReadError::ModelMissing.to_string()
        }
        _ => error.to_string(),
    }
}

/// Hold an exclusive lease while clearing profile data or caches.
pub fn exclusive_storage_lease(data: &Path) -> std::io::Result<std::fs::File> {
    storage_lease::exclusive(data)
}

/// Hold a public cache's stable writer lock while maintaining its known files.
pub fn lock_public_cache(directory: &Path) -> std::io::Result<std::fs::File> {
    worldstate::cache_lock(directory).ok_or_else(|| {
        std::io::Error::other("cache lock unavailable; close other Voidview sessions and retry")
    })
}

/// Verify that the reward OCR assets can be selected without opening a capture session.
/// The engine is still created on the capture worker when a reward screen appears.
pub fn check_reward_models(paths: &Paths) -> Result<(), BuildError> {
    let at = ocr_locations(paths);
    reward_session::check_models(&at).map_err(|source| BuildError::RewardModel {
        source,
        path: at.models,
    })
}

/// The `EE.cfg` next to the `EE.log` the monitor with `config` would follow.
fn ee_cfg_resolver(config: monitor::Config) -> impl Fn() -> Option<PathBuf> + Send + Sync {
    move || {
        monitor::discovery::resolve(&config.home, &config.env)
            .map(|log| log.path.with_file_name("EE.cfg"))
    }
}

pub fn build(paths: &Paths, options: &Options) -> Result<Backends, BuildError> {
    let data = std::fs::canonicalize(&paths.data).map_err(BuildError::StorageLease)?;
    #[cfg(windows)]
    let _local_data =
        platform::paths::hold_local_directory(&data).map_err(BuildError::StorageLease)?;
    let config = std::fs::canonicalize(&paths.config).map_err(BuildError::StorageLease)?;
    let mut leases = vec![storage_lease::runtime(&data).map_err(BuildError::StorageLease)?];
    if config != data {
        leases.push(storage_lease::runtime(&config).map_err(BuildError::StorageLease)?);
    }
    let catalog_dir = paths.cache.join("catalog");
    let prices_dir = paths.cache.join("prices");
    let rivens_dir = paths.cache.join("rivens");
    let pacer = RequestPacer::new();
    let (items, market): (LiveItemData, Arc<dyn MarketBackend>) = if options.offline {
        (
            LiveItemData::offline(catalog_dir, prices_dir),
            Arc::new(offline_market()),
        )
    } else {
        (
            LiveItemData::new(catalog_dir, prices_dir).with_pacer(pacer.clone()),
            Arc::new(
                LiveMarket::new(pacer)
                    .with_public_set_cache(paths.cache.join("market-set-details")),
            ),
        )
    };
    let proc_root = options.proc_root.as_path();
    let rivens = if options.offline {
        LiveRivenData::offline(rivens_dir)
    } else {
        LiveRivenData::new(rivens_dir)
    };
    let inventory = LiveInventory::managed(&data, items, leases)
        .map_err(BuildError::Store)?
        .with_rivens(rivens)
        .with_proc_root(proc_root);
    let setup = SetupFile::new(paths.setup_file()).with_proc_root(proc_root);
    #[cfg(target_os = "linux")]
    let setup = setup.with_portal(options.desktop_portal.clone());
    let monitor_config = monitor_config(options.home.clone());
    let screen = || {
        Arc::new(
            options
                .screen(false)
                .with_ee_cfg(ee_cfg_resolver(monitor_config.clone())),
        )
    };
    let reward_screen = screen();
    let kiosk_screen = screen();
    Ok(Backends {
        access: Arc::new(setup),
        inventory: Arc::new(inventory),
        market,
        monitor: monitor_with(options.monitor, proc_root, monitor_config),
        worldstate: options.worldstate_backend_at(Some(&paths.cache.join("worldstate"))),
        arbitrations: if matches!(options.worldstate, WorldstateSource::LiveCached) {
            Arc::new(arbitrations::LiveArbitrations::new(
                paths.cache.join("arbitrations"),
                options.offline,
            ))
        } else {
            Arc::new(runtime::arbitrations::NoArbitrations)
        },
        reward_session: reward_session::backend(&reward_screen, paths, options),
        kiosk_poller: kiosk_poller::backend(&kiosk_screen, paths, options),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_backends_hold_the_profile_until_they_are_dropped() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::under(temp.path());
        paths.ensure().unwrap();
        let options = Options::new(Monitor::Idle, true).with_proc_root(temp.path());

        let first = build(&paths, &options).unwrap();
        let other = Paths::under(temp.path().join("other"));
        other.ensure().unwrap();
        let same_config = Paths {
            config: paths.config.clone(),
            ..other.clone()
        };
        let same_data = Paths {
            data: paths.data.clone(),
            ..other
        };
        for overlapping in [&same_config, &same_data] {
            assert!(
                matches!(build(overlapping, &options), Err(BuildError::StorageLease(error))
                if error.kind() == std::io::ErrorKind::WouldBlock)
            );
        }
        assert!(
            matches!(build(&paths, &options), Err(BuildError::StorageLease(error))
            if error.kind() == std::io::ErrorKind::WouldBlock)
        );
        drop(first);
        assert!(build(&paths, &options).is_ok());
    }

    #[test]
    fn the_monitor_home_follows_voidview_home_only_in_debug_builds() {
        let config = monitor_config(Some(OsString::from("/tmp/voidview-test-home")));
        if cfg!(debug_assertions) {
            assert_eq!(config.home, Path::new("/tmp/voidview-test-home"));
        } else {
            assert_eq!(config.home, monitor::Config::system().home);
        }
    }

    #[test]
    fn without_voidview_home_the_monitor_uses_the_system_home() {
        for unset in [None, Some(OsString::new())] {
            assert_eq!(monitor_config(unset).home, monitor::Config::system().home);
        }
    }

    #[test]
    fn model_locations_preserve_override_and_installed_precedence_with_checkout_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path().join("app"));
        let checkout = dir.path().join("checkout");
        for file in [
            "Cargo.toml",
            "crates/backends/Cargo.toml",
            "xtask/Cargo.toml",
        ] {
            let file = checkout.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        let fetched = checkout.join("target/models");
        std::fs::create_dir_all(&fetched).unwrap();
        std::fs::create_dir_all(paths.models_dir()).unwrap();
        let at = |override_dir: Option<&str>, cwd: Option<&Path>, target: Option<&str>| {
            locations(
                &paths,
                override_dir.map(OsString::from),
                cwd,
                target.map(OsString::from),
                None,
                false,
            )
            .models
        };
        assert_eq!(at(None, Some(&checkout), None), fetched);
        assert_eq!(at(None, None, None), paths.models_dir());
        assert_eq!(
            at(Some("/explicit"), Some(&checkout), None),
            Path::new("/explicit")
        );
        let external = dir.path().join("custom/models");
        std::fs::create_dir_all(&external).unwrap();
        assert_eq!(
            at(
                None,
                Some(&checkout),
                Some(dir.path().join("custom").to_str().unwrap())
            ),
            external
        );
        std::fs::write(paths.models_dir().join("installed"), "").unwrap();
        assert_eq!(at(None, Some(&checkout), None), paths.models_dir());
    }

    #[test]
    fn model_preflight_error_reports_path_and_retains_source() {
        let error = BuildError::RewardModel {
            source: recognize::OcrError::ModelMissing,
            path: PathBuf::from("bundle path/models"),
        };
        assert!(error.to_string().contains("bundle path/models"));
        assert!(matches!(
            error,
            BuildError::RewardModel {
                source: recognize::OcrError::ModelMissing,
                ..
            }
        ));
    }

    #[test]
    fn bundled_model_priority_and_verification_do_not_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path().join("profile"));
        let bin = dir.path().join("release/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let executable = bin.join("voidview");
        let bundle = bin.join("../share/voidview/models");
        std::fs::create_dir_all(paths.models_dir()).unwrap();
        std::fs::write(paths.models_dir().join("present"), "").unwrap();
        let resolve = |explicit: Option<OsString>| {
            locations(&paths, explicit, None, None, Some(&executable), false)
        };
        assert_eq!(resolve(None).models, paths.models_dir());
        std::fs::create_dir_all(&bundle).unwrap();
        assert_eq!(resolve(None).models, bundle);
        assert_eq!(resolve(Some(OsString::new())).models, bundle);
        assert_eq!(
            resolve(Some(OsString::from("override"))).models,
            Path::new("override")
        );
        assert!(matches!(
            reward_session::check_models(&resolve(None)),
            Err(recognize::OcrError::ModelMissing)
        ));
        let model = bundle.join(recognize::models::PPOCR_V6_TINY.dir_name);
        std::fs::create_dir_all(&model).unwrap();
        for file in recognize::models::PPOCR_V6_TINY.files {
            std::fs::write(model.join(file.name), b"corrupt").unwrap();
        }
        assert!(reward_session::check_models(&resolve(None)).is_err());
        std::fs::remove_dir_all(&bundle).unwrap();
        std::fs::write(&bundle, "not a directory").unwrap();
        assert_eq!(resolve(None).models, bundle);
        assert!(reward_session::check_models(&resolve(None)).is_err());
    }

    #[test]
    fn windows_root_and_legacy_bundles_select_and_verify_their_paths() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path().join("profile"));
        let root = dir.path().join("release");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let bundle = root.join("share/voidview/models");
        // A missing root bundle must not pick up an unrelated sibling's models.
        let unrelated = dir.path().join("share/voidview/models");
        std::fs::create_dir_all(&unrelated).unwrap();
        let missing = locations(
            &paths,
            None,
            None,
            None,
            Some(&root.join("voidview.exe")),
            true,
        );
        assert_eq!(missing.models, paths.models_dir());
        std::fs::create_dir_all(&bundle).unwrap();
        for (executable, expected) in [
            (root.join("voidview.exe"), bundle.clone()),
            (
                bin.join("voidview.exe"),
                bin.join("../share/voidview/models"),
            ),
        ] {
            let resolve =
                |explicit| locations(&paths, explicit, None, None, Some(&executable), true);
            assert_eq!(resolve(None).models, expected);
            assert_eq!(
                resolve(Some(OsString::from("override"))).models,
                Path::new("override")
            );
            assert!(matches!(
                reward_session::check_models(&resolve(None)),
                Err(recognize::OcrError::ModelMissing)
            ));
            let model = bundle.join(recognize::models::PPOCR_V6_TINY.dir_name);
            std::fs::create_dir_all(&model).unwrap();
            for file in recognize::models::PPOCR_V6_TINY.files {
                std::fs::write(model.join(file.name), b"corrupt").unwrap();
            }
            assert!(reward_session::check_models(&resolve(None)).is_err());
            std::fs::remove_dir_all(model).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn dangling_bundle_symlink_does_not_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path().join("profile"));
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let bundle = dir.path().join("share/voidview/models");
        std::fs::create_dir_all(bundle.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink("missing", &bundle).unwrap();
        let at = locations(
            &paths,
            None,
            None,
            None,
            Some(&bin.join("voidview-cli")),
            false,
        );
        assert_eq!(at.models, bin.join("../share/voidview/models"));
        assert!(reward_session::check_models(&at).is_err());
    }

    #[test]
    fn ee_cfg_sits_next_to_the_followed_log() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("EE.log");
        std::fs::write(&log, "").unwrap();
        let env = Env::new().with(monitor::discovery::ENV_EE_LOG, log.to_string_lossy());
        let resolve = ee_cfg_resolver(monitor::Config::new(dir.path(), env));
        assert_eq!(resolve(), Some(dir.path().join("EE.cfg")));
        let none = ee_cfg_resolver(monitor::Config::new(dir.path(), Env::new()));
        assert_eq!(none(), None, "no log, no game files");
    }

    #[test]
    fn the_defaults_look_at_the_system_proc_and_home() {
        let options = Options::new(Monitor::Log, false);
        assert_eq!(options.proc_root, Path::new("/proc"));
        assert_eq!(options.home, None);
        assert!(!options.offline);
        assert_eq!(options.worldstate, WorldstateSource::None);
        let options = options.with_proc_root("/tmp/fake-proc");
        assert_eq!(options.proc_root, Path::new("/tmp/fake-proc"));
    }

    #[test]
    fn desktop_uses_the_shared_cache_but_cli_live_and_offline_do_not() {
        use runtime::worldstate::{PendingWorldstate, WorldstateAttempt};
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        paths.ensure().unwrap();
        let cache = paths.cache.join("worldstate");
        let fixture = include_bytes!("../../warframe-worldstate/tests/fixtures/worldstate.json");
        let pending = PendingWorldstate {
            state: warframe_worldstate::parse(fixture).unwrap(),
            cache_payload: Some(fixture.to_vec()),
        };
        LiveWorldstate::offline(&cache).commit_success(
            &pending,
            WorldstateAttempt {
                started_ms: 1000,
                order: 10,
            },
            1100,
        );
        let original = std::fs::read(cache.join("generation.json")).unwrap();
        for offline in [false, true] {
            let cli = Options::new(Monitor::Idle, offline)
                .with_worldstate(WorldstateSource::Live)
                .worldstate_backend_at(Some(&cache));
            assert!(!cli.has_cache());
            assert_eq!(cli.available(), !offline);
            assert!(cli.cached().is_none());
            cli.commit_success(
                &pending,
                WorldstateAttempt {
                    started_ms: 2000,
                    order: 20,
                },
                2100,
            );
            cli.commit_failure(WorldstateAttempt {
                started_ms: 2001,
                order: 21,
            });
            assert_eq!(
                std::fs::read(cache.join("generation.json")).unwrap(),
                original
            );
            assert!(!cache.join("failure.json").exists());
            let desktop = Options::new(Monitor::Idle, offline)
                .with_worldstate(WorldstateSource::LiveCached)
                .worldstate_backend_at(Some(&cache));
            assert!(desktop.has_cache());
            assert_eq!(desktop.available(), !offline);
            let cached = desktop.cached().unwrap();
            assert_eq!(cached.state.unwrap().time_s, 1_794_941_225);
            assert_eq!(cached.fetched_at_ms, Some(1100));
        }
    }

    #[test]
    fn the_worldstate_is_live_only_when_asked_for_and_online() {
        let available = |source, offline| {
            Options::new(Monitor::Idle, offline)
                .with_worldstate(source)
                .worldstate_backend()
                .available()
        };
        assert!(
            !available(WorldstateSource::None, false),
            "off unless asked for"
        );
        assert!(!available(WorldstateSource::None, true));
        assert!(available(WorldstateSource::Live, false));
        assert!(
            !available(WorldstateSource::Live, true),
            "offline forces no worldstate"
        );
        assert_eq!(WorldstateSource::default(), WorldstateSource::None);
        assert_eq!(
            Options::from_env(Monitor::Idle, false).worldstate,
            WorldstateSource::None
        );
    }
}
