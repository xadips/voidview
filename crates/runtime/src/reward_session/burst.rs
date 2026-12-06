//! One burst of reads: a `Capture` worker that reads the reward screen until a read passes what
//! the log has said, the evidence runs dry, or the screen closes.
//!
//! The worker never sees the module's state. The state and the worker share an [`Evidence`]: the
//! state writes it as log events arrive, and the worker reads a copy before every attempt, so
//! constraints that arrive mid-burst apply to the next read and restart its deadline.

use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use warframe_acquisition::reward_name_matches;

use super::{Candidates, ReadCard, ReadError, ReadRequest, RewardBackend, RewardReader};
use crate::worker::CancelToken;

/// What the log has said about the screen, which every read is judged against.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Constraint {
    /// The number of cards EE.log expects on screen, once it has said so.
    pub expected_choices: Option<usize>,
    /// How many players answered (`ResponsesComplete`): provisional, an upper bound on the cards
    /// until `Choices` gives the rendered count, which outranks it.
    pub roster: Option<usize>,
    /// The local player's reward as the reward screen spells it, once EE.log stated it and it
    /// resolved.
    pub local_reward: Option<String>,
}

impl Constraint {
    /// The log says there is nothing to choose between.
    pub fn solo(&self) -> bool {
        self.expected_choices
            .or(self.roster)
            .is_some_and(|n| n < MIN_CARDS)
    }
}

/// Fewest cards a read may publish: a solo run has no choice to advise on.
pub const MIN_CARDS: usize = 2;

/// Why a read that matched every card is still not published.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Withheld {
    TooFewCards,
    /// Three cards are what a narrower layout reads when a wider one failed on its outer card;
    /// until the log says how many cards there are, such a read is only a guess.
    AwaitingCardCount,
    /// The read did not include the reward the log confirmed for the local player.
    MissingLoggedReward,
    /// The screen has a different number of cards than the log says.
    CardCountMismatch,
}

impl Withheld {
    /// The reason for withholding the result.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::TooFewCards => "a reward card read as blank",
            Self::AwaitingCardCount => "waiting for the log to say how many cards there are",
            Self::MissingLoggedReward => "the reward screen did not show the logged reward",
            Self::CardCountMismatch => "the reward screen showed a different number of cards",
        }
    }
}

/// Whether the log's reward names this card: the card may add a count or a trailing
/// "Blueprint" to the log's spelling.
pub(crate) fn names_logged_reward(card: &str, logged: &str) -> bool {
    reward_name_matches(logged, card) || reward_name_matches(card, logged)
}

/// Whether a read may be published under what the log has said.
pub fn judge(cards: &[ReadCard], constraint: &Constraint) -> Result<(), Withheld> {
    if cards.len() < MIN_CARDS {
        return Err(Withheld::TooFewCards);
    }
    if constraint.expected_choices.is_none() && cards.len() == 3 {
        return Err(Withheld::AwaitingCardCount);
    }
    if let Some(local) = constraint.local_reward.as_deref()
        && !cards
            .iter()
            .any(|card| names_logged_reward(&card.name, local))
    {
        return Err(Withheld::MissingLoggedReward);
    }
    match (constraint.expected_choices, constraint.roster) {
        (Some(expected), _) if cards.len() != expected => {
            return Err(Withheld::CardCountMismatch);
        }
        (None, Some(roster)) if cards.len() > roster => {
            return Err(Withheld::CardCountMismatch);
        }
        _ => {}
    }
    Ok(())
}

/// How often and for how long a burst reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Timing {
    /// Between two reads of one burst. Fast retries account for the fact that the log announces the rewards
    /// before the game paints the cards.
    pub interval: Duration,
    /// How long a burst reads without new evidence before it gives up.
    pub deadline: Duration,
}

impl Timing {
    pub const LIVE: Self = Self {
        interval: Duration::from_millis(200),
        deadline: Duration::from_secs(8),
    };
}

/// The shared evidence of one screen.
#[derive(Clone, Debug)]
pub(crate) struct Evidence {
    pub constraint: Constraint,
    pub candidates: Arc<Candidates>,
    /// Bumped on every change; a burst restarts its deadline when it moves.
    pub revision: u64,
    /// The screen closed: the burst ends.
    pub closed: bool,
    pub read_progress: ReadProgress,
}

/// A fixed, name-free stage for diagnosing a screen that never entered a read.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PreReadStage {
    #[default]
    Waiting,
    Solo,
    NoCatalogue,
    StartingWorker,
    WorkerStartFailed,
    OpeningReader,
    ModelMissing,
    ReaderUnavailable,
    ReaderOpenFailed,
    ReadStarted,
}

/// Bounded, name-free progress for a screen's capture attempts. A host may retain this handle
/// after close to report a read that was still in flight. It holds no reward or log data.
#[derive(Clone, Debug, Default)]
pub struct ReadProgress(Arc<Mutex<ReadAttempts>>);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ReadAttempts {
    pub first_read_started: Option<Instant>,
    pub attempts: u32,
    pub stage: PreReadStage,
    pub first_failure: Option<PreReadStage>,
}

impl ReadProgress {
    pub(crate) fn stage(&self, stage: PreReadStage) {
        let mut progress = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        progress.stage = stage;
        if matches!(
            stage,
            PreReadStage::NoCatalogue
                | PreReadStage::WorkerStartFailed
                | PreReadStage::ModelMissing
                | PreReadStage::ReaderUnavailable
                | PreReadStage::ReaderOpenFailed
        ) {
            progress.first_failure.get_or_insert(stage);
        }
    }

    pub fn snapshot(&self) -> ReadAttempts {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
impl PartialEq for ReadProgress {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for ReadProgress {}

/// Serialize attempt start with screen close without changing the evidence revision.
fn begin_attempt(evidence: &SharedEvidence) -> Option<Instant> {
    let evidence = evidence.lock().unwrap_or_else(PoisonError::into_inner);
    if evidence.closed {
        return None;
    }
    let started = Instant::now();
    let mut progress = evidence
        .read_progress
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    progress.stage = PreReadStage::ReadStarted;
    progress.first_read_started.get_or_insert(started);
    progress.attempts = progress.attempts.saturating_add(1);
    Some(started)
}

pub(crate) type SharedEvidence = Arc<Mutex<Evidence>>;

pub(crate) fn snapshot(evidence: &SharedEvidence) -> Evidence {
    evidence
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub(crate) fn update(evidence: &SharedEvidence, change: impl FnOnce(&mut Evidence)) {
    let mut guard = evidence.lock().unwrap_or_else(PoisonError::into_inner);
    change(&mut guard);
    guard.revision += 1;
}

/// A burst that read the cards.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    pub win32_window: Option<(u64, u32)>,
    pub window_geometry: Option<Arc<capture::FrameGeometry>>,
    pub cards: Vec<ReadCard>,
    pub interface: String,
    pub burst_started: Instant,
    /// From the trigger to the start of the read that succeeded.
    pub trigger_to_capture: Duration,
    pub capture: Duration,
    pub ocr: Duration,
    /// From the trigger to the end of the read that succeeded.
    pub elapsed: Duration,
    pub attempts: u32,
}

/// How a burst ended.
#[derive(Clone, Debug, PartialEq)]
pub enum BurstOutcome {
    Resolved(Resolved),
    /// No read passed before the deadline; `reason` is the last attempt's.
    Exhausted {
        reason: String,
        attempts: u32,
    },
    /// The reader could not be built or cannot work (models missing, capture unsupported).
    Unavailable(String),
    /// The log says one card: nothing to read.
    Solo,
    /// The screen closed or access was withdrawn.
    Cancelled,
}

/// A worker's last word, tagged with the screen and the evidence revision it ended under.
#[derive(Clone, Debug, PartialEq)]
pub struct Finished {
    pub session: u64,
    pub revision: u64,
    pub attempts: u32,
    pub first_read_started: Option<Instant>,
    pub outcome: BurstOutcome,
}

pub(crate) struct Job {
    pub session: u64,
    pub backend: Arc<dyn RewardBackend>,
    pub evidence: SharedEvidence,
    /// Revision when the trigger scheduled this worker, even if it starts later.
    pub revision: u64,
    pub triggered: Instant,
}

struct ReaderGuard(Box<dyn RewardReader>);

impl Drop for ReaderGuard {
    fn drop(&mut self) {
        if thread::panicking() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.0.release()));
        } else {
            self.0.release();
        }
    }
}

/// The worker body.
pub(crate) fn run(job: &Job, cancel: &CancelToken) -> Finished {
    let timing = job.backend.timing();
    let mut revision = job.revision;
    let finish = |revision, attempts, first_read_started, outcome| Finished {
        session: job.session,
        revision,
        attempts,
        first_read_started,
        outcome,
    };
    snapshot(&job.evidence)
        .read_progress
        .stage(PreReadStage::OpeningReader);
    let mut reader = match job.backend.open() {
        Ok(reader) => ReaderGuard(reader),
        Err(error) => {
            let stage = match &error {
                ReadError::ModelMissing => PreReadStage::ModelMissing,
                ReadError::Unavailable(_) => PreReadStage::ReaderUnavailable,
                ReadError::Failed { .. } => PreReadStage::ReaderOpenFailed,
            };
            snapshot(&job.evidence).read_progress.stage(stage);
            return finish(
                revision,
                0,
                None,
                BurstOutcome::Unavailable(error.to_string()),
            );
        }
    };
    let mut deadline = Instant::now() + timing.deadline;
    let mut attempts = 0_u32;
    let mut first_read_started = None;
    let mut last_reason: String;
    let outcome = loop {
        if cancel.is_cancelled() {
            break BurstOutcome::Cancelled;
        }
        let evidence = snapshot(&job.evidence);
        if evidence.closed {
            break BurstOutcome::Cancelled;
        }
        if evidence.revision != revision {
            revision = evidence.revision;
            deadline = Instant::now() + timing.deadline;
        }
        if evidence
            .constraint
            .expected_choices
            .is_some_and(|n| n < MIN_CARDS)
        {
            evidence.read_progress.stage(PreReadStage::Solo);
            break BurstOutcome::Solo;
        }
        let Some(started) = begin_attempt(&job.evidence) else {
            break BurstOutcome::Cancelled;
        };
        first_read_started.get_or_insert(started);
        attempts = attempts.saturating_add(1);
        let request = ReadRequest {
            candidates: &evidence.candidates,
            expected_cards: evidence.constraint.expected_choices,
        };
        match reader.0.read(&request) {
            Ok(read) => match judge(&read.cards, &evidence.constraint) {
                Ok(()) => {
                    break BurstOutcome::Resolved(Resolved {
                        win32_window: read.win32_window,
                        window_geometry: read.window_geometry,
                        cards: read.cards,
                        interface: read.interface,
                        burst_started: job.triggered,
                        trigger_to_capture: started.saturating_duration_since(job.triggered),
                        capture: read.capture,
                        ocr: read.ocr,
                        elapsed: job.triggered.elapsed(),
                        attempts,
                    });
                }
                Err(withheld) => last_reason = withheld.reason().to_owned(),
            },
            Err(error @ (ReadError::Unavailable(_) | ReadError::ModelMissing)) => {
                break BurstOutcome::Unavailable(error.to_string());
            }
            Err(ReadError::Failed { reason, .. }) => last_reason = reason,
        }
        if Instant::now() >= deadline {
            break BurstOutcome::Exhausted {
                reason: last_reason,
                attempts,
            };
        }
        nap(timing.interval, cancel);
    };
    // Close the capture session when the burst ends, including during unwinding.
    drop(reader);
    finish(revision, attempts, first_read_started, outcome)
}

fn nap(total: Duration, cancel: &CancelToken) {
    cancel.sleep(total);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cards(names: &[&str]) -> Vec<ReadCard> {
        names.iter().map(|n| ReadCard::certain(*n)).collect()
    }

    fn constraint(expected: Option<usize>, local: Option<&str>) -> Constraint {
        Constraint {
            expected_choices: expected,
            roster: None,
            local_reward: local.map(str::to_owned),
        }
    }

    #[test]
    fn known_constraints_reject_mismatched_reads() {
        let c = constraint(Some(2), Some("Perigale Prime Receiver"));
        assert_eq!(
            judge(&cards(&["Vasto Prime Stock", "Burston Prime Receiver"]), &c),
            Err(Withheld::MissingLoggedReward)
        );
        assert_eq!(
            judge(&cards(&["Perigale Prime Receiver"]), &c),
            Err(Withheld::TooFewCards)
        );
        assert_eq!(
            judge(
                &cards(&["Perigale Prime Receiver", "Vasto Prime Stock"]),
                &c
            ),
            Ok(())
        );
    }

    #[test]
    fn a_count_that_disagrees_with_the_log_is_never_published() {
        for expected in 2..=4 {
            for read in 2..=4 {
                let names: Vec<String> = (0..read).map(|i| format!("Reward {i}")).collect();
                let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                let verdict = judge(&cards(&refs), &constraint(Some(expected), None));
                if read == expected {
                    assert_eq!(verdict, Ok(()), "{read}/{expected}");
                } else {
                    assert_eq!(
                        verdict,
                        Err(Withheld::CardCountMismatch),
                        "{read}/{expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_three_card_read_waits_for_the_expected_count() {
        let none = Constraint::default();
        assert_eq!(
            judge(&cards(&["A", "B", "C"]), &none),
            Err(Withheld::AwaitingCardCount)
        );
        assert_eq!(judge(&cards(&["A", "B"]), &none), Ok(()));
        assert_eq!(judge(&cards(&["A", "B", "C", "D"]), &none), Ok(()));
        assert_eq!(
            judge(&cards(&["A", "B", "C"]), &constraint(Some(3), None)),
            Ok(())
        );
    }

    #[test]
    fn the_rendered_count_outranks_the_roster_size() {
        let four = cards(&["A", "B", "C", "D"]);
        let roster = |n| Constraint {
            roster: Some(n),
            ..Constraint::default()
        };
        assert_eq!(judge(&four, &roster(4)), Ok(()));
        assert_eq!(judge(&cards(&["A", "B"]), &roster(4)), Ok(()));
        assert_eq!(judge(&four, &roster(2)), Err(Withheld::CardCountMismatch));
        let both = Constraint {
            expected_choices: Some(2),
            roster: Some(4),
            local_reward: None,
        };
        assert_eq!(judge(&four, &both), Err(Withheld::CardCountMismatch));
        assert_eq!(judge(&cards(&["A", "B"]), &both), Ok(()));
        assert!(roster(1).solo());
        assert!(!both.solo());
    }

    #[test]
    fn the_logged_reward_is_matched_through_stacks_and_blueprints() {
        let with = |local: &str| constraint(Some(2), Some(local));
        assert_eq!(
            judge(&cards(&["1200X Kuva", "Vasto Prime Stock"]), &with("Kuva")),
            Ok(())
        );
        assert_eq!(
            judge(
                &cards(&["Perigale Prime Blueprint", "Vasto Prime Stock"]),
                &with("Perigale Prime")
            ),
            Ok(())
        );
        assert_eq!(
            judge(
                &cards(&["Vasto Prime Stock", "Perigale Prime Receiver"]),
                &with("Perigale Prime Blueprint")
            ),
            Err(Withheld::MissingLoggedReward)
        );
    }
}
