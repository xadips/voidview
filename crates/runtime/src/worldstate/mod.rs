//! Poll and publish public worldstate. Network access is permitted in every access mode.
//! One cancellable worker fetches at a time; during a request it checks cancellation and abandons
//! the helper thread, which ends at the request timeout. Failures retain last good data, and
//! consumers compute cycles at render time. Explicit refresh starts or joins the active fetch.
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use warframe_worldstate::{FetchError, Worldstate};

/// The parsed types, names and cycle formulas, for consumers that do not depend on the crate.
pub use warframe_worldstate as data;

use crate::core::{self, Ctx};
use crate::hub::SliceUpdate;
use crate::intent::{IntentError, IntentId, Outcome};
use crate::model::BackendError;
use crate::worker::{CancelToken, Capability};

/// What `Refresh` says when the backend has no worldstate source.
pub const NO_SOURCE: &str = "this backend has no worldstate source";

/// How often a waiting or fetching worker looks at its cancel token.
const CANCEL_CHECK: Duration = Duration::from_millis(250);

/// What the timers page and `voidview-cli timers` read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldstateSlice {
    /// The last worldstate fetched, kept through later failures.
    pub state: Option<Arc<Worldstate>>,
    /// When `state` was fetched, Unix milliseconds on the local clock.
    pub fetched_at_ms: Option<i64>,
    pub status: WorldstateStatus,
}

/// How polling is going, written only when something changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldstateStatus {
    /// The last actual fetch attempt, Unix milliseconds.
    pub last_attempt_ms: Option<i64>,
    /// Whether a fetch is in flight.
    pub refreshing: bool,
    /// True only after this run has completed a successful network fetch.
    pub refreshed: bool,
    /// The last successful fetch that was published, Unix milliseconds.
    pub last_success_ms: Option<i64>,
    /// The last failure's text, cleared by a success.
    pub last_error: Option<String>,
    /// When the next attempt is due after a failure, Unix milliseconds.
    pub backoff_until_ms: Option<i64>,
    /// Failures since the last success.
    pub consecutive_failures: u32,
}

/// The polling schedule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Timing {
    /// Between a successful fetch and the next.
    pub poll: Duration,
    /// After the first failure; doubles with each further one.
    pub backoff_base: Duration,
    /// After the first refusal (403, 429); doubles likewise.
    pub refusal_base: Duration,
    pub backoff_cap: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(60),
            backoff_base: Duration::from_secs(120),
            refusal_base: Duration::from_secs(300),
            backoff_cap: Duration::from_secs(900),
        }
    }
}

impl Timing {
    /// How long to wait after the `failures`-th failure in a row (at least 1).
    pub fn backoff(&self, failures: u32, refused: bool) -> Duration {
        let base = if refused {
            self.refusal_base
        } else {
            self.backoff_base
        };
        let doublings = failures.saturating_sub(1).min(20);
        base.saturating_mul(1 << doublings).min(self.backoff_cap)
    }
}

/// A validated saved generation and the most recent actual attempt.
#[derive(Debug)]
pub struct CachedWorldstate {
    pub state: Option<Worldstate>,
    pub fetched_at_ms: Option<i64>,
    pub last_attempt_ms: Option<i64>,
    pub failed: bool,
}

/// A validated result that only an active worker may commit to disk.
pub struct PendingWorldstate {
    pub state: Worldstate,
    pub cache_payload: Option<Vec<u8>>,
}

/// A real request's display time and a monotonic, subsecond persistence key.
#[derive(Clone, Copy, Debug)]
pub struct WorldstateAttempt {
    pub started_ms: i64,
    pub order: u64,
}

impl WorldstateAttempt {
    pub fn new(started_ms: i64) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static LAST: AtomicU64 = AtomicU64::new(0);
        let clock = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |now| u64::try_from(now.as_nanos()).unwrap_or(u64::MAX));
        let next = |previous: u64| clock.max(previous.saturating_add(1));
        // The closure always answers, so the update cannot fail; both arms carry the prior value.
        let previous = LAST
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |previous| {
                Some(next(previous))
            })
            .unwrap_or_else(|actual| actual);
        let order = next(previous);
        Self { started_ms, order }
    }
}

/// Where the worldstate comes from.
pub trait WorldstateBackend: Send + Sync {
    /// Fetches and parses once. Blocking: runs on a helper thread of a `Network` worker.
    fn fetch(&self) -> Result<Worldstate, FetchError>;

    /// Fetch without committing: the helper can outlive a cancelled worker.
    fn fetch_pending(&self) -> Result<PendingWorldstate, FetchError> {
        self.fetch().map(|state| PendingWorldstate {
            state,
            cache_payload: None,
        })
    }

    /// Called by the active worker only, after it accepts a response.
    fn commit_success(
        &self,
        _pending: &PendingWorldstate,
        _attempt: WorldstateAttempt,
        _finished_ms: i64,
    ) {
    }
    fn commit_failure(&self, _attempt: WorldstateAttempt) {}

    /// Reads a previously validated generation off the core thread.
    fn cached(&self) -> Option<CachedWorldstate> {
        None
    }

    /// Whether a saved generation can be read even when the client is unavailable.
    fn has_cache(&self) -> bool {
        false
    }

    /// False when there is no source: nothing is polled and `Refresh` fails.
    fn available(&self) -> bool {
        true
    }

    /// The local clock, Unix milliseconds.
    fn now_ms(&self) -> i64 {
        system_now_ms()
    }

    fn timing(&self) -> Timing {
        Timing::default()
    }
}

pub(crate) fn system_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// Fetches nothing.
pub struct NoWorldstate;

impl WorldstateBackend for NoWorldstate {
    fn fetch(&self) -> Result<Worldstate, FetchError> {
        Err(FetchError::Unavailable)
    }

    fn available(&self) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorldstateIntent {
    /// Fetch now instead of waiting for the next poll; joins a fetch already running.
    Refresh,
}

/// Why a fetch failed, as the core needs it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FetchFailure {
    pub message: String,
    /// HTTP 403 or 429.
    pub refused: bool,
}

impl FetchFailure {
    fn panicked() -> Self {
        Self {
            message: "the worldstate fetch stopped unexpectedly".to_owned(),
            refused: false,
        }
    }
}

impl From<FetchError> for FetchFailure {
    fn from(error: FetchError) -> Self {
        Self {
            refused: error.is_refusal(),
            message: error.to_string(),
        }
    }
}

/// A worldstate worker's result.
#[derive(Debug)]
pub enum Event {
    /// One fetch ended; `at_ms` is the local clock when it did, when known.
    Fetched {
        // Boxed: a worldstate is large and the core's event enum holds every module's events.
        result: Box<Result<Worldstate, FetchFailure>>,
        at_ms: Option<i64>,
    },
    /// The worker was cancelled while it waited or fetched.
    Stopped,
}

/// Where a worker is, shared with the core so a `Refresh` can wake it or join it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    /// Waiting out its delay.
    Waiting,
    /// A `Refresh` asked it to stop waiting.
    Requested,
    /// The fetch started (or is about to).
    Fetching,
}

struct Trigger {
    phase: Mutex<Phase>,
    wake: Condvar,
}

impl Trigger {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            phase: Mutex::new(Phase::Waiting),
            wake: Condvar::new(),
        })
    }

    /// Makes a waiting worker fetch now; a worker already fetching is left to finish.
    fn request(&self) {
        let mut phase = self.phase.lock().unwrap_or_else(PoisonError::into_inner);
        if *phase == Phase::Waiting {
            *phase = Phase::Requested;
            self.wake.notify_all();
        }
    }

    /// Waits until `delay` has passed or a request arrives, then marks the fetch as started.
    /// `false` when cancelled first.
    fn wait(&self, delay: Duration, cancel: &CancelToken) -> bool {
        let deadline = Instant::now() + delay;
        let mut phase = self.phase.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if cancel.is_cancelled() {
                return false;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if *phase == Phase::Requested || remaining.is_zero() {
                *phase = Phase::Fetching;
                return true;
            }
            phase = self
                .wake
                .wait_timeout(phase, remaining.min(CANCEL_CHECK))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

type Panicked<T> = Result<T, Box<dyn std::any::Any + Send>>;

/// One worker's whole life: wait, fetch, report.
fn run(
    backend: &Arc<dyn WorldstateBackend>,
    trigger: &Trigger,
    delay: Duration,
    cancel: &CancelToken,
    commands: &mpsc::Sender<core::Command>,
    load_cached: bool,
) -> Event {
    if load_cached && let Some(cached) = backend.cached() {
        let _ = commands.send(core::Command::WorldstateCached(Box::new(cached)));
    }
    if !backend.available() {
        return Event::Stopped;
    }
    if !trigger.wait(delay, cancel) {
        return Event::Stopped;
    }
    let attempt = WorldstateAttempt::new(backend.now_ms());
    let _ = commands.send(core::Command::WorldstateStarted(attempt.started_ms));
    // The helper owns a clone of the backend (a client and a URL, no credentials) and a sender.
    // It ends by itself: the client's total timeout is 30 s and the body read is bounded, so it
    // outlives a cancelled worker by at most that long. It touches no runtime state; if nobody
    // is receiving any more, its `send` fails and the result is dropped.
    let (send, receive) = mpsc::channel::<Panicked<Result<PendingWorldstate, FetchError>>>();
    let helper = Arc::clone(backend);
    let spawned = thread::Builder::new()
        .name("voidview-worldstate-fetch".into())
        .spawn(move || {
            let result = panic::catch_unwind(AssertUnwindSafe(|| helper.fetch_pending()));
            let _ = send.send(result);
        });
    let outcome = if spawned.is_ok() {
        loop {
            match receive.recv_timeout(CANCEL_CHECK) {
                Ok(result) => break result,
                Err(RecvTimeoutError::Timeout) => {
                    if cancel.is_cancelled() {
                        // The helper ends with the request's own timeout; nothing waits for it.
                        return Event::Stopped;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    break Err(Box::new("the fetch thread vanished") as _);
                }
            }
        }
    } else {
        panic::catch_unwind(AssertUnwindSafe(|| backend.fetch_pending()))
    };
    if cancel.is_cancelled() {
        return Event::Stopped;
    }
    let at_ms = backend.now_ms();
    let result = match outcome {
        Ok(Ok(pending)) => {
            backend.commit_success(&pending, attempt, at_ms);
            Ok(pending.state)
        }
        Ok(Err(error)) => {
            backend.commit_failure(attempt);
            Err(FetchFailure::from(error))
        }
        Err(_) => {
            backend.commit_failure(attempt);
            Err(FetchFailure::panicked())
        }
    };
    Event::Fetched {
        result: Box::new(result),
        at_ms: Some(at_ms),
    }
}

#[derive(Default)]
pub(crate) struct WorldstateState {
    /// Kept from `on_start`: the core's `on_event` call passes no backend.
    backend: Option<Arc<dyn WorldstateBackend>>,
    slice: WorldstateSlice,
    /// The worker that is waiting or fetching, if any.
    trigger: Option<Arc<Trigger>>,
    cache_loaded: bool,
    /// Every `Refresh` joined to the fetch in flight.
    waiters: Vec<IntentId>,
}

fn spawn_worker(
    state: &mut WorldstateState,
    backend: &Arc<dyn WorldstateBackend>,
    delay: Duration,
    ctx: &mut Ctx<'_>,
) -> Result<(), IntentError> {
    let trigger = Trigger::new();
    let (job_backend, job_trigger) = (Arc::clone(backend), Arc::clone(&trigger));
    let commands = ctx.command_sender();
    let load_cached = !state.cache_loaded;
    ctx.spawn(
        "worldstate",
        Capability::Network,
        None,
        core::Event::Worldstate(Event::Fetched {
            result: Box::new(Err(FetchFailure::panicked())),
            at_ms: None,
        }),
        move |cancel| {
            core::Event::Worldstate(run(
                &job_backend,
                &job_trigger,
                delay,
                cancel,
                &commands,
                load_cached,
            ))
        },
    )?;
    state.trigger = Some(trigger);
    state.cache_loaded = true;
    Ok(())
}

fn publish(state: &WorldstateState, ctx: &mut Ctx<'_>) {
    ctx.publish(SliceUpdate::Worldstate(Arc::new(state.slice.clone())));
}

pub(crate) fn on_cached(state: &mut WorldstateState, cached: CachedWorldstate, ctx: &mut Ctx<'_>) {
    if state.slice.state.is_none() {
        state.slice.state = cached.state.map(Arc::new);
        state.slice.fetched_at_ms = cached.fetched_at_ms;
        state.slice.status.last_success_ms = cached.fetched_at_ms;
        state.slice.status.last_attempt_ms = cached.last_attempt_ms;
        state.slice.status.last_error = cached.failed.then(|| "Last refresh failed".to_owned());
        publish(state, ctx);
    }
}

pub(crate) fn on_started(state: &mut WorldstateState, at_ms: i64, ctx: &mut Ctx<'_>) {
    state.slice.status.last_attempt_ms = Some(at_ms);
    state.slice.status.refreshing = true;
    publish(state, ctx);
}

/// Starts polling: the first fetch is immediate.
pub(crate) fn on_start(
    state: &mut WorldstateState,
    backend: &Arc<dyn WorldstateBackend>,
    ctx: &mut Ctx<'_>,
) {
    state.backend = Some(Arc::clone(backend));
    if !backend.available() && !backend.has_cache() {
        return;
    }
    if let Err(error) = spawn_worker(state, backend, Duration::ZERO, ctx) {
        tracing::warn!(%error, "could not start the worldstate worker");
    }
}

pub(crate) fn handle(
    state: &mut WorldstateState,
    backend: &Arc<dyn WorldstateBackend>,
    id: IntentId,
    intent: WorldstateIntent,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    match intent {
        WorldstateIntent::Refresh => {
            if !backend.available() {
                return Outcome::Failed(IntentError::Backend(BackendError::Unavailable(
                    NO_SOURCE.to_owned().into(),
                )));
            }
            match &state.trigger {
                // Waiting: wake it. Fetching: join it. Either way it answers this refresh.
                Some(trigger) => trigger.request(),
                None => {
                    if let Err(error) = spawn_worker(state, backend, Duration::ZERO, ctx) {
                        return Outcome::Failed(error);
                    }
                }
            }
            state.waiters.push(id);
            Outcome::Accepted
        }
    }
}

pub(crate) fn on_event(state: &mut WorldstateState, event: Event, ctx: &mut Ctx<'_>) {
    state.trigger = None;
    let Some(backend) = state.backend.clone() else {
        return;
    };
    let timing = backend.timing();
    let (outcome, delay) = match event {
        Event::Stopped => (Outcome::Failed(IntentError::Cancelled), timing.poll),
        Event::Fetched { result, at_ms } => match *result {
            Ok(fetched) => {
                if state.slice.state.as_deref() != Some(&fetched) {
                    state.slice.state = Some(Arc::new(fetched));
                }
                state.slice.fetched_at_ms = at_ms;
                state.slice.status = WorldstateStatus {
                    last_attempt_ms: state.slice.status.last_attempt_ms,
                    last_success_ms: at_ms,
                    refreshed: true,
                    ..WorldstateStatus::default()
                };
                publish(state, ctx);
                (Outcome::Done, timing.poll)
            }
            Err(failure) => {
                let failures = state.slice.status.consecutive_failures.saturating_add(1);
                let delay = timing.backoff(failures, failure.refused);
                tracing::warn!(error = %failure.message, failures, "worldstate fetch failed");
                state.slice.status = WorldstateStatus {
                    last_attempt_ms: state.slice.status.last_attempt_ms,
                    refreshing: false,
                    refreshed: state.slice.status.refreshed,
                    last_success_ms: state.slice.status.last_success_ms,
                    last_error: Some(failure.message.clone()),
                    backoff_until_ms: at_ms.map(|at_ms| at_ms.saturating_add(delay_ms(delay))),
                    consecutive_failures: failures,
                };
                publish(state, ctx);
                (
                    Outcome::Failed(IntentError::Backend(BackendError::Unavailable(
                        format!("worldstate: {}", failure.message).into(),
                    ))),
                    delay,
                )
            }
        },
    };
    for waiter in state.waiters.drain(..) {
        ctx.complete(waiter, outcome.clone());
    }
    if backend.available()
        && let Err(error) = spawn_worker(state, &backend, delay, ctx)
    {
        tracing::warn!(%error, "could not restart the worldstate worker");
        state.slice.status.last_error =
            Some(format!("polling stopped ({error}); a refresh restarts it"));
        state.slice.status.backoff_until_ms = None;
        publish(state, ctx);
    }
}

fn delay_ms(delay: Duration) -> i64 {
    i64::try_from(delay.as_millis()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_from_the_base_and_stops_at_the_cap() {
        let timing = Timing::default();
        let secs = |failures, refused| timing.backoff(failures, refused).as_secs();
        assert_eq!(
            [1, 2, 3, 4, 5, 40].map(|n| secs(n, false)),
            [120, 240, 480, 900, 900, 900]
        );
        assert_eq!(
            [1, 2, 3, 4, 40].map(|n| secs(n, true)),
            [300, 600, 900, 900, 900]
        );
        assert_eq!(secs(0, false), 120, "zero counts as the first failure");
    }

    #[test]
    fn the_cap_holds_with_extreme_settings() {
        let timing = Timing {
            poll: Duration::MAX,
            backoff_base: Duration::MAX,
            refusal_base: Duration::MAX,
            backoff_cap: Duration::from_secs(5),
        };
        assert_eq!(timing.backoff(u32::MAX, true), Duration::from_secs(5));
    }

    #[test]
    fn a_trigger_wakes_a_waiting_worker_and_honours_cancel() {
        let trigger = Trigger::new();
        let cancel = CancelToken::new();
        let waiter = {
            let (trigger, cancel) = (Arc::clone(&trigger), cancel.clone());
            thread::spawn(move || trigger.wait(Duration::from_secs(60), &cancel))
        };
        thread::sleep(Duration::from_millis(30));
        trigger.request();
        assert!(waiter.join().expect("waiter"));

        let trigger = Trigger::new();
        let cancel = CancelToken::new();
        let started = Instant::now();
        let waiter = {
            let (trigger, cancel) = (Arc::clone(&trigger), cancel.clone());
            thread::spawn(move || trigger.wait(Duration::from_secs(60), &cancel))
        };
        cancel.cancel();
        assert!(!waiter.join().expect("waiter"));
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
