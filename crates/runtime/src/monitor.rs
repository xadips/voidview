//! Monitor generations: one run of the game monitor, retired and joined before the next starts,
//! and the plain-data payloads the monitor reports.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::model::{BackendHealth, HealthSlice, HealthState};

pub use runtime_api::{
    FissureEra, KioskEvent, LogSource, LogStamp, MonitorBackend, ObservationSink, PlayerKey,
    RelicPickerEvent, RewardEvent,
};

/// Applies a log-monitor health report. Only `health.log_monitor` changes; a report without a
/// success stamp keeps the previous one. Logs state changes, not repeats.
pub(crate) fn on_log_monitor(health: &mut HealthSlice, report: BackendHealth) {
    let previous = &health.log_monitor;
    if previous.state != report.state {
        match report.state {
            HealthState::Failed => tracing::warn!(message = %report.message, "log monitor failed"),
            HealthState::Ready => tracing::info!(message = %report.message, "log monitor ready"),
            HealthState::Idle => tracing::info!(message = %report.message, "log monitor idle"),
            state => tracing::info!(?state, message = %report.message, "log monitor state changed"),
        }
    }
    let last_success = report.last_success.or(previous.last_success);
    health.log_monitor = report.with_last_success(last_success);
}

/// A token captured by every worker and publication of one monitor run. Once a generation is
/// stopped or superseded it publishes nothing, even from a thread that outlived it.
#[derive(Clone, Debug)]
pub struct MonitorGeneration {
    id: u64,
    current: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    publication: Arc<Mutex<()>>,
}

impl MonitorGeneration {
    /// Makes `id` the current generation of `current`.
    pub fn new(id: u64, current: Arc<AtomicU64>) -> Self {
        current.store(id, Ordering::Release);
        Self {
            id,
            current,
            stop: Arc::new(AtomicBool::new(false)),
            publication: Arc::new(Mutex::new(())),
        }
    }

    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Returns after any publication in progress has finished; none starts afterwards.
    pub fn request_stop(&self) {
        let _publication = self
            .publication
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.stop.store(true, Ordering::Release);
    }

    pub fn is_current(&self) -> bool {
        !self.stop.load(Ordering::Acquire) && self.current.load(Ordering::Acquire) == self.id
    }

    /// Runs `publication` only while this generation is current; returns whether it ran.
    pub fn publish(&self, publication: impl FnOnce()) -> bool {
        let _publication = self
            .publication
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !self.is_current() {
            return false;
        }
        publication();
        true
    }
}

/// Which generation, if any, may report. Owned by the access state.
#[derive(Debug, Default)]
pub(crate) struct Generations {
    next: u64,
    current: Arc<AtomicU64>,
    active: Option<MonitorGeneration>,
}

impl Generations {
    /// Starts a new generation; the caller must have retired the previous one.
    pub(crate) fn begin(&mut self) -> MonitorGeneration {
        debug_assert!(self.active.is_none(), "a monitor generation is still live");
        self.next += 1;
        let generation = MonitorGeneration::new(self.next, Arc::clone(&self.current));
        self.active = Some(generation.clone());
        generation
    }

    /// Stops the live generation from publishing; its worker still has to be joined.
    pub(crate) fn retire(&mut self) {
        if let Some(generation) = self.active.take() {
            generation.request_stop();
        }
        self.current.store(0, Ordering::Release);
    }

    pub(crate) fn is_live(&self, id: u64) -> bool {
        self.active
            .as_ref()
            .is_some_and(|g| g.id() == id && g.is_current())
    }
}
