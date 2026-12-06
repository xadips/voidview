//! Reward screen triggers, capture, recognition and published state.
mod burst;
mod candidates;
mod handlers;
mod observer;

use std::sync::Arc;
use std::time::{Duration, Instant};

use warframe_acquisition::RelicRewardIndex;

use crate::core::Ctx;
use crate::hub::SliceUpdate;
use crate::model::{BackendHealth, HealthState};
use crate::monitor::LogSource;
use crate::worker::Capability;

pub use burst::{
    Constraint, MIN_CARDS, PreReadStage, ReadProgress, Resolved, Timing, Withheld, judge,
};
pub use candidates::{Candidates, PoolBasis};
pub(crate) use handlers::{on_event, on_log, on_policy};

use burst::{Finished, SharedEvidence};
use candidates::CatalogueCache;
use observer::RewardObserverState;

/// What a reward-screen view says about its cards.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RewardPhase {
    /// No relic reward screen, and no squad loaded.
    #[default]
    Idle,
    /// The squad's relics are loaded; the screen is not up yet.
    Armed,
    /// The screen is up and being read.
    Reading,
    /// The cards are read; [`RewardSlice::cards`] has them.
    Resolved,
    /// The screen is up and could not be read (see the `rewards` health row), or has no choice
    /// to read (a solo run).
    Unread,
}

/// What named a card.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CardSource {
    /// EE.log named this card's reward (the local player's).
    Log,
    /// The card's title was read from the screen and matched against the squad's relic pool.
    Ocr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RewardCard {
    /// The reward as the relic tables spell it ("2X Forma Blueprint").
    pub name: String,
    pub source: CardSource,
    /// How well the title matched, 0 to 1; 1 for a card the log named.
    pub confidence: f32,
    /// The card is the local player's.
    pub is_local: bool,
}

/// How long the last successful read took, for diagnostics.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Timings {
    /// From the log event that started the read to the start of the capture that succeeded.
    pub trigger_to_capture_ms: u64,
    pub capture_ms: u64,
    pub ocr_ms: u64,
    /// Reads of the burst, the successful one included.
    pub attempts: u32,
    /// How long before the monitor read the triggering line it was probably written (EE.log is
    /// flushed lazily).
    pub log_stale_ms: u64,
}

/// Bounded monotonic milestones for the current screen. Missing stages remain absent.
/// Capture and OCR refer to the successful read, including when a later burst succeeded.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Milestones {
    pub trigger_received: Option<Instant>,
    pub trigger_source: Option<LogSource>,
    /// Rendered count evidence; three-card reads require this evidence.
    pub count_received: Option<Instant>,
    pub count_source: Option<LogSource>,
    pub first_read_started: Option<Instant>,
    pub attempts: u32,
    pub successful_burst_started: Option<Instant>,
    /// Entry to the successful read, immediately before it begins capture.
    pub capture_started: Option<Instant>,
    pub capture_duration: Option<Duration>,
    pub ocr_duration: Option<Duration>,
    /// Relative estimate from the first trigger's source, not an absolute latency.
    pub trigger_staleness_estimate_ms: Option<u64>,
}

/// The most recently closed screen's bounded, name-free diagnostic.
#[derive(Clone, Debug, PartialEq)]
pub struct ClosedDiagnostics {
    pub session: u64,
    pub milestones: Milestones,
    pub read_progress: ReadProgress,
}

/// The reward screen as the overlay and diagnostics see it. Ephemeral: nothing here is stored.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RewardSlice {
    /// Verified Windows window and process for the resolved read, if available.
    pub win32_window: Option<(u64, u32)>,
    pub window_geometry: Option<Arc<capture::FrameGeometry>>,
    /// The screen's number, set while one is up. Increases with every screen.
    pub session: Option<u64>,
    pub phase: RewardPhase,
    /// How many cards the log says are on screen.
    pub expected_cards: Option<usize>,
    /// The local player's reward, once the log named it and it resolved.
    pub local_reward: Option<String>,
    /// Which names the cards are matched against.
    pub pool: PoolBasis,
    /// The cards in screen order; empty until `phase` is [`RewardPhase::Resolved`].
    pub cards: Vec<RewardCard>,
    /// The interface mode the read used (`Interface::name`: "full", "legacy", "custom").
    pub interface: Option<String>,
    pub timings: Option<Timings>,
    pub milestones: Milestones,
    /// A bounded attempt snapshot that remains readable if a screen closes mid-read.
    pub read_progress: Option<ReadProgress>,
    /// Last closed screen, retained only until capture access is revoked or a later close.
    pub last_closed: Option<ClosedDiagnostics>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReadCard {
    pub name: String,
    pub confidence: f32,
}

impl ReadCard {
    pub fn certain(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            confidence: 1.0,
        }
    }
}

/// Cards read with full confidence, for tests.
#[cfg(test)]
pub(crate) fn cards(names: &[&str]) -> Vec<ReadCard> {
    names.iter().map(|n| ReadCard::certain(*n)).collect()
}

/// What one read asks for.
#[derive(Clone, Copy, Debug)]
pub struct ReadRequest<'a> {
    pub candidates: &'a Candidates,
    /// The card count the log has announced; known, it is the only layout read.
    pub expected_cards: Option<usize>,
}

/// One successful read of the screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Read {
    /// Verified Windows window and process that supplied this read.
    pub win32_window: Option<(u64, u32)>,
    pub window_geometry: Option<Arc<capture::FrameGeometry>>,
    /// In screen order.
    pub cards: Vec<ReadCard>,
    /// The interface mode the frame was read in.
    pub interface: String,
    /// Grabbing and converting the frame.
    pub capture: Duration,
    /// Recognition.
    pub ocr: Duration,
}

/// Why a read produced no cards.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ReadError {
    /// Nothing will work until something changes (no OCR model, no capture backend): the burst
    /// stops and the health row fails. The text is shown as it is: no paths, no player data.
    #[error("{0}")]
    Unavailable(String),
    /// The pinned OCR model was not found in the selected model directory.
    #[error("the OCR model is not installed (cargo xtask fetch-models, or VOIDVIEW_MODELS_DIR)")]
    ModelMissing,
    /// This read failed (no game window, blank cards, text that matched nothing); the burst tries
    /// again. `routine` marks a screen that is merely not a readable reward screen (yet).
    #[error("{reason}")]
    Failed { reason: String, routine: bool },
}

/// Reads the reward screen. One reader serves one burst on the worker that opened it, so it need
/// not be `Send` (OCR engines are not).
pub trait RewardReader {
    /// Grabs the game window and reads the cards.
    fn read(&mut self, request: &ReadRequest<'_>) -> Result<Read, ReadError>;

    /// Ends the burst: closes the capture session. Called once, however the burst ended.
    fn release(&mut self);
}

/// Capture and recognition of reward screens, called from [`crate::Capability::Capture`]
/// workers.
pub trait RewardBackend: Send + Sync {
    /// Builds a reader on the calling worker thread.
    fn open(&self) -> Result<Box<dyn RewardReader>, ReadError>;

    /// How often and how long a burst reads.
    fn timing(&self) -> Timing {
        Timing::LIVE
    }

    /// False for a backend that never reads: the session then ignores the log's reward events
    /// altogether and leaves its slice and health row at their defaults.
    fn is_available(&self) -> bool {
        true
    }
}

/// No capture and no recognition.
pub struct Unavailable;

impl RewardBackend for Unavailable {
    fn open(&self) -> Result<Box<dyn RewardReader>, ReadError> {
        Err(ReadError::Unavailable(
            "reward recognition is not available".to_owned(),
        ))
    }

    fn is_available(&self) -> bool {
        false
    }
}

/// A worker's result.
#[derive(Debug)]
pub enum Event {
    Burst(Finished),
    Panicked { session: u64, revision: u64 },
}

/// A reward screen that is up.
struct Screen {
    id: u64,
    evidence: SharedEvidence,
    /// When the running burst started.
    burst: Option<Instant>,
    /// Index of the local player's card, from the order of players the log gave.
    local_slot: Option<usize>,
    phase: RewardPhase,
    /// What the last passing read said, kept to judge it again when the log says more.
    read: Vec<ReadCard>,
    win32_window: Option<(u64, u32)>,
    window_geometry: Option<Arc<capture::FrameGeometry>>,
    cards: Vec<RewardCard>,
    interface: Option<String>,
    timings: Option<Timings>,
    log_stale_ms: u64,
    milestones: Milestones,
}

pub(crate) struct RewardSessionState {
    last_screen: u64,
    /// The squad's relics, from the last `RelicsLoaded`.
    relic_paths: Vec<String>,
    armed: bool,
    /// What the squad's pool is made of, as of the last `RelicsLoaded`.
    pool: PoolBasis,
    catalogue: CatalogueCache,
    screen: Option<Screen>,
    last_closed: Option<ClosedDiagnostics>,
    observer: RewardObserverState,
    published: RewardSlice,
}

impl Default for RewardSessionState {
    fn default() -> Self {
        Self {
            last_screen: 0,
            relic_paths: Vec::new(),
            armed: false,
            pool: PoolBasis::None,
            catalogue: CatalogueCache::default(),
            screen: None,
            last_closed: None,
            observer: RewardObserverState::default(),
            published: RewardSlice::default(),
        }
    }
}

impl std::fmt::Debug for RewardSessionState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Relic paths and cards are not personal, but there is nothing here worth a log line.
        f.debug_struct("RewardSessionState")
            .field("screen", &self.screen.as_ref().map(|s| s.id))
            .field("armed", &self.armed)
            .finish_non_exhaustive()
    }
}

const IDLE: &str = "Waiting for a reward screen";

/// A burst reads for at most its deadline (8 s) plus one grab; one still running after this
/// long is reported as overdue (it is never replaced).
const OVERDUE_BURST: Duration = Duration::from_secs(30);

/// Writes the `rewards` row; never while capture is prohibited (the row is `Off` then).
fn set_health(ctx: &mut Ctx<'_>, state: HealthState, message: impl Into<String>) {
    if !ctx.policy().allows(Capability::Capture) {
        return;
    }
    let message = message.into();
    ctx.update_health(|health| {
        let last_success = health.rewards.last_success;
        health.rewards = BackendHealth::new(state, message).with_last_success(last_success);
    });
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl RewardSessionState {
    fn candidates(&mut self, relics: Option<&Arc<RelicRewardIndex>>) -> Arc<Candidates> {
        Arc::new(Candidates::derive(
            relics,
            &self.relic_paths,
            &mut self.catalogue,
        ))
    }

    fn slice(&self) -> RewardSlice {
        let Some(screen) = &self.screen else {
            return RewardSlice {
                phase: if self.armed {
                    RewardPhase::Armed
                } else {
                    RewardPhase::Idle
                },
                pool: self.pool,
                last_closed: self.last_closed.clone(),
                ..RewardSlice::default()
            };
        };
        let evidence = burst::snapshot(&screen.evidence);
        RewardSlice {
            win32_window: (screen.phase == RewardPhase::Resolved)
                .then_some(screen.win32_window)
                .flatten(),
            window_geometry: (screen.phase == RewardPhase::Resolved)
                .then_some(screen.window_geometry.clone())
                .flatten(),
            session: Some(screen.id),
            phase: screen.phase,
            expected_cards: evidence.constraint.expected_choices,
            local_reward: evidence.constraint.local_reward.clone(),
            pool: evidence.candidates.basis,
            cards: screen.cards.clone(),
            interface: screen.interface.clone(),
            timings: screen.timings,
            milestones: screen.milestones,
            read_progress: Some(evidence.read_progress),
            last_closed: self.last_closed.clone(),
        }
    }

    fn publish(&mut self, ctx: &mut Ctx<'_>) {
        let slice = self.slice();
        if slice != self.published {
            self.published = slice.clone();
            ctx.publish(SliceUpdate::Reward(Arc::new(slice)));
        }
    }

    /// Forgets everything: the screen, the squad and the debounce.
    fn reset(&mut self) {
        if let Some(screen) = self.screen.take() {
            burst::update(&screen.evidence, |e| e.closed = true);
        }
        self.last_closed = None;
        self.armed = false;
        self.pool = PoolBasis::None;
        self.relic_paths.clear();
        self.observer.miss();
    }
}
