//! Outcome routing for shell intents.

use super::{State, data};
use runtime::{IntentId, Outcome};

impl State {
    pub(in crate::shell) fn absorb_outcomes(&self, outcomes: &[(IntentId, Outcome)]) {
        let mut intents = self.intents.borrow_mut();
        for (id, outcome) in outcomes {
            if self.absorb_market_outcome(*id, outcome) {
                continue;
            }
            let Some(label) = intents.get(id).copied() else {
                continue;
            };
            let text = match outcome {
                Outcome::Accepted => "started".to_owned(),
                Outcome::Done => "done".to_owned(),
                Outcome::Failed(error) => format!("failed, {error}"),
            };
            if outcome.is_final() {
                intents.remove(id);
            }
            if matches!(
                label,
                "DATA PREVIEW" | "DATA CONFIRM" | "DATA EXPORT" | "DATA CANCEL"
            ) {
                data::transfer::outcome(self, *id, label, outcome);
                continue;
            }
            if matches!(label, "DATA TRADE" | "DATA RECORD") {
                data::record_outcome(self, label, outcome, &text);
                continue;
            }
            *self.last_intent.borrow_mut() = Some(format!("{label}: {text}"));
            if self.setup_pending.get() == Some(*id) {
                *self.setup_result.borrow_mut() = if matches!(outcome, Outcome::Accepted) {
                    format!("{label}: in progress")
                } else {
                    format!("{label}: {text}")
                };
                if outcome.is_final() {
                    self.setup_pending.set(None);
                    if label == "ACCESS MODE" && matches!(outcome, Outcome::Done) {
                        self.setup_selected
                            .set(Some(self.slices.borrow().setup.mode));
                    }
                }
            }
        }
    }
}
