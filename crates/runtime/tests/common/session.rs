use super::wait::{WAIT, wait_until};

/// A runtime under test with one subscriber that reads outcomes.
// Each suite module can extend its own session type with scenario-specific methods.
pub struct Session<Kind = ()> {
    pub runtime: runtime::Runtime,
    pub fake: std::sync::Arc<runtime::fake::FakeBackend>,
    pub subscription: runtime::Subscription,
    pub wakes: std::sync::mpsc::Receiver<()>,
    pub outcomes: Vec<(runtime::IntentId, runtime::Outcome)>,
    kind: std::marker::PhantomData<Kind>,
}

impl<Kind> Session<Kind> {
    pub fn new(
        fake: std::sync::Arc<runtime::fake::FakeBackend>,
        backends: runtime::Backends,
    ) -> Self {
        let runtime = runtime::Runtime::start(backends).expect("core thread");
        let (wake, wakes) = std::sync::mpsc::channel();
        let subscription = runtime.subscribe(move || {
            let _ = wake.send(());
        });
        let session = Self {
            runtime,
            fake,
            subscription,
            wakes,
            outcomes: Vec::new(),
            kind: std::marker::PhantomData,
        };
        wait_until("the first publish", || {
            let snapshot = session.runtime.snapshot();
            runtime::SliceId::ALL
                .into_iter()
                .all(|id| snapshot.epoch(id).get() > 0)
        });
        session
    }

    pub fn snapshot(&self) -> runtime::Snapshot {
        self.runtime.snapshot()
    }

    pub fn pull(&mut self) {
        self.wakes.recv_timeout(WAIT).expect("no wake-up");
        self.outcomes.extend(self.subscription.changes().outcomes);
    }

    pub fn finish(&mut self, id: runtime::IntentId) -> runtime::Outcome {
        loop {
            if let Some(outcome) = self
                .outcomes
                .iter()
                .find(|(candidate, outcome)| *candidate == id && outcome.is_final())
                .map(|(_, outcome)| outcome.clone())
            {
                return outcome;
            }
            self.pull();
        }
    }

    /// Waits for earlier commands and the derived slices they refresh.
    pub fn settle(&mut self) {
        self.runtime.flush().unwrap();
    }
}
