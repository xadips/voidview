//! Pure reward-recognition and publication decisions. Runtime owns worker state, epochs and locks.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use super::matching::RewardEntry;
use super::names::names_logged_reward;
use warframe_domain::reward_name_matches;

/// One card as read: the reward it matched and the score it matched at.
#[derive(Debug, Clone, PartialEq)]
pub struct RewardObservation {
    pub name: String,
    pub confidence: f32,
}

impl RewardObservation {
    pub fn certain(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            confidence: 1.0,
        }
    }
}

/// Fewest cards a read may publish. A solo run is not read at all, and one card is not a choice
/// worth advising on, so the reader never reports one; a one-card read is treated as a miss.
pub const MIN_PUBLISHED_CARDS: usize = 2;

/// Consecutive routine misses before one is worth a warning.
///
/// Before cards are found the reader polls every two seconds, so fifteen uninterrupted routine
/// misses represent roughly thirty seconds without a usable reward read.
pub const ROUTINE_MISS_WARNING_STREAK: u32 = 15;

/// Whether this read failure deserves a warning, given how many times its reason has repeated.
///
/// Blank cards and pool misses are routine away from the reward screen, so only a sustained
/// streak warns. Other failures indicate broken capture and warn immediately. Each class warns
/// only once per uninterrupted streak.
pub fn poll_failure_is_worth_warning(reason: &str, consecutive: u32) -> bool {
    let routine = matches!(
        reason,
        "a reward card read as blank" | "reward card text did not match the relic pool"
    );
    if routine {
        consecutive == ROUTINE_MISS_WARNING_STREAK
    } else {
        consecutive == 1
    }
}

/// What the log has already said about the screen, which every read is judged against.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadConstraint {
    /// The number of cards EE.log expects on screen, once it has said so.
    pub expected_choices: Option<usize>,
    /// The local player's reward as the item catalogue names it, once EE.log stated it.
    pub local_reward: Option<String>,
}

/// Why a read that matched every card is still not published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Withheld {
    /// Fewer than [`MIN_PUBLISHED_CARDS`] cards.
    TooFewCards,
    /// The read did not include the reward EE.log already confirmed for the local player;
    /// dropped rather than showing something wrong.
    MissingLoggedReward,
    /// The screen has a different number of cards than the log asserts. A known-mismatched set
    /// is never published.
    CardCountMismatch,
}

impl Withheld {
    /// The reason for withholding the result.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::TooFewCards => "a reward card read as blank",
            Self::MissingLoggedReward => "the reward screen did not show the logged reward",
            Self::CardCountMismatch => "the reward screen showed a different number of cards",
        }
    }
}

/// Whether a read may be published under what the log has said.
///
/// Never true for a read whose card count disagrees with the expected count. The checks run in
/// the worker's order: the card count floor, then the logged reward, then the expected count.
pub fn check_read(
    cards: &[RewardObservation],
    constraint: &ReadConstraint,
) -> Result<(), Withheld> {
    if cards.len() < MIN_PUBLISHED_CARDS {
        return Err(Withheld::TooFewCards);
    }
    if let Some(local) = constraint.local_reward.as_deref()
        && !cards
            .iter()
            .any(|card| names_logged_reward(&card.name, local))
    {
        return Err(Withheld::MissingLoggedReward);
    }
    if let Some(expected) = constraint.expected_choices
        && cards.len() != expected
    {
        return Err(Withheld::CardCountMismatch);
    }
    Ok(())
}

/// The narrow relic pool as reward entries, so a fuzzy read can only name a reward this squad's
/// relics can produce. `choice_names` are the names of the rewards the squad's relics resolve to
/// (duplicates, two relics with the same reward, appear once); `rewards` is the reward catalogue
/// the ducat value is taken from.
pub fn pool_entries<'a>(
    choice_names: impl IntoIterator<Item = &'a str>,
    rewards: &[RewardEntry],
) -> Vec<RewardEntry> {
    let mut entries: Vec<RewardEntry> = Vec::new();
    for name in choice_names {
        if entries.iter().any(|entry| entry.name == name) {
            continue;
        }
        entries.push(RewardEntry::new(name, ducats_of(name, rewards)));
    }
    entries
}

/// What a near-exact read may name outside the pool: every Prime part the item catalogue knows
/// (`rewards`), and every reward the relic tables list (`relic_reward_names`). Forma is not a
/// Prime part, so only the relic tables spell it the way a card does.
pub fn card_catalogue<'a>(
    rewards: &[RewardEntry],
    relic_reward_names: impl IntoIterator<Item = &'a str>,
) -> Vec<RewardEntry> {
    let mut seen = BTreeSet::new();
    let mut catalogue = Vec::with_capacity(rewards.len());
    for entry in rewards {
        if seen.insert(entry.name.as_str()) {
            catalogue.push(entry.clone());
        }
    }
    for name in relic_reward_names {
        if seen.insert(name) {
            catalogue.push(RewardEntry::new(name, ducats_of(name, rewards)));
        }
    }
    catalogue
}

fn ducats_of(name: &str, rewards: &[RewardEntry]) -> u32 {
    rewards
        .iter()
        .find(|entry| reward_name_matches(&entry.name, name))
        .map_or(0, |entry| entry.ducats)
}

/// Whether there is anything to read cards against.
///
/// WFCD lists some live relics with no rewards, so a baseline can name relics and still leave the
/// pool empty while their cards are on screen. The catalogue can name those.
pub fn is_readable(pool: &[RewardEntry], relics_named: bool, catalogue: &[RewardEntry]) -> bool {
    !pool.is_empty() || (relics_named && !catalogue.is_empty())
}

/// What one poll of the reward reader reports.
#[derive(Clone, Debug, Default)]
pub struct RecognitionUpdate {
    pub recognized: Option<RecognizedRewards>,
    pub hide: bool,
    pub failure: Option<FailureTrace>,
}

/// A recognised card set with its one-shot initial-publication token.
#[derive(Clone, Debug)]
pub struct RecognizedRewards {
    /// The cards in screen order; each card's confidence is the score its read matched at.
    pub cards: Vec<RewardObservation>,
    pub elapsed: Duration,
    pub publication: RewardPublication,
}

/// A capture failure with its real reason and the real time the attempt took.
#[derive(Clone, Debug)]
pub struct FailureTrace {
    pub reason: String,
    pub elapsed: Duration,
}

/// A publication gate serialised with the epoch the recognition ran under.
///
/// `publish` declines once the session has moved to a later epoch or a later evidence revision (a
/// newer or closed screen), or after any earlier publication already ran for the same epoch. It
/// gates the initial overlay publication.
#[derive(Clone, Debug)]
pub struct RewardPublication {
    epoch: u64,
    revision: u64,
    gate: Arc<PublicationGate>,
}

impl RewardPublication {
    /// A token for a recognition that ran under `epoch` and `revision` of `gate`'s counters.
    pub fn new(epoch: u64, revision: u64, gate: Arc<PublicationGate>) -> Self {
        Self {
            epoch,
            revision,
            gate,
        }
    }

    /// Run `effect` if this token is still the current session and evidence and nothing has
    /// published for it yet. Returns whether the effect ran.
    pub fn publish(&self, effect: impl FnOnce()) -> bool {
        self.gate.publish(self.epoch, self.revision, effect)
    }
}

/// Publication gate. `published` marks the epoch that already ran its effect, so only one effect
/// runs per epoch and a late one on the same epoch is declined. The counters are the session's:
/// it advances them when a screen closes or its evidence changes.
#[derive(Debug)]
pub struct PublicationGate {
    epoch: Arc<AtomicU64>,
    revision: Arc<AtomicU64>,
    published: AtomicBool,
}

impl PublicationGate {
    pub fn new(epoch: Arc<AtomicU64>, revision: Arc<AtomicU64>) -> Self {
        Self {
            epoch,
            revision,
            published: AtomicBool::new(false),
        }
    }

    /// Clear the one-shot published mark so the next epoch can publish. The epoch and revision
    /// themselves advance in the session, which owns these counters.
    pub fn retire(&self) {
        self.published.store(false, Ordering::Release);
    }

    pub fn publish(&self, epoch: u64, revision: u64, effect: impl FnOnce()) -> bool {
        if self.epoch.load(Ordering::Acquire) != epoch
            || self.revision.load(Ordering::Acquire) != revision
        {
            return false;
        }
        // Epoch and revision were current; only the first effect for this epoch runs.
        if self.published.swap(true, Ordering::AcqRel) {
            return false;
        }
        effect();
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    fn cards(names: &[&str]) -> Vec<RewardObservation> {
        names
            .iter()
            .map(|name| RewardObservation::certain(*name))
            .collect()
    }

    fn rewards() -> Vec<RewardEntry> {
        vec![
            RewardEntry::new("Perigale Prime Receiver", 15),
            RewardEntry::new("Perigale Prime", 45),
            RewardEntry::new("Vasto Prime Stock", 15),
            RewardEntry::new("Forma Blueprint", 0),
            RewardEntry::new("Kuva", 0),
        ]
    }

    #[test]
    fn routine_misses_warn_once_per_streak_and_other_failures_at_once() {
        for reason in [
            "a reward card read as blank",
            "reward card text did not match the relic pool",
        ] {
            assert!(!poll_failure_is_worth_warning(reason, 1));
            assert!(!poll_failure_is_worth_warning(reason, 14));
            assert!(poll_failure_is_worth_warning(reason, 15));
            assert!(!poll_failure_is_worth_warning(reason, 16));
        }
        let broken = "the OCR engine failed";
        assert!(poll_failure_is_worth_warning(broken, 1));
        assert!(!poll_failure_is_worth_warning(broken, 2));
    }

    #[test]
    fn known_constraints_reject_mismatched_reads() {
        let constraint = ReadConstraint {
            expected_choices: Some(2),
            local_reward: Some("Perigale Prime Receiver".to_owned()),
        };
        // Missing the logged local reward.
        assert_eq!(
            check_read(
                &cards(&["Vasto Prime Stock", "Burston Prime Receiver"]),
                &constraint
            ),
            Err(Withheld::MissingLoggedReward)
        );
        // Rendered count 1 against the logged count 2.
        assert_eq!(
            check_read(&cards(&["Perigale Prime Receiver"]), &constraint),
            Err(Withheld::TooFewCards)
        );
        assert_eq!(
            check_read(
                &cards(&["Perigale Prime Receiver", "Vasto Prime Stock"]),
                &constraint
            ),
            Ok(())
        );
    }

    #[test]
    fn a_read_whose_count_disagrees_with_the_expected_count_is_never_published() {
        for expected in [2, 3, 4] {
            let constraint = ReadConstraint {
                expected_choices: Some(expected),
                local_reward: None,
            };
            for read in 2..=4 {
                let names: Vec<String> = (0..read).map(|i| format!("Reward {i}")).collect();
                let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                let verdict = check_read(&cards(&refs), &constraint);
                if read == expected {
                    assert_eq!(verdict, Ok(()));
                } else {
                    assert_eq!(
                        verdict,
                        Err(Withheld::CardCountMismatch),
                        "{read}/{expected}"
                    );
                }
            }
        }
        // No log yet: the first 2-4 card read may publish before the delayed constraints arrive.
        for read in 2..=4 {
            let names: Vec<String> = (0..read).map(|i| format!("Reward {i}")).collect();
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            assert_eq!(
                check_read(&cards(&refs), &ReadConstraint::default()),
                Ok(())
            );
        }
    }

    #[test]
    fn the_logged_reward_is_matched_through_stacks_and_blueprints() {
        let constraint = |local: &str| ReadConstraint {
            expected_choices: Some(2),
            local_reward: Some(local.to_owned()),
        };
        assert_eq!(
            check_read(
                &cards(&["1200X Kuva", "Vasto Prime Stock"]),
                &constraint("Kuva")
            ),
            Ok(())
        );
        assert_eq!(
            check_read(
                &cards(&["Perigale Prime Blueprint", "Vasto Prime Stock"]),
                &constraint("Perigale Prime")
            ),
            Ok(())
        );
        assert_eq!(
            check_read(
                &cards(&["Vasto Prime Stock", "Perigale Prime Receiver"]),
                &constraint("Perigale Prime Blueprint")
            ),
            Err(Withheld::MissingLoggedReward)
        );
    }

    #[test]
    fn withheld_reasons_use_expected_wording() {
        assert_eq!(
            Withheld::MissingLoggedReward.reason(),
            "the reward screen did not show the logged reward"
        );
        assert_eq!(
            Withheld::CardCountMismatch.reason(),
            "the reward screen showed a different number of cards"
        );
        assert_eq!(
            Withheld::TooFewCards.reason(),
            "a reward card read as blank"
        );
    }

    #[test]
    fn the_pool_lists_each_reward_once_with_its_catalogue_ducats() {
        let pool = pool_entries(
            [
                "Perigale Prime Receiver",
                "Vasto Prime Stock",
                "Perigale Prime Receiver",
                "Perigale Prime Blueprint",
                "Unknown Prime Part",
            ],
            &rewards(),
        );
        assert_eq!(
            pool,
            vec![
                RewardEntry::new("Perigale Prime Receiver", 15),
                RewardEntry::new("Vasto Prime Stock", 15),
                // A blueprint is priced as the part it builds.
                RewardEntry::new("Perigale Prime Blueprint", 45),
                RewardEntry::new("Unknown Prime Part", 0),
            ]
        );
        assert!(pool_entries([], &rewards()).is_empty());
    }

    #[test]
    fn the_catalogue_adds_the_relic_tables_spellings_once() {
        let catalogue = card_catalogue(
            &rewards(),
            [
                "Forma Blueprint",
                "2X Forma Blueprint",
                "1200X Kuva",
                "1200X Kuva",
            ],
        );
        let names: Vec<&str> = catalogue.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Perigale Prime Receiver",
                "Perigale Prime",
                "Vasto Prime Stock",
                "Forma Blueprint",
                "Kuva",
                "2X Forma Blueprint",
                "1200X Kuva"
            ]
        );
        let ducats = |name: &str| catalogue.iter().find(|e| e.name == name).unwrap().ducats;
        assert_eq!(ducats("1200X Kuva"), 0);
        assert_eq!(ducats("2X Forma Blueprint"), 0);
    }

    #[test]
    fn a_baseline_whose_relics_have_no_known_rewards_is_still_readable() {
        let catalogue = rewards();
        let pool = vec![RewardEntry::new("Vasto Prime Stock", 15)];
        assert!(is_readable(&pool, false, &[]));
        assert!(is_readable(&[], true, &catalogue));
        // `a_baseline_naming_no_relics_does_not_capture_until_one_does`.
        assert!(!is_readable(&[], false, &catalogue));
        assert!(!is_readable(&[], true, &[]));
    }

    #[test]
    fn observations_can_be_certain() {
        assert_eq!(
            RewardObservation::certain("Forma Blueprint").confidence,
            1.0
        );
    }

    #[test]
    fn publication_gate_accepts_the_current_token_and_declines_retired_duplicates() {
        let epoch = Arc::new(AtomicU64::new(1));
        let revision = Arc::new(AtomicU64::new(1));
        let gate = Arc::new(PublicationGate::new(epoch.clone(), revision.clone()));
        let current = RewardPublication::new(1, 1, Arc::clone(&gate));

        let first_effect = AtomicUsize::new(0);
        assert!(
            current.publish(|| {
                first_effect.fetch_add(1, Ordering::AcqRel);
            }),
            "the current token must publish"
        );
        assert_eq!(first_effect.load(Ordering::Acquire), 1);
        assert!(
            !current.publish(|| {
                first_effect.fetch_add(1, Ordering::AcqRel);
            }),
            "the same publication must not run a second effect"
        );
        assert_eq!(
            first_effect.load(Ordering::Acquire),
            1,
            "duplicate effect ran"
        );

        // Closing the screen and opening the next fissure retires the old token: its effect
        // must decline even though the caller still holds it.
        epoch.store(3, Ordering::Release);
        revision.store(4, Ordering::Release);
        gate.retire();
        let next = RewardPublication::new(3, 4, Arc::clone(&gate));
        let retired_effect = AtomicUsize::new(0);
        assert!(
            !current.publish(|| {
                retired_effect.fetch_add(1, Ordering::AcqRel);
            }),
            "a token from a retired screen must decline"
        );
        assert_eq!(retired_effect.load(Ordering::Acquire), 0);
        assert!(
            next.publish(|| {
                retired_effect.fetch_add(1, Ordering::AcqRel);
            }),
            "the new screen's token must publish"
        );
        assert_eq!(retired_effect.load(Ordering::Acquire), 1);
    }

    #[test]
    fn a_token_from_an_earlier_revision_of_the_same_epoch_declines() {
        // `a_baseline_swap_mid_capture_never_publishes_the_stale_read`.
        let epoch = Arc::new(AtomicU64::new(1));
        let revision = Arc::new(AtomicU64::new(1));
        let gate = Arc::new(PublicationGate::new(epoch, revision.clone()));
        let stale = RewardPublication::new(1, 1, Arc::clone(&gate));
        revision.store(2, Ordering::Release);
        assert!(!stale.publish(|| panic!("a stale read must not publish")));
    }

    #[test]
    fn an_update_defaults_to_nothing() {
        let update = RecognitionUpdate::default();
        assert!(update.recognized.is_none() && update.failure.is_none() && !update.hide);
    }
}
