//! Access modes, setup persistence and policy transitions. [`AccessPolicy`] is the sole access
//! boundary; every worker declares a [`Capability`], and prohibited work cannot start. The core
//! serializes transitions: upgrades save first and leave prior state intact on failure. Downgrades
//! join prohibited workers and retire the monitor before saving; failure never regrants access and
//! reports the setup as unsaved. Repeating a saved mode is a no-op. Policy changes start a fresh
//! monitor generation only when the new mode allows observation. Unreadable setup starts in
//! Companion.
//!
//! Memory preflight opens and closes the discovered process memory handle without reading it. Its
//! health is idle until a game appears, failed only on a refused open, and rechecked in Full at
//! startup, mode changes, explicit requests and game start; game stop returns it to pending.

mod health;
mod transition;

use std::collections::VecDeque;
use std::sync::mpsc;

use serde::{Deserialize, Serialize};
use warframe_acquisition::MemoryAccess;

pub use crate::monitor::{MonitorBackend, MonitorGeneration, ObservationSink};

pub(crate) use health::{apply_policy_health, on_game_process};
pub(crate) use transition::{abort_upgrade, handle, on_event, on_policy, on_upgrade_saved};

use crate::intent::IntentId;
use crate::model::BackendError;
#[cfg(doc)]
use crate::model::HealthSlice;
use crate::monitor::Generations;
use crate::worker::Capability;

/// The maximum game observation the player has enabled, ordered by how much it observes.
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "lowercase")]
pub enum AccessMode {
    /// Observes nothing in the game.
    #[default]
    Companion,
    /// Log plus pixels.
    Overlay,
    /// Adds memory.
    Full,
}

impl AccessMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Companion => "companion",
            Self::Overlay => "overlay",
            Self::Full => "full",
        }
    }

    pub const fn policy(self) -> AccessPolicy {
        match self {
            Self::Companion => AccessPolicy::COMPANION,
            Self::Overlay => AccessPolicy::OVERLAY,
            Self::Full => AccessPolicy::FULL,
        }
    }
}

/// What the running game may be observed through. Catalogue, prices and warframe.market are
/// absent because no mode restricts them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccessPolicy {
    pub observe_process_presence: bool,
    pub observe_ee_log: bool,
    pub capture_screen: bool,
    pub show_overlays: bool,
    pub read_process_memory: bool,
    pub acquire_inventory: bool,
}

impl AccessPolicy {
    pub const COMPANION: Self = Self {
        observe_process_presence: false,
        observe_ee_log: false,
        capture_screen: false,
        show_overlays: false,
        read_process_memory: false,
        acquire_inventory: false,
    };
    pub const OVERLAY: Self = Self {
        observe_process_presence: true,
        observe_ee_log: true,
        capture_screen: true,
        show_overlays: true,
        read_process_memory: false,
        acquire_inventory: false,
    };
    pub const FULL: Self = Self {
        read_process_memory: true,
        acquire_inventory: true,
        ..Self::OVERLAY
    };

    /// The observation labels enabled in this policy.
    pub fn observations(self) -> Vec<&'static str> {
        self.observation_fields()
            .into_iter()
            .filter_map(|(name, enabled)| enabled.then_some(name))
            .collect()
    }

    /// The observation labels that change between two policies.
    pub fn changed_observations(self, previous: Self) -> Vec<&'static str> {
        self.observation_fields()
            .into_iter()
            .zip(previous.observation_fields())
            .filter_map(|((name, enabled), (_, old))| (enabled != old).then_some(name))
            .collect()
    }

    fn observation_fields(self) -> [(&'static str, bool); 6] {
        [
            ("process presence", self.observe_process_presence),
            ("EE.log", self.observe_ee_log),
            ("visible pixels", self.capture_screen),
            ("overlays", self.show_overlays),
            ("read-only process memory", self.read_process_memory),
            ("inventory acquisition", self.acquire_inventory),
        ]
    }

    pub const fn allows(self, capability: Capability) -> bool {
        match capability {
            Capability::Network => true,
            Capability::ProcessPresence => self.observe_process_presence,
            Capability::EeLog => self.observe_ee_log,
            Capability::Capture => self.capture_screen,
            Capability::Overlay => self.show_overlays,
            Capability::ProcessMemory => self.read_process_memory || self.acquire_inventory,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Preferences {
    pub mastery_marks: bool,
    pub riven_overlay: bool,
    pub kiosk_overlay: bool,
    pub relic_overlay: bool,
    pub whisper_notifications: bool,
    pub trade_sale_prompts: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            mastery_marks: true,
            riven_overlay: true,
            kiosk_overlay: true,
            relic_overlay: true,
            whisper_notifications: false,
            trade_sale_prompts: true,
        }
    }
}

/// What survives a restart.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PersistedSetup {
    pub mode: AccessMode,
    pub preferences: Preferences,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SetupSlice {
    /// False until the player has chosen a mode once.
    pub configured: bool,
    pub mode: AccessMode,
    pub preferences: Preferences,
    /// Why the setup on disk and the setup in force may differ: the file was unreadable at
    /// startup, or the last downgrade could not be saved. Cleared by the next successful save.
    pub note: Option<String>,
}

#[derive(Debug)]
pub enum AccessIntent {
    SetAccessMode(AccessMode),
    SetMasteryMarks(bool),
    SetRivenOverlay(bool),
    SetKioskOverlay(bool),
    SetRelicOverlay(bool),
    SetWhisperNotifications(bool),
    SetTradeSalePrompts(bool),
    /// Portal grant from setup.
    AuthorizeScreenCapture,
    /// Runs the memory-access preflight again, for a UI whose user has just changed
    /// `kernel.yama.ptrace_scope`. Always `Done`; the result is in the health slice.
    RecheckMemoryAccess,
}

/// Worker results for this module.
#[derive(Clone, Debug)]
pub enum Event {
    /// The monitor's `run` returned although nobody asked it to.
    MonitorExited { generation: u64, panicked: bool },
    CaptureAuthorized {
        id: IntentId,
        result: Result<(), BackendError>,
    },
    SetupFinished {
        id: IntentId,
        setup: PersistedSetup,
        downgrade: bool,
        mode_change: bool,
        stopped: Vec<IntentId>,
        joined: bool,
        cleanup_attempted: bool,
        cleanup_failed: bool,
        saved: Result<(), BackendError>,
    },
}

pub trait AccessBackend: Send + Sync {
    fn load_setup(&self) -> Result<Option<PersistedSetup>, BackendError>;
    fn save_setup(&self, setup: &PersistedSetup) -> Result<(), BackendError>;

    /// A short, non-blocking status query. None means this backend has no portal selector.
    fn portal_capture_status(&self) -> Option<crate::model::BackendHealth> {
        None
    }

    /// Monotonic source generation, changed when the portal source is replaced or lost.
    /// None means the backend does not provide a portal source.
    fn portal_capture_generation(&self) -> Option<u64> {
        None
    }

    /// Opens the desktop selector only in response to an explicit user action.
    fn authorize_screen_capture(
        &self,
        _cancel: &crate::worker::CancelToken,
    ) -> Result<(), BackendError> {
        Err(BackendError::Refused(
            "screen capture authorization is unavailable",
        ))
    }

    /// Close and join the selector and active session before returning.
    fn stop_screen_capture(&self) {}

    /// Whether the kernel will let this process read the game's memory. Called on the core
    /// thread and must stay short; the Linux preflight scans `/proc` and opens one file (about
    /// 1.4 ms measured).
    fn memory_access(&self) -> MemoryAccess {
        MemoryAccess::Unrestricted
    }
}

#[derive(Debug, Default)]
pub struct AccessState {
    setup: Option<PersistedSetup>,
    note: Option<String>,
    memory: MemoryAccess,
    monitor: Generations,
    pending: bool,
    suspended: bool,
    queued: VecDeque<(IntentId, AccessIntent)>,
    upgrade: Option<(IntentId, mpsc::SyncSender<crate::worker::Retiring>)>,
}

impl AccessState {
    /// Starts unconfigured in Companion when nothing was saved or the saved setup cannot be read.
    pub(crate) fn load(backend: &dyn AccessBackend) -> (Self, Option<BackendError>) {
        match backend.load_setup() {
            Ok(setup) => (
                Self {
                    setup,
                    ..Self::default()
                },
                None,
            ),
            Err(error) => (
                Self {
                    note: Some(format!("setup unreadable, running in Companion: {error}")),
                    ..Self::default()
                },
                Some(error),
            ),
        }
    }

    pub fn mode(&self) -> AccessMode {
        self.setup.map(|s| s.mode).unwrap_or_default()
    }

    pub fn policy(&self) -> AccessPolicy {
        self.mode().policy()
    }

    pub(crate) fn transition_pending(&self) -> bool {
        self.pending
    }

    pub(crate) fn suspended(&self) -> bool {
        self.suspended
    }

    pub(crate) fn next_ready(&mut self) -> Option<(IntentId, AccessIntent)> {
        if self.pending {
            None
        } else {
            self.queued.pop_front()
        }
    }

    pub(crate) fn memory_denied(&self) -> bool {
        matches!(self.memory, MemoryAccess::Denied { .. })
    }

    pub(crate) fn slice(&self) -> SetupSlice {
        SetupSlice {
            configured: self.setup.is_some(),
            mode: self.mode(),
            preferences: self.setup.map(|s| s.preferences).unwrap_or_default(),
            note: self.note.clone(),
        }
    }

    /// Whether an observation stamped `generation` comes from the monitor that is allowed to report.
    pub(crate) fn monitor_is_live(&self, generation: u64) -> bool {
        self.monitor.is_live(generation)
    }

    fn with(&self, change: impl FnOnce(&mut PersistedSetup)) -> PersistedSetup {
        let mut setup = self.setup.unwrap_or(PersistedSetup {
            mode: AccessMode::default(),
            preferences: Preferences::default(),
        });
        change(&mut setup);
        setup
    }
}
