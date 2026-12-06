use super::wait::WAIT;

/// A subscriber that records which slices changed and every outcome it has been told about.
pub struct Probe {
    pub subscription: runtime::Subscription,
    pub wakes: std::sync::mpsc::Receiver<()>,
    pub seen: std::collections::HashSet<runtime::SliceId>,
    pub outcomes: Vec<(runtime::IntentId, runtime::Outcome)>,
}

impl Probe {
    pub fn new(runtime: &runtime::Runtime) -> Self {
        let (wake, wakes) = std::sync::mpsc::channel();
        let subscription = runtime.subscribe(move || {
            let _ = wake.send(());
        });
        Self {
            subscription,
            wakes,
            seen: std::collections::HashSet::new(),
            outcomes: Vec::new(),
        }
    }

    pub fn pull(&mut self) -> runtime::Changes {
        self.wakes.recv_timeout(WAIT).expect("no wake-up");
        let changes = self.subscription.changes();
        self.seen.extend(changes.changed());
        self.outcomes.extend(changes.outcomes.iter().cloned());
        changes
    }

    /// Pulls until every slice has been seen once.
    pub fn initial(&mut self) {
        while self.seen.len() < runtime::SliceId::ALL.len() {
            self.pull();
        }
    }

    pub fn outcomes_of(&self, id: runtime::IntentId) -> Vec<runtime::Outcome> {
        self.outcomes
            .iter()
            .filter(|(i, _)| *i == id)
            .map(|(_, o)| o.clone())
            .collect()
    }

    pub fn finish(&mut self, id: runtime::IntentId) -> runtime::Outcome {
        loop {
            if let Some(outcome) = self
                .outcomes_of(id)
                .into_iter()
                .find(runtime::Outcome::is_final)
            {
                return outcome;
            }
            self.pull();
        }
    }
}
