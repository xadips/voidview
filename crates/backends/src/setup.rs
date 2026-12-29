//! File-backed setup and memory-access preflight.
use runtime::access::{AccessBackend, AccessMode, PersistedSetup, Preferences};
use runtime::{BackendError, BackendIssue};
use serde::{Deserialize, Deserializer, Serialize};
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
    // Read the old development format while keeping new writes readable by 0.2.5.
    #[serde(default, skip_serializing, deserialize_with = "read_inline_whispers")]
    whisper_notifications: bool,
}

/// Returns the separate opt-in file for this setup document.
pub fn whisper_notifications_path(setup: &Path) -> PathBuf {
    let mut name = setup.as_os_str().to_owned();
    name.push(".whisper-notifications");
    name.into()
}

/// Returns the separate trade prompt preference file for this setup document.
pub fn trade_sale_prompts_path(setup: &Path) -> PathBuf {
    let mut name = setup.as_os_str().to_owned();
    name.push(".trade-sale-prompts");
    name.into()
}

fn read_inline_whispers<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(serde_json::Value::deserialize(deserializer)?
        .as_bool()
        .unwrap_or(false))
}

fn default_enabled() -> bool {
    true
}

fn default_mastery_marks() -> bool {
    Preferences::default().mastery_marks
}

fn store_error<E: std::error::Error + Send + Sync + 'static>(error: E) -> BackendError {
    BackendError::Store(BackendIssue::with_source(
        format!("setup file: {error}"),
        error,
    ))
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

    fn trade_sale_prompts_override(&self) -> Option<bool> {
        match fs::read(trade_sale_prompts_path(&self.path)) {
            Ok(bytes) => Some(serde_json::from_slice(&bytes).unwrap_or(false)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(_) => Some(false),
        }
    }

    fn whisper_notifications_override(&self) -> Option<bool> {
        match fs::read(whisper_notifications_path(&self.path)) {
            Ok(bytes) => Some(serde_json::from_slice(&bytes).unwrap_or(false)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(_) => Some(false),
        }
    }
}

/// Writes next to the target and atomically replaces it.
fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    #[cfg(unix)]
    let _ = fs::File::open(parent).and_then(|directory| directory.sync_all());
    Ok(())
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
                return Err(store_error(error));
            }
        };
        let document: SetupDocument = serde_json::from_slice(&bytes).map_err(store_error)?;
        Ok(Some(PersistedSetup {
            mode: document.access_mode,
            preferences: Preferences {
                mastery_marks: document.mastery_marks,
                riven_overlay: document.riven_overlay,
                kiosk_overlay: document.kiosk_overlay,
                relic_overlay: document.relic_overlay,
                whisper_notifications: self
                    .whisper_notifications_override()
                    .unwrap_or(document.whisper_notifications),
                trade_sale_prompts: self.trade_sale_prompts_override().unwrap_or(true),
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
            whisper_notifications: setup.preferences.whisper_notifications,
        })
        .map_err(store_error)?;
        let saved = fs::read(&self.path).ok();
        let inline_whispers = saved
            .as_deref()
            .and_then(|bytes| serde_json::from_slice::<SetupDocument>(bytes).ok())
            .is_some_and(|document| document.whisper_notifications);
        let current_override = self.whisper_notifications_override();
        let enabled = setup.preferences.whisper_notifications;
        let change_override = current_override.unwrap_or(false) != enabled;
        let newly_enabled = enabled && !current_override.unwrap_or(inline_whispers);
        let save_override = || {
            write_atomically(
                &whisper_notifications_path(&self.path),
                if enabled { b"true" } else { b"false" },
            )
            .map_err(store_error)
        };
        let prompts = setup.preferences.trade_sale_prompts;
        let prompt_change = self.trade_sale_prompts_override().unwrap_or(true) != prompts;
        let save_prompts = || {
            write_atomically(
                &trade_sale_prompts_path(&self.path),
                if prompts { b"true" } else { b"false" },
            )
            .map_err(store_error)
        };
        if prompt_change && !prompts {
            save_prompts()?;
        }
        // Migrate an existing opt-in before removing the inline field. Apply opt-outs before
        // changing setup, and make new opt-ins effective only after setup has been saved.
        if change_override && !newly_enabled {
            save_override()?;
        }
        if saved.as_deref() != Some(&bytes) {
            write_atomically(&self.path, &bytes).map_err(store_error)?;
        }
        if change_override && newly_enabled {
            save_override()?;
        }
        if prompt_change && prompts {
            save_prompts()?;
        }
        Ok(())
    }
}
