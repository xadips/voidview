//! Read-only inputs and worker contract for an overlay host.

use std::sync::Arc;

use crate::hub::Hub;
use crate::{BackendError, CancelToken, Snapshot, Subscription};

/// A view of runtime inputs for one overlay host generation.
#[derive(Clone)]
pub struct OverlayFeed {
    pub(crate) hub: Arc<Hub>,
    pub(crate) generation: u64,
}

impl OverlayFeed {
    pub fn snapshot(&self) -> Snapshot {
        self.hub.snapshot()
    }
    pub fn subscribe(&self, notify: impl Fn() + Send + Sync + 'static) -> Subscription {
        self.hub.subscribe(notify)
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    /// Publish a closed scan outcome without retaining screen content or OCR text.
    pub fn overlay_scan_status(&self, sequence: u64, status: OverlayScanStatus) {
        self.hub.publish_overlay_scan_status(OverlayScanResult {
            generation: self.generation,
            sequence,
            status,
        });
    }
}

/// Runs on a runtime-owned worker until cancellation. Resources must be released before return.
pub trait OverlayBackend: Send + Sync {
    /// Requests a fresh presentation of the current reward without blocking the core.
    fn preview_reward(&self) {}

    /// Reports that the runtime could not spawn the host worker. Must not block or panic.
    fn startup_failed(&self) {}

    fn run(
        &self,
        feed: OverlayFeed,
        cancel: &CancelToken,
        ready: Box<dyn FnOnce(Result<(), BackendError>) + Send>,
    ) -> Result<(), BackendError>;
}

/// A bounded, generation-stamped cue for the app-hosted Riven comparison worker.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RivenCycleCue {
    pub sequence: u64,
    pub observed_at: Option<std::time::Instant>,
}

/// A content-free private chat tab cue.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WhisperCue {
    pub sequence: u64,
    pub observed_at: Option<std::time::Instant>,
}

/// Latest log cue for the mission relic picker. A missing timestamp closes the visit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RelicPickerCue {
    pub sequence: u64,
    pub observed_at: Option<std::time::Instant>,
    pub source: runtime_api::LogSource,
    pub mission_era: Option<runtime_api::FissureEra>,
    pub spends: std::sync::Arc<[runtime_api::RelicPickerSpend]>,
}

/// A correlated chat preview visit; close and replacement advance the sequence.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RivenChatCue {
    pub sequence: u64,
    pub observed_at: Option<std::time::Instant>,
}

/// One explicit scan request, restricted to the host generation that accepted it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OverlayScanRequest {
    pub sequence: u64,
    pub generation: u64,
    pub requested_at: Option<std::time::Instant>,
}

/// A sanitized stage or outcome for a screen scan.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OverlayScanStatus {
    #[default]
    Idle,
    NoGame,
    WaitingForWindow,
    WindowUnavailable,
    Scanning,
    NoSupportedScreen,
    InterfaceUnavailable,
    ModelUnavailable,
    CaptureUnavailable,
    RewardPlacementUnavailable,
    KioskPlacementUnavailable,
    RivenPlacementUnavailable,
    UnsupportedLayout,
    Busy,
    StartUnavailable,
    Current,
    Comparison,
    RivenIncomplete,
    RivenUngraded,
    RivenPreview,
    RivenPreviewUngraded,
    RivenExpired,
    Reward,
    RelicPicker,
    RelicPickerNeedsFull,
    RelicPickerNeedsData,
    Kiosk,
    Ambiguous,
    CatalogueUnavailable,
}

/// Status of a scan, qualified by the request and host that produced it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OverlayScanResult {
    pub sequence: u64,
    pub generation: u64,
    pub status: OverlayScanStatus,
}
