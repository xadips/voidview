//! File-backed setup and memory-access preflight.
use runtime::access::{AccessBackend, AccessMode, PersistedSetup, Preferences};
use runtime::{BackendError, BackendIssue};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use warframe_acquisition::{MemoryAccess, memory_access_preflight};

/// The setup in a JSON file: `{"access_mode":"overlay","mastery_marks":false}`.
///
/// A missing file is an unconfigured setup. Anything else that cannot be read (bad JSON, an
/// unknown mode, unknown keys) is an error, so the runtime falls back to Companion rather than
/// guess a mode.
#[derive(Debug)]
pub struct SetupFile {
    path: PathBuf,
    /// Where the memory-access preflight looks for the game: `/proc`, except in tests.
    proc_root: PathBuf,
    #[cfg(target_os = "linux")]
    portal: Option<std::sync::Arc<crate::portal::DesktopPortal>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SetupDocument {
    access_mode: AccessMode,
    #[serde(default = "default_mastery_marks")]
    mastery_marks: bool,
    #[serde(default = "default_enabled")]
    riven_overlay: bool,
    #[serde(default = "default_enabled")]
    kiosk_overlay: bool,
    #[serde(default = "default_enabled")]
    relic_overlay: bool,
}

fn default_enabled() -> bool {
    true
}

fn default_mastery_marks() -> bool {
    Preferences::default().mastery_marks
}

impl SetupFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            proc_root: PathBuf::from("/proc"),
            #[cfg(target_os = "linux")]
            portal: None,
        }
    }

    /// Runs the memory-access preflight against `root` instead of `/proc`, so a test never looks
    /// at (or opens) a real game process.
    #[must_use]
    pub fn with_proc_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.proc_root = root.into();
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn with_portal(
        mut self,
        portal: Option<std::sync::Arc<crate::portal::DesktopPortal>>,
    ) -> Self {
        self.portal = portal;
        self
    }

    /// Writes next to the target and atomically replaces it.
    fn write_atomically(&self, bytes: &[u8]) -> io::Result<()> {
        let parent = self
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        temp.persist(&self.path).map_err(|error| error.error)?;
        #[cfg(unix)]
        let _ = fs::File::open(parent).and_then(|directory| directory.sync_all());
        Ok(())
    }
}

impl AccessBackend for SetupFile {
    #[cfg(target_os = "linux")]
    fn portal_capture_status(&self) -> Option<runtime::BackendHealth> {
        self.portal.as_ref().map(|portal| portal.health())
    }

    #[cfg(target_os = "linux")]
    fn portal_capture_generation(&self) -> Option<u64> {
        self.portal.as_ref()?.generation()
    }

    #[cfg(target_os = "linux")]
    fn authorize_screen_capture(&self, cancel: &runtime::CancelToken) -> Result<(), BackendError> {
        self.portal
            .as_ref()
            .ok_or(BackendError::Refused(
                "window sharing is unavailable on this desktop",
            ))?
            .authorize(cancel)
    }

    #[cfg(target_os = "linux")]
    fn stop_screen_capture(&self) {
        if let Some(portal) = &self.portal {
            portal.stop();
        }
    }

    fn load_setup(&self) -> Result<Option<PersistedSetup>, BackendError> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(BackendError::Store(BackendIssue::with_source(
                    format!("setup file: {error}"),
                    error,
                )));
            }
        };
        let document: SetupDocument = serde_json::from_slice(&bytes).map_err(|error| {
            BackendError::Store(BackendIssue::with_source(
                format!("setup file: {error}"),
                error,
            ))
        })?;
        Ok(Some(PersistedSetup {
            mode: document.access_mode,
            preferences: Preferences {
                mastery_marks: document.mastery_marks,
                riven_overlay: document.riven_overlay,
                kiosk_overlay: document.kiosk_overlay,
                relic_overlay: document.relic_overlay,
            },
        }))
    }

    fn memory_access(&self) -> MemoryAccess {
        memory_access_preflight(&self.proc_root)
    }

    fn save_setup(&self, setup: &PersistedSetup) -> Result<(), BackendError> {
        let bytes = serde_json::to_vec(&SetupDocument {
            access_mode: setup.mode,
            mastery_marks: setup.preferences.mastery_marks,
            riven_overlay: setup.preferences.riven_overlay,
            kiosk_overlay: setup.preferences.kiosk_overlay,
            relic_overlay: setup.preferences.relic_overlay,
        })
        .map_err(|error| {
            BackendError::Store(BackendIssue::with_source(
                format!("setup file: {error}"),
                error,
            ))
        })?;
        self.write_atomically(&bytes).map_err(|error| {
            BackendError::Store(BackendIssue::with_source(
                format!("setup file: {error}"),
                error,
            ))
        })
    }
}
