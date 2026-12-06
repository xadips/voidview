//! Ducat Kiosk visit lifecycle and polling. One chained capture worker runs at a time. Log events
//! control visit presence; unreadable looks invalidate the read without closing the visit.
mod handlers;
mod policy;
mod slice;
mod workers;

pub use policy::{
    ABSENT_READS, LookDecision, LookPolicy, MOTION_PRESENCE_INTERVAL, SETTLE_LOOKS,
    UNMEASURED_READ_LOOKS,
};
pub use slice::{
    ChipRect, KioskBasketRow, KioskCell, KioskRead, KioskScroll, KioskSlice, KioskState,
    LookFailure, LookFailureKind, LookReport,
};

pub(crate) use handlers::{on_catalogue, on_event, on_log};
pub(crate) use workers::{
    finish_retirement, on_policy, on_source_change, prepare_retirement, retirement_backend,
};

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use warframe_acquisition::RelicRewardIndex;

use crate::core::Ctx;
use crate::hub::SliceUpdate;
#[cfg(doc)]
use crate::monitor::KioskEvent;
use crate::worker::CancelToken;
#[cfg(doc)]
use crate::worker::Capability;

/// How long a close stays a maybe: a sale confirm rebuilds the screen and the full open markers
/// follow one to two seconds later (measured at 1.67 s live).
pub const KIOSK_CLOSE_GRACE: Duration = Duration::from_secs(2);

/// Consecutive failed looks before the health row says `Failed` instead of `Degraded`.
const FAILED_AFTER: u32 = 3;

/// Read latencies kept for the health row's median.
const LATENCY_WINDOW: usize = 16;

/// Why a poll could not start.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StartError {
    /// This build has no capture or recognition: nothing happens and no row changes.
    Unavailable,
    /// Capture or recognition cannot start (no OCR model, no item catalogue); the health row
    /// says why.
    Failed(String),
}

/// One visit's polling state. It moves into each look's worker and back with the result, so it
/// may hold what engines and caches carry from look to look. Engines are not `Send` (factories
/// are), so a poll builds them on the worker thread.
pub trait KioskPoll: Send + std::fmt::Debug {
    /// Waits out the poll interval (returning early with a failure once `cancel` is set),
    /// captures one frame and reads it. Whether it reads depends on the grid: while it moves
    /// the look only measures the scroll.
    ///
    /// # Errors
    ///
    /// The capture or the engine failed; an empty screen is not a failure.
    fn look(&mut self, cancel: &KioskCancel<'_>) -> Result<LookReport, LookFailure>;

    /// The grid was rebuilt: forget anchors, the previous frame and the slot cache.
    fn reset(&mut self);
}

/// Capture and recognition of the Ducat Kiosk, called from [`Capability::Capture`] workers.
pub trait KioskBackend: Send + Sync {
    /// A fresh poll for one visit.
    ///
    /// # Errors
    ///
    /// [`StartError::Unavailable`] when this backend does nothing, [`StartError::Failed`] when
    /// it should work but cannot.
    fn start(&self) -> Result<Box<dyn KioskPoll>, StartError>;

    /// Whether starting requires the collection's asynchronously loaded relic index.
    fn needs_catalogue(&self) -> bool {
        false
    }

    /// Start with the collection's current index, when available.
    fn start_with_catalogue(
        &self,
        _index: Option<Arc<RelicRewardIndex>>,
    ) -> Result<Box<dyn KioskPoll>, StartError> {
        self.start()
    }

    /// Closes the capture session: an open one blocks direct scanout. Called whenever the poll
    /// stops, on the core thread, after the poll's worker has been joined. Idempotent.
    fn release(&self) {}

    /// How long a close waits for a reopen.
    fn close_grace(&self) -> Duration {
        KIOSK_CLOSE_GRACE
    }
}

/// No capture and no recognition.
pub struct Unavailable;

impl KioskBackend for Unavailable {
    fn start(&self) -> Result<Box<dyn KioskPoll>, StartError> {
        Err(StartError::Unavailable)
    }
}

/// A worker's result: one look of one visit.
#[derive(Debug)]
pub enum Event {
    Started {
        session: u64,
        result: Result<Box<dyn KioskPoll>, StartError>,
    },
    Released,
    ReleaseFailed,
    Looked {
        session: u64,
        poll: Box<dyn KioskPoll>,
        result: Box<Result<LookReport, LookFailure>>,
    },
    Panicked {
        session: u64,
    },
    GraceExpired {
        session: u64,
        generation: u64,
    },
}

/// Cancellation from either a close or a runtime policy change.
pub struct KioskCancel<'a> {
    worker: &'a CancelToken,
    look: &'a CancelToken,
}

impl<'a> KioskCancel<'a> {
    pub fn new(worker: &'a CancelToken, look: &'a CancelToken) -> Self {
        Self { worker, look }
    }

    pub fn is_cancelled(&self) -> bool {
        self.worker.is_cancelled() || self.look.is_cancelled()
    }

    /// Waits until either cancellation source fires or the duration elapses.
    pub fn sleep(&self, duration: Duration) -> bool {
        CancelToken::sleep_any(&[self.worker, self.look], duration)
    }
}

/// The visit being watched. Its poll is always with a look's worker or in the event that
/// carries it back, never here.
struct Visit {
    /// Internal attempt identity; visible session numbers are allocated only after start succeeds.
    session: u64,
    started: bool,
    /// Kept so a downgrade, which has no backend argument, can still close the capture session.
    backend: Arc<dyn KioskBackend>,
    /// When the log reported a close; the visit ends once the grace passes without a reopen.
    closing: Option<Closing>,
    grace: Duration,
    poll: Option<Box<dyn KioskPoll>>,
    look_cancel: Option<CancelToken>,
    reopen_after_expiry: bool,
    /// The grid was rebuilt while a worker held the poll: reset it when it returns and drop
    /// what that look read, which describes the old screen.
    reset: bool,
}

#[derive(Debug)]
struct Closing {
    since: Instant,
    generation: u64,
    cancel: CancelToken,
}

impl std::fmt::Debug for Visit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Visit")
            .field("session", &self.session)
            .field("closing", &self.closing)
            .field("reset", &self.reset)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
pub(crate) struct KioskPollerState {
    catalogue: Option<Arc<RelicRewardIndex>>,
    catalogue_failed: bool,
    last_session: u64,
    last_attempt: u64,
    last_grace: u64,
    visit: Option<Visit>,
    releasing: bool,
    release_backend: Option<Arc<dyn KioskBackend>>,
    reopen_after_release: bool,
    slice: KioskSlice,
    failures: u32,
    latencies: VecDeque<Duration>,
    /// What the health row says while reading, kept for transitions back from `Degraded`.
    ready: Option<String>,
}

fn clear(state: &mut KioskPollerState, ctx: &mut Ctx<'_>) {
    if state.slice != KioskSlice::default() {
        state.slice = KioskSlice::default();
        publish(state, ctx);
    }
}

fn publish(state: &KioskPollerState, ctx: &mut Ctx<'_>) {
    ctx.publish(SliceUpdate::Kiosk(Arc::new(state.slice.clone())));
}
