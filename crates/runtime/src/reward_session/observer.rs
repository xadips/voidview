//! Debounce of the reward view: how many
//! consecutive agreeing reads publish a card set, and how many misses retire it.

use super::ReadCard;

/// What one observation decided.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObserverTransition {
    /// The set is confirmed: publish it (again, for a repeated read).
    pub publish: bool,
    /// The set became visible with this observation.
    pub show: bool,
    /// The set stopped being visible with this miss.
    pub hide: bool,
    pub choices: Vec<ReadCard>,
}

/// Hits and misses needed to show and hide a card set.
#[derive(Debug)]
pub struct RewardObserverState {
    hits_required: u8,
    misses_required: u8,
    hits: u8,
    misses: u8,
    visible: bool,
    candidate: Vec<ReadCard>,
}

impl RewardObserverState {
    pub fn new(hits_required: u8, misses_required: u8) -> Self {
        Self {
            hits_required: hits_required.max(1),
            misses_required: misses_required.max(1),
            hits: 0,
            misses: 0,
            visible: false,
            candidate: Vec::new(),
        }
    }

    /// A read of the screen: two to four cards count as a hit, anything else is a miss. A card
    /// set is the same as the last when the names agree, whatever their scores.
    pub fn observe(&mut self, choices: Vec<ReadCard>) -> ObserverTransition {
        if !(2..=4).contains(&choices.len()) {
            return self.miss();
        }
        self.misses = 0;
        if same_choices(&self.candidate, &choices) {
            self.hits = self.hits.saturating_add(1);
        } else {
            self.candidate.clone_from(&choices);
            self.hits = 1;
        }
        let show = !self.visible && self.hits >= self.hits_required;
        if show {
            self.visible = true;
        }
        ObserverTransition {
            publish: self.hits >= self.hits_required,
            show,
            hide: false,
            choices,
        }
    }

    pub fn miss(&mut self) -> ObserverTransition {
        self.hits = 0;
        self.candidate.clear();
        self.misses = self.misses.saturating_add(1);
        let hide = self.visible && self.misses >= self.misses_required;
        if hide {
            self.visible = false;
        }
        ObserverTransition {
            publish: false,
            show: false,
            hide,
            choices: Vec::new(),
        }
    }
}

impl Default for RewardObserverState {
    /// One hit shows a set and one miss hides it.
    fn default() -> Self {
        Self::new(1, 1)
    }
}

fn same_choices(left: &[ReadCard], right: &[ReadCard]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(l, r)| l.name == r.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cards(names: &[&str]) -> Vec<ReadCard> {
        names.iter().map(|n| ReadCard::certain(*n)).collect()
    }

    #[test]
    fn observer_debounces_show_and_hide() {
        let choices = cards(&["A", "B", "C", "D"]);
        let mut state = RewardObserverState::new(2, 2);
        assert!(!state.observe(choices.clone()).show);
        let shown = state.observe(choices);
        assert!(shown.show);
        assert_eq!(shown.choices.len(), 4);
        assert!(!state.miss().hide);
        assert!(state.miss().hide);
    }

    #[test]
    fn observer_accepts_three_rewards() {
        let mut state = RewardObserverState::new(1, 1);
        let transition = state.observe(cards(&[
            "Braton Prime Barrel",
            "Forma Blueprint",
            "Paris Prime String",
        ]));
        assert!(transition.show);
        assert_eq!(transition.choices.len(), 3);
    }

    #[test]
    fn observer_republishes_a_confirmed_set() {
        let choices = cards(&["A", "B", "C", "D"]);
        let mut state = RewardObserverState::new(1, 1);
        let first = state.observe(choices.clone());
        let repeated = state.observe(choices);
        assert!(first.publish);
        assert!(repeated.publish);
        assert!(!repeated.show);
    }

    #[test]
    fn a_set_outside_two_to_four_cards_is_a_miss() {
        let mut state = RewardObserverState::default();
        assert!(!state.observe(cards(&["A"])).publish);
        assert!(!state.observe(cards(&["A", "B", "C", "D", "E"])).publish);
        assert!(state.observe(cards(&["A", "B"])).publish);
    }
}
