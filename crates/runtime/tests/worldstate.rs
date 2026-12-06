//! The worldstate slice, polling and `Refresh` through the runtime, against a scripted backend
//! using a scripted backend without sockets.

use crate::lock::lock;
use crate::wait::{WAIT, wait_until};

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use runtime::access::{AccessIntent, AccessMode, PersistedSetup, Preferences};
use runtime::fake::FakeBackend;
use runtime::worldstate::{
    NO_SOURCE, Timing, WorldstateBackend, WorldstateIntent, WorldstateSlice,
};
use runtime::{
    BackendError, Backends, Changes, IntentError, IntentId, Outcome, Runtime, SliceId, Subscription,
};
use warframe_worldstate::{FetchError, Worldstate};

struct Probe {
    subscription: Subscription,
    wakes: mpsc::Receiver<()>,
    seen: HashSet<SliceId>,
    outcomes: Vec<(IntentId, Outcome)>,
}

impl Probe {
    fn new(runtime: &Runtime) -> Self {
        let (wake, wakes) = mpsc::channel();
        let subscription = runtime.subscribe(move || {
            let _ = wake.send(());
        });
        Self {
            subscription,
            wakes,
            seen: HashSet::new(),
            outcomes: Vec::new(),
        }
    }

    fn pull(&mut self) -> Changes {
        self.wakes.recv_timeout(WAIT).expect("no wake-up");
        let changes = self.subscription.changes();
        self.seen.extend(changes.changed());
        self.outcomes.extend(changes.outcomes.iter().cloned());
        changes
    }

    fn initial(&mut self) {
        while self.seen.len() < SliceId::ALL.len() {
            self.pull();
        }
    }

    fn outcomes_of(&self, id: IntentId) -> Vec<Outcome> {
        self.outcomes
            .iter()
            .filter(|(i, _)| *i == id)
            .map(|(_, o)| o.clone())
            .collect()
    }

    fn finish(&mut self, id: IntentId) -> Outcome {
        loop {
            if let Some(outcome) = self.outcomes_of(id).into_iter().find(Outcome::is_final) {
                return outcome;
            }
            self.pull();
        }
    }

    fn accepted(&mut self, id: IntentId) {
        while !self.outcomes_of(id).contains(&Outcome::Accepted) {
            self.pull();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The seam without a source.

#[test]
fn without_a_source_the_slice_stays_empty_and_refresh_says_why() {
    let runtime = Runtime::start(Arc::new(FakeBackend::new()).backends()).expect("core thread");
    let mut probe = Probe::new(&runtime);
    probe.initial();

    let snapshot = runtime.snapshot();
    assert_eq!(snapshot.epoch(SliceId::Worldstate).get(), 1);
    assert_eq!(*snapshot.slices.worldstate, WorldstateSlice::default());

    let id = runtime.dispatch(WorldstateIntent::Refresh);
    assert_eq!(
        probe.finish(id),
        Outcome::Failed(IntentError::Backend(BackendError::Unavailable(
            NO_SOURCE.to_owned().into()
        )))
    );
    // Nothing polled, nothing published.
    assert_eq!(runtime.snapshot().epoch(SliceId::Worldstate).get(), 1);
    runtime.shutdown();
}

// ---------------------------------------------------------------------------------------------
// A scripted backend.

fn state(time_s: i64) -> Worldstate {
    Worldstate {
        time_s,
        ..Worldstate::default()
    }
}

type Step = Result<Worldstate, FetchError>;

/// Answers fetches from a script (the last step repeats). With a gate, each fetch waits for a
/// permit from the test; `entered` counts fetches that have started.
struct Scripted {
    steps: Mutex<VecDeque<Step>>,
    calls: AtomicUsize,
    gate: Option<Mutex<mpsc::Receiver<()>>>,
    clock: AtomicI64,
    panic_clock: std::sync::atomic::AtomicBool,
    timing: Timing,
}

struct Handles {
    backend: Arc<Scripted>,
    permits: Option<mpsc::Sender<()>>,
}

impl Handles {
    fn permit(&self) {
        self.permits
            .as_ref()
            .expect("gated backend")
            .send(())
            .expect("backend alive");
    }

    fn calls(&self) -> usize {
        self.backend.calls.load(Ordering::SeqCst)
    }

    fn wait_for_calls(&self, n: usize) {
        wait_until(&format!("{n} fetches"), || self.calls() >= n);
    }
}

fn timing(poll_ms: u64) -> Timing {
    Timing {
        poll: Duration::from_millis(poll_ms),
        backoff_base: Duration::from_millis(poll_ms),
        refusal_base: Duration::from_millis(poll_ms),
        backoff_cap: Duration::from_millis(poll_ms),
    }
}

const HOUR_MS: u64 = 3_600_000;
const CLOCK: i64 = 1_000_000;

fn scripted(steps: Vec<Step>, timing: Timing, gated: bool) -> Handles {
    let (permits, gate) = if gated {
        let (tx, rx) = mpsc::channel();
        (Some(tx), Some(Mutex::new(rx)))
    } else {
        (None, None)
    };
    Handles {
        backend: Arc::new(Scripted {
            steps: Mutex::new(steps.into()),
            calls: AtomicUsize::new(0),
            gate,
            clock: AtomicI64::new(CLOCK),
            panic_clock: std::sync::atomic::AtomicBool::new(false),
            timing,
        }),
        permits,
    }
}

impl WorldstateBackend for Scripted {
    fn fetch(&self) -> Result<Worldstate, FetchError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(gate) = &self.gate {
            // A closed gate (the test ended) releases the fetch as a failure.
            if lock(gate).recv_timeout(Duration::from_secs(20)).is_err() {
                return Err(FetchError::Unavailable);
            }
        }
        let mut steps = lock(&self.steps);
        if steps.len() > 1 {
            steps.pop_front().expect("a step")
        } else {
            steps.front().cloned().expect("a script")
        }
    }

    fn now_ms(&self) -> i64 {
        assert!(
            !self.panic_clock.swap(false, Ordering::SeqCst),
            "scripted worker panic"
        );
        self.clock.load(Ordering::SeqCst)
    }

    fn timing(&self) -> Timing {
        self.timing
    }
}

fn start(handles: &Handles) -> (Runtime, Probe) {
    let mut backends: Backends = Arc::new(FakeBackend::new()).backends();
    backends.worldstate = handles.backend.clone();
    let runtime = Runtime::start(backends).expect("core thread");
    let mut probe = Probe::new(&runtime);
    probe.initial();
    (runtime, probe)
}

fn slice(runtime: &Runtime) -> Arc<WorldstateSlice> {
    runtime.snapshot().slices.worldstate
}

#[test]
fn the_first_fetch_runs_at_startup_and_publishes() {
    let handles = scripted(vec![Ok(state(100))], timing(HOUR_MS), false);
    let (runtime, _probe) = start(&handles);
    wait_until("the first fetch", || {
        slice(&runtime).status.last_success_ms.is_some()
    });
    let published = slice(&runtime);
    assert_eq!(published.state.as_deref(), Some(&state(100)));
    assert_eq!(published.fetched_at_ms, Some(CLOCK));
    assert_eq!(published.status.last_success_ms, Some(CLOCK));
    assert_eq!(published.status.last_error, None);
    assert_eq!(published.status.backoff_until_ms, None);
    assert_eq!(published.status.consecutive_failures, 0);
    runtime.shutdown();
}

#[test]
fn unchanged_worldstate_updates_freshness_without_replacing_the_data() {
    let handles = scripted(
        vec![Ok(state(100)), Ok(state(100)), Ok(state(101))],
        timing(HOUR_MS),
        true,
    );
    let (runtime, mut probe) = start(&handles);
    handles.wait_for_calls(1);
    wait_until("first attempt", || slice(&runtime).status.refreshing);
    assert_eq!(slice(&runtime).status.last_attempt_ms, Some(CLOCK));
    handles.permit();
    wait_until("first success", || slice(&runtime).state.is_some());
    let first = slice(&runtime).state.clone().unwrap();

    handles.backend.clock.store(CLOCK + 1000, Ordering::SeqCst);
    let id = runtime.dispatch(WorldstateIntent::Refresh);
    handles.wait_for_calls(2);
    wait_until("second attempt", || {
        slice(&runtime).status.last_attempt_ms == Some(CLOCK + 1000)
    });
    assert!(slice(&runtime).status.refreshing);
    handles.permit();
    assert_eq!(probe.finish(id), Outcome::Done);
    let unchanged = slice(&runtime);
    assert_eq!(unchanged.status.last_success_ms, Some(CLOCK + 1000));
    assert!(!unchanged.status.refreshing);
    assert!(Arc::ptr_eq(&first, unchanged.state.as_ref().unwrap()));

    let id = runtime.dispatch(WorldstateIntent::Refresh);
    handles.wait_for_calls(3);
    handles.permit();
    assert_eq!(probe.finish(id), Outcome::Done);
    assert_eq!(slice(&runtime).state.as_deref(), Some(&state(101)));
    runtime.shutdown();
}

#[test]
fn refresh_wakes_a_worker_that_is_waiting_for_the_next_poll() {
    let handles = scripted(vec![Ok(state(100)), Ok(state(200))], timing(HOUR_MS), false);
    let (runtime, mut probe) = start(&handles);
    wait_until("the first fetch", || {
        slice(&runtime).status.last_success_ms.is_some()
    });
    assert_eq!(handles.calls(), 1);

    let started = Instant::now();
    let id = runtime.dispatch(WorldstateIntent::Refresh);
    assert_eq!(probe.finish(id), Outcome::Done);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "did not wait for the hour"
    );
    assert_eq!(handles.calls(), 2);
    assert_eq!(slice(&runtime).state.as_deref(), Some(&state(200)));
    // Done implies the slice is current, and the next poll is an hour away again.
    thread::sleep(Duration::from_millis(100));
    assert_eq!(handles.calls(), 2);
    runtime.shutdown();
}

#[test]
fn refresh_joins_the_fetch_in_flight_and_refreshes_share_it() {
    let handles = scripted(vec![Ok(state(100))], timing(HOUR_MS), true);
    let (runtime, mut probe) = start(&handles);
    handles.wait_for_calls(1); // the startup fetch, blocked at the gate

    let first = runtime.dispatch(WorldstateIntent::Refresh);
    let second = runtime.dispatch(WorldstateIntent::Refresh);
    probe.accepted(first);
    probe.accepted(second);
    assert!(
        probe.outcomes_of(first).iter().all(|o| !o.is_final()),
        "nothing completes before the fetch does"
    );

    handles.permit();
    assert_eq!(probe.finish(first), Outcome::Done);
    assert_eq!(probe.finish(second), Outcome::Done);
    assert_eq!(handles.calls(), 1, "both joined the startup fetch");
    assert_eq!(slice(&runtime).state.as_deref(), Some(&state(100)));
    runtime.shutdown();
}

#[test]
fn a_panicking_worker_reports_failure_and_refresh_recovers() {
    let handles = scripted(vec![Ok(state(100))], timing(HOUR_MS), true);
    let (runtime, mut probe) = start(&handles);
    handles.wait_for_calls(1);
    handles.backend.panic_clock.store(true, Ordering::SeqCst);
    let first = runtime.dispatch(WorldstateIntent::Refresh);
    probe.accepted(first);
    handles.permit();
    assert_eq!(
        probe.finish(first),
        Outcome::Failed(IntentError::Backend(BackendError::Unavailable(
            "worldstate: the worldstate fetch stopped unexpectedly".into()
        )))
    );
    assert_eq!(
        slice(&runtime).status.last_error.as_deref(),
        Some("the worldstate fetch stopped unexpectedly")
    );
    assert_eq!(slice(&runtime).status.backoff_until_ms, None);
    let retry = runtime.dispatch(WorldstateIntent::Refresh);
    handles.wait_for_calls(2);
    handles.permit();
    assert_eq!(probe.finish(retry), Outcome::Done);
    assert_eq!(slice(&runtime).state.as_deref(), Some(&state(100)));
    assert_eq!(slice(&runtime).status.last_error, None);
    runtime.shutdown();
}

#[test]
fn failures_back_off_exponentially_and_a_success_resets() {
    let steps = vec![
        Err(FetchError::Server(503)),
        Err(FetchError::Refused(429)),
        Err(FetchError::Server(500)),
        Ok(state(100)),
    ];
    let mut schedule = timing(50);
    schedule.backoff_base = Duration::from_millis(100);
    schedule.refusal_base = Duration::from_millis(200);
    schedule.backoff_cap = Duration::from_millis(300);
    let handles = scripted(steps, schedule, true);
    let (runtime, _probe) = start(&handles);

    handles.wait_for_calls(1);
    handles.permit();
    handles.wait_for_calls(2);
    let first = slice(&runtime);
    assert_eq!(first.state, None);
    assert_eq!(first.status.consecutive_failures, 1);
    assert_eq!(
        first.status.last_error.as_deref(),
        Some("the server failed (HTTP 503)")
    );
    assert_eq!(first.status.backoff_until_ms, Some(CLOCK + 100));
    assert_eq!(first.status.last_success_ms, None);

    handles.permit();
    handles.wait_for_calls(3);
    let second = slice(&runtime);
    assert_eq!(second.status.consecutive_failures, 2);
    assert!(
        second
            .status
            .last_error
            .as_deref()
            .expect("error")
            .contains("HTTP 429")
    );
    // Refusals start at 200 ms and double to 400, held at the 300 ms cap.
    assert_eq!(second.status.backoff_until_ms, Some(CLOCK + 300));

    handles.permit();
    handles.wait_for_calls(4);
    let third = slice(&runtime);
    assert_eq!(third.status.consecutive_failures, 3);
    assert_eq!(third.status.backoff_until_ms, Some(CLOCK + 300), "capped");

    handles.permit();
    wait_until("the recovery", || {
        slice(&runtime).status.last_success_ms.is_some()
    });
    let recovered = slice(&runtime);
    assert_eq!(recovered.state.as_deref(), Some(&state(100)));
    assert_eq!(recovered.status.last_error, None);
    assert_eq!(recovered.status.backoff_until_ms, None);
    assert_eq!(recovered.status.consecutive_failures, 0);
    assert_eq!(recovered.status.last_success_ms, Some(CLOCK));
    runtime.shutdown();
}

#[test]
fn a_failed_refresh_reports_the_error_and_keeps_the_last_data() {
    let steps = vec![Ok(state(100)), Err(FetchError::Refused(403))];
    let handles = scripted(steps, timing(HOUR_MS), false);
    let (runtime, mut probe) = start(&handles);
    wait_until("the first fetch", || {
        slice(&runtime).status.last_success_ms.is_some()
    });

    let id = runtime.dispatch(WorldstateIntent::Refresh);
    assert_eq!(
        probe.finish(id),
        Outcome::Failed(IntentError::Backend(BackendError::Unavailable(
            "worldstate: the server refused the request (HTTP 403)".into()
        )))
    );
    let after = slice(&runtime);
    assert_eq!(
        after.state.as_deref(),
        Some(&state(100)),
        "the last good data stays"
    );
    assert_eq!(after.status.consecutive_failures, 1);
    assert_eq!(after.status.last_success_ms, Some(CLOCK));
    assert!(after.status.last_error.is_some());
    runtime.shutdown();
}

#[test]
fn refresh_retries_at_once_after_a_failed_poll() {
    let steps = vec![Err(FetchError::Server(502)), Ok(state(100))];
    let handles = scripted(steps, timing(HOUR_MS), false);
    let (runtime, mut probe) = start(&handles);
    wait_until("the first failure", || {
        slice(&runtime).status.last_error.is_some()
    });
    assert_eq!(slice(&runtime).status.consecutive_failures, 1);
    // The startup poll failed and the next one is an hour away: Refresh retries now.
    let id = runtime.dispatch(WorldstateIntent::Refresh);
    assert_eq!(probe.finish(id), Outcome::Done);
    assert_eq!(slice(&runtime).status.consecutive_failures, 0);
    runtime.shutdown();
}

#[test]
fn shutdown_does_not_wait_for_a_worker_that_is_waiting_or_fetching() {
    // Waiting out an hour.
    let handles = scripted(vec![Ok(state(100))], timing(HOUR_MS), false);
    let (runtime, _probe) = start(&handles);
    wait_until("the first fetch", || {
        slice(&runtime).status.last_success_ms.is_some()
    });
    let started = Instant::now();
    runtime.shutdown();
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );

    // Blocked inside a fetch that never answers: the worker abandons it.
    let handles = scripted(vec![Ok(state(100))], timing(HOUR_MS), true);
    let (runtime, mut probe) = start(&handles);
    handles.wait_for_calls(1);
    let pending = runtime.dispatch(WorldstateIntent::Refresh);
    probe.accepted(pending);
    let started = Instant::now();
    runtime.shutdown();
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    // Let the abandoned helper thread finish.
    drop(handles.permits);
}

#[test]
fn an_access_downgrade_leaves_polling_alone() {
    for modes in [
        vec![AccessMode::Overlay, AccessMode::Companion],
        vec![AccessMode::Companion],
    ] {
        let steps = vec![Ok(state(100)), Ok(state(200)), Ok(state(300))];
        let handles = scripted(steps, timing(HOUR_MS), false);
        let mut backends: Backends = Arc::new(FakeBackend::new().with_setup(PersistedSetup {
            mode: AccessMode::Full,
            preferences: Preferences::default(),
        }))
        .backends();
        backends.worldstate = handles.backend.clone();
        let runtime = Runtime::start(backends).expect("core thread");
        let mut probe = Probe::new(&runtime);
        probe.initial();
        wait_until("the first fetch", || {
            slice(&runtime).status.last_success_ms.is_some()
        });

        for (step, mode) in modes.into_iter().enumerate() {
            let id = runtime.dispatch(AccessIntent::SetAccessMode(mode));
            assert_eq!(probe.finish(id), Outcome::Done);
            let id = runtime.dispatch(WorldstateIntent::Refresh);
            assert_eq!(probe.finish(id), Outcome::Done);
            assert_eq!(
                slice(&runtime).state.as_deref(),
                Some(&state(200 + step as i64 * 100))
            );
        }
        runtime.shutdown();
    }
}
