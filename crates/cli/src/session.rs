//! One runtime and one subscriber, with the waiting the commands share.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use runtime::market::MarketIntent;
use runtime::{
    Backends, Changes, HealthState, Intent, IntentError, IntentId, Outcome, Runtime, SliceId,
    Slices, Subscription,
};

/// How long a shutdown may take before the CLI says it is waiting.
const SHUTDOWN_NOTICE_AFTER: Duration = Duration::from_millis(500);

pub struct Session {
    runtime: Runtime,
    subscription: Subscription,
    wakes: mpsc::Receiver<()>,
    outcomes: Vec<(IntentId, Outcome)>,
    startup_status: IntentId,
}

/// Called with everything one pull found, so `watch` can print it as it arrives.
pub type Observer<'a> = &'a mut dyn FnMut(&Changes);

pub fn ignore(_: &Changes) {}

impl Session {
    /// Starts the runtime, waits for its first publish and asks the market module whether a
    /// token is held (the module has no startup hook of its own).
    pub fn start(backends: Backends) -> Result<Self, String> {
        Self::start_with_overlay(backends, None)
    }

    pub fn start_with_overlay(
        backends: Backends,
        overlay: Option<std::sync::Arc<dyn runtime::overlay::OverlayBackend>>,
    ) -> Result<Self, String> {
        let runtime = Runtime::start_with_overlay(backends, overlay, false)
            .map_err(|error| format!("cannot start the runtime: {error}"))?;
        let (wake, wakes) = mpsc::channel();
        let subscription = runtime.subscribe(move || {
            let _ = wake.send(());
        });
        let (startup_wake, startup_wakes) = mpsc::channel();
        let startup_subscription = runtime.subscribe(move || {
            let _ = startup_wake.send(());
        });
        let startup_status = runtime.dispatch(MarketIntent::RefreshStatus);
        let session = Self {
            runtime,
            subscription,
            wakes,
            outcomes: Vec::new(),
            startup_status,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let _ = startup_subscription.changes();
            let snapshot = session.runtime.snapshot();
            if snapshot.slices.health.runtime.state == HealthState::Failed {
                return Err(IntentError::CorePanicked.to_string());
            }
            if SliceId::ALL
                .into_iter()
                .all(|slice| snapshot.epoch(slice).get() > 0)
            {
                break;
            }
            if Instant::now() >= deadline {
                return Err("the runtime did not publish its first state".to_owned());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let _ = startup_wakes.recv_timeout(remaining);
        }
        Ok(session)
    }

    pub fn slices(&self) -> Slices {
        self.runtime.snapshot().slices
    }

    pub fn dispatch(&self, intent: impl Into<Intent>) -> IntentId {
        self.runtime.dispatch(intent)
    }

    fn drain(&mut self, observer: Observer<'_>) -> bool {
        let changes = self.subscription.changes();
        if changes.is_empty() {
            return false;
        }
        observer(&changes);
        self.outcomes.extend(
            changes
                .outcomes
                .iter()
                .filter(|(_, outcome)| outcome.is_final())
                .cloned(),
        );
        true
    }

    /// Waits up to `wait` for the next publish or outcome and hands it to `observer`. Returns
    /// whether anything arrived.
    pub fn pump(&mut self, wait: Duration, observer: Observer<'_>) -> bool {
        if self.drain(observer) {
            return true;
        }
        match self.wakes.recv_timeout(wait) {
            Ok(()) => {
                self.drain(observer);
                true
            }
            Err(_) => false,
        }
    }

    fn final_outcome(&self, id: IntentId) -> Option<Outcome> {
        self.outcomes
            .iter()
            .find(|(candidate, outcome)| *candidate == id && outcome.is_final())
            .map(|(_, outcome)| outcome.clone())
    }

    /// Waits for the final outcome of `id`; `None` when `timeout` passes first.
    pub fn wait_outcome(
        &mut self,
        id: IntentId,
        timeout: Duration,
        observer: Observer<'_>,
    ) -> Option<Outcome> {
        let deadline = Instant::now() + timeout;
        loop {
            self.drain(observer);
            if let Some(outcome) = self.final_outcome(id) {
                if id != self.startup_status {
                    self.outcomes.retain(|(candidate, _)| *candidate != id);
                }
                return Some(outcome);
            }
            let remaining = deadline.checked_duration_since(Instant::now())?;
            let _ = self.wakes.recv_timeout(remaining);
        }
    }

    /// The final outcome of the market status read dispatched at start.
    pub fn wait_startup(&mut self, timeout: Duration) -> Option<Outcome> {
        self.wait_outcome(self.startup_status, timeout, &mut ignore)
    }

    /// Dispatches `intent` and waits for its final outcome.
    pub fn run(
        &mut self,
        intent: impl Into<Intent>,
        timeout: Duration,
        observer: Observer<'_>,
    ) -> Option<Outcome> {
        let id = self.dispatch(intent);
        self.wait_outcome(id, timeout, observer)
    }

    /// Waits until the startup work has settled: the market's startup read is final, the
    /// catalogue and price rows have each reported (idle means nothing has been decided yet), and
    /// nothing has changed for `quiet`. Returns false when `max` ran out first.
    pub fn settle(&mut self, max: Duration, quiet: Duration, observer: Observer<'_>) -> bool {
        let deadline = Instant::now() + max;
        let mut last_change = Instant::now();
        loop {
            if self.drain(observer) {
                last_change = Instant::now();
            }
            let health = self.slices().health;
            if health.runtime.state == HealthState::Failed {
                return false;
            }
            let reported = health.catalog.state != HealthState::Idle
                && health.prices.state != HealthState::Idle
                && self.final_outcome(self.startup_status).is_some();
            if reported && last_change.elapsed() >= quiet {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let wait = quiet
                .saturating_sub(last_change.elapsed())
                .max(Duration::from_millis(5))
                .min(deadline - now);
            if self.wakes.recv_timeout(wait).is_ok() {
                last_change = Instant::now();
            }
        }
    }

    /// Stops the runtime, reporting when an in-flight operation takes longer than expected.
    pub fn shutdown(self) {
        if !self.runtime.shutdown_within(SHUTDOWN_NOTICE_AFTER) {
            eprintln!("voidview-cli: waiting for requests in flight to finish before exiting");
            self.runtime.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use runtime::access::{AccessBackend, PersistedSetup};
    use runtime::fake::FakeBackend;
    use runtime::{BackendError, IntentError};

    use super::*;

    struct PanickingAccess;

    impl AccessBackend for PanickingAccess {
        fn load_setup(&self) -> Result<Option<PersistedSetup>, BackendError> {
            panic!("scripted startup failure")
        }

        fn save_setup(&self, _: &PersistedSetup) -> Result<(), BackendError> {
            Ok(())
        }
    }

    #[test]
    fn cli_entry_starts_the_host_only_after_start_intent() {
        use runtime::access::{AccessMode, Preferences};
        use runtime::overlay::{OverlayBackend, OverlayFeed};
        use runtime::{CancelToken, OverlayIntent};
        struct Host(mpsc::Sender<()>);
        impl OverlayBackend for Host {
            fn run(
                &self,
                _: OverlayFeed,
                cancel: &CancelToken,
                ready: Box<dyn FnOnce(Result<(), BackendError>) + Send>,
            ) -> Result<(), BackendError> {
                self.0.send(()).unwrap();
                ready(Ok(()));
                cancel.sleep(Duration::from_secs(30));
                Ok(())
            }
        }
        let fake = Arc::new(FakeBackend::new().with_setup(PersistedSetup {
            mode: AccessMode::Overlay,
            preferences: Preferences::default(),
        }));
        let (tx, rx) = mpsc::channel();
        let mut session =
            Session::start_with_overlay(fake.backends(), Some(Arc::new(Host(tx)))).unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        assert_eq!(
            session.run(OverlayIntent::Start, Duration::from_secs(3), &mut ignore),
            Some(Outcome::Done)
        );
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        session.shutdown();
    }

    #[test]
    fn startup_keeps_initial_changes_and_status_outcome_for_observers() {
        let fake = Arc::new(FakeBackend::new());
        let mut session = Session::start(fake.backends()).unwrap();
        let mut changed = Vec::new();
        assert!(session.pump(Duration::ZERO, &mut |changes| {
            changed.extend(changes.changed());
        }));
        assert_eq!(changed.len(), SliceId::ALL.len());
        assert!(session.wait_startup(Duration::from_secs(3)).is_some());
        session.shutdown();
    }

    #[test]
    fn startup_core_panic_returns_the_fixed_failure_without_waiting_for_other_slices() {
        let fake = Arc::new(FakeBackend::new());
        let started = Instant::now();
        let result = Session::start(Backends {
            access: Arc::new(PanickingAccess),
            ..fake.backends()
        });
        let error = match result {
            Ok(_) => panic!("failed runtime reported startup success"),
            Err(error) => error,
        };
        assert_eq!(error, IntentError::CorePanicked.to_string());
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
