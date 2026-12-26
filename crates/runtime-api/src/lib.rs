//! Monitor observations and cancellation, independent of the runtime implementation.
#![forbid(unsafe_code)]

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

/// Set by the core when a worker must stop. Waiters are woken immediately on cancellation.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<CancelState>);

#[derive(Debug, Default)]
struct CancelState {
    cancelled: AtomicBool,
    waiters: Mutex<Vec<Weak<CancelWaiter>>>,
}

#[derive(Debug, Default)]
struct CancelWaiter {
    state: Mutex<WaitState>,
    wake: Condvar,
}

#[derive(Debug, Default)]
struct WaitState {
    cancelled: bool,
    waker: Option<Waker>,
}

/// A standard-library-only future that completes when its token is cancelled.
pub struct Cancelled {
    waiter: Arc<CancelWaiter>,
}

impl Future for Cancelled {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut state = self
            .waiter
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.cancelled {
            Poll::Ready(())
        } else {
            state.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        let mut waiters = self
            .0
            .waiters
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.0.cancelled.store(true, Ordering::SeqCst);
        let mut wakers = Vec::new();
        for waiter in waiters.drain(..).filter_map(|waiter| waiter.upgrade()) {
            let mut state = waiter.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.cancelled = true;
            if let Some(waker) = state.waker.take() {
                wakers.push(waker);
            }
            waiter.wake.notify_all();
        }
        drop(waiters);
        for waker in wakers {
            waker.wake();
        }
    }

    fn register(&self, waiter: &Arc<CancelWaiter>) {
        let mut waiters = self
            .0
            .waiters
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.is_cancelled() {
            waiter
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .cancelled = true;
        } else {
            waiters.retain(|waiter| waiter.strong_count() != 0);
            waiters.push(Arc::downgrade(waiter));
        }
    }

    /// Resolves on cancellation, including if cancellation raced registration.
    pub fn cancelled(&self) -> Cancelled {
        let waiter = Arc::new(CancelWaiter::default());
        self.register(&waiter);
        Cancelled { waiter }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    /// Sleeps for `duration`, returning false if cancelled before the wait completes.
    pub fn sleep(&self, duration: Duration) -> bool {
        Self::sleep_any(&[self], duration)
    }

    /// Sleeps until the duration elapses or any of the tokens is cancelled.
    pub fn sleep_any(tokens: &[&Self], duration: Duration) -> bool {
        let waiter = Arc::new(CancelWaiter::default());
        for token in tokens {
            token.register(&waiter);
        }
        let state = waiter.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (state, _) = waiter
            .wake
            .wait_timeout_while(state, duration, |state| !state.cancelled)
            .unwrap_or_else(PoisonError::into_inner);
        !state.cancelled
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HealthState {
    Ready,
    /// Enabled, unimpaired, nothing to do yet.
    #[default]
    Idle,
    Degraded,
    Failed,
    /// Prohibited by the current access mode.
    Off,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BackendHealth {
    pub state: HealthState,
    pub message: String,
    /// Unix seconds of the last success.
    pub last_success: Option<u64>,
}

impl BackendHealth {
    pub fn new(state: HealthState, message: impl Into<String>) -> Self {
        Self {
            state,
            message: message.into(),
            last_success: None,
        }
    }

    pub fn with_last_success(mut self, last_success: Option<u64>) -> Self {
        self.last_success = last_success;
        self
    }
}

/// The source that delivered a log observation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LogSource {
    #[default]
    EeLog,
    ProtonDebugStr,
    Dbwin,
}

/// When a log line was written, as far as the log says.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LogStamp {
    /// The source which delivered the line.
    pub source: LogSource,
    /// When the production monitor received this observation.
    pub observed_at: Option<Instant>,
    /// The engine uptime the line opens with, in milliseconds. A line without one inherits the
    /// uptime of the line above it; `None` until any line has carried one.
    pub uptime_ms: Option<u64>,
    /// How long before it was read the line probably happened. `EE.log` is flushed lazily, so a
    /// line can reach the monitor seconds after the event it describes.
    pub stale_ms: u64,
}

/// A player's in-game account key as the log prints it. It is not a name, but it is an account
/// identifier: `Debug` hides it, so an observation can be logged.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct PlayerKey(String);

impl PlayerKey {
    pub fn new(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for PlayerKey {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for PlayerKey {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl fmt::Debug for PlayerKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PlayerKey(..)")
    }
}

/// One step of a relic reward screen, as `EE.log` narrates it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RewardEvent {
    /// The squad's relics were loaded: minutes before the screen, so a poller can arm early.
    RelicsLoaded { relic_paths: Vec<String> },
    /// The reward screen opened.
    Opened,
    /// A squad member's reward arrived.
    ResponderReceived { player: PlayerKey, is_local: bool },
    /// A squad member's reward is still awaited.
    ResponderExpected { player: PlayerKey },
    /// Every reward arrived; `screen_order` is the order of the cards, starting at the local
    /// player.
    ResponsesComplete {
        responders: Vec<PlayerKey>,
        screen_order: Vec<PlayerKey>,
        local_reward_path: Option<String>,
        local_player: Option<PlayerKey>,
    },
    /// The cards are on screen: how many there are.
    Choices {
        expected_choices: usize,
        local_reward_path: Option<String>,
    },
    /// The reward screen shut down.
    Closed,
}

/// One step of a Ducat Kiosk visit, as `EE.log` narrates it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KioskEvent {
    Opened,
    /// The grid was (re)built: anchors move.
    GridPopulated,
    /// A close report, not a verdict: a sale confirm rebuilds the screen mid-visit, so the
    /// consumer waits out a grace window for a reopen.
    Closed,
}

/// The era announced by the current fissure mission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FissureEra {
    Lith,
    Meso,
    Neo,
    Axi,
    Requiem,
    Omnia,
    Vanguard,
}

/// A locally consumed relic, timestamped in the game session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RelicPickerSpend {
    pub name: String,
    pub refinement: &'static str,
    pub consumed_unix: u64,
}

/// A log cue for the mission's relic selection screen. Pixels verify the picker.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RelicPickerEvent {
    Opened,
    /// A picker opened immediately after an in-mission reward screen.
    RoundOpened(FissureEra),
    RoundOpenedWithSpends {
        era: FissureEra,
        spends: Arc<[RelicPickerSpend]>,
    },
    Closed,
}

/// A confirmed game trade. Debug output deliberately omits account and item data.
#[derive(Clone, PartialEq)]
pub struct CompletedTrade {
    pub at: u64,
    pub uptime_ms: u64,
    pub partner: String,
    pub offered: Vec<(String, u32)>,
    pub received: Vec<(String, u32)>,
}

impl std::fmt::Debug for CompletedTrade {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CompletedTrade(<redacted>)")
    }
}

/// What the monitor thread reports.
#[derive(Clone, Debug, PartialEq)]
pub enum Observation {
    GameProcess {
        running: bool,
    },
    /// A different game instance replaced the old one between process polls.
    GameReplaced,
    /// A strictly parsed session login signal; carries no identity.
    AccountLogin,
    /// A strictly parsed session logout signal; carries no identity.
    AccountLogout,
    /// A sync marker was observed before the coalesced refresh is ready.
    InventoryVerificationRequired,
    /// The game logged a complete inventory sync; in Full mode the inventory is read again.
    InventorySynced,
    /// A trade confirmed by the game.
    TradeCompleted(CompletedTrade),
    /// A locally selected relic reward, with no item or account data.
    RelicOpened {
        at: u64,
        uptime_ms: u64,
    },
    /// The log monitor's own state. The core writes `health.log_monitor` and nothing else, and a
    /// report without a `last_success` keeps the one already there.
    LogMonitor(BackendHealth),
    /// A relic reward screen event read from the log.
    RewardScreen {
        event: RewardEvent,
        at: LogStamp,
    },
    /// A candidate relic picker lifecycle event from the log.
    RelicPicker {
        event: RelicPickerEvent,
        at: LogStamp,
    },
    /// A candidate Riven cycling cue. Pixels, not the log, decide whether a comparison exists.
    RivenCycle {
        at: LogStamp,
    },
    /// Correlated Riven chat-link preview open or close, without log content.
    RivenChatPreview {
        open: bool,
        at: LogStamp,
    },
    /// A private chat tab opened, with no sender or message content.
    WhisperTab {
        at: LogStamp,
    },
    /// A Ducat Kiosk event read from the log.
    Kiosk {
        event: KioskEvent,
        at: LogStamp,
    },
}

/// A generation-stamped callback that rejects publication after retirement.
#[derive(Clone)]
pub struct ObservationSink {
    generation: u64,
    send: Arc<dyn Fn(Observation) -> bool + Send + Sync>,
}

impl ObservationSink {
    pub fn new(
        generation: u64,
        send: impl Fn(Observation) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            generation,
            send: Arc::new(send),
        }
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn send(&self, observation: Observation) -> bool {
        (self.send)(observation)
    }
}

impl fmt::Debug for ObservationSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObservationSink")
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

pub trait MonitorBackend: Send + Sync {
    fn run(&self, sink: ObservationSink, cancel: &CancelToken);
    fn run_with_private_history(
        &self,
        sink: ObservationSink,
        cancel: &CancelToken,
        _enabled: bool,
    ) {
        self.run(sink, cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::{Observation, ObservationSink, PlayerKey};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn player_key_debug_is_redacted() {
        assert_eq!(
            format!("{:?}", PlayerKey::new("private-key")),
            "PlayerKey(..)"
        );
    }

    #[test]
    fn sink_propagates_retirement_without_queueing() {
        let live = Arc::new(AtomicBool::new(true));
        let state = Arc::clone(&live);
        let sink = ObservationSink::new(7, move |_| state.load(Ordering::SeqCst));
        assert_eq!(sink.generation(), 7);
        assert!(sink.send(Observation::GameReplaced));
        live.store(false, Ordering::SeqCst);
        assert!(!sink.send(Observation::GameReplaced));
    }
}
