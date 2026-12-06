use overlay::{RewardCardView, RewardView};
use runtime::Slices;
use std::sync::Arc;
use warframe_acquisition::{RewardCatalogEntry, reward_name_matches};

#[derive(Default)]
pub(super) struct EvidenceSources {
    collection: Option<Arc<runtime::collection::CollectionSlice>>,
    mastery: Option<Arc<runtime::slices::MasterySlice>>,
}

impl EvidenceSources {
    pub(super) fn changed(&mut self, slices: &Slices, previous_marks: bool) -> bool {
        let collection = Some(slices.collection.clone());
        let mastery = Some(slices.mastery.clone());
        let changed = !super::same_arc(&self.collection, &collection)
            || !super::same_arc(&self.mastery, &mastery)
            || slices.setup.preferences.mastery_marks != previous_marks;
        self.collection = collection;
        self.mastery = mastery;
        changed
    }
}

pub(super) fn refresh_manual_evidence(state: &mut super::State, slices: &Slices, changed: bool) {
    if changed && let Some(super::ManualView::Reward(view, _)) = &mut state.manual {
        populate_reward_evidence(view, slices);
    }
}

/// Crown a unique maximum only when every observed slot and value can be compared.
fn reward_winner(
    cards: &[RewardCardView],
    complete: bool,
    value: impl Fn(&RewardCardView) -> Option<u32>,
) -> Option<u8> {
    if !complete || !(2..=4).contains(&cards.len()) {
        return None;
    }
    let mut best = (0, 0_u32);
    let mut tied = false;
    for (i, card) in cards.iter().enumerate() {
        if !(0.0..=1.0).contains(&card.confidence) || card.is_uncertain() {
            return None;
        }
        let amount = value(card).filter(|amount| *amount > 0)?;
        if amount > best.1 {
            best = (i, amount);
            tied = false;
        } else if amount == best.1 {
            tied = true;
        }
    }
    (!tied).then_some(best.0 as u8)
}

pub(super) fn crown_rewards(view: &mut RewardView, complete: bool) {
    view.best_platinum = reward_winner(&view.cards, complete, |card| card.platinum);
    view.best_ducats = reward_winner(&view.cards, complete, |card| card.ducats);
}

pub(super) fn reward_ducats(entries: Option<&[RewardCatalogEntry]>, name: &str) -> Option<u32> {
    let entries = entries?;
    let exact = entries.iter().any(|entry| entry.name == name);
    let mut matches = entries.iter().filter(|entry| {
        if exact {
            entry.name == name
        } else {
            reward_name_matches(&entry.name, name)
        }
    });
    let first = matches.next()?;
    // Several catalogue paths can name the same reward, but conflicting names or prices
    // cannot identify a single reward reliably.
    if matches.any(|entry| entry.name != first.name || entry.ducats != first.ducats) {
        return None;
    }
    (first.ducats > 0).then_some(first.ducats)
}

fn overlay_mark(mark: runtime::slices::MasteryMark) -> overlay::MasteryMark {
    use runtime::slices::MasteryMark as Source;
    match mark {
        Source::Unknown => overlay::MasteryMark::Unknown,
        Source::Mastered => overlay::MasteryMark::Mastered,
        Source::Built { rank, max_rank } => overlay::MasteryMark::Built {
            rank: u8::try_from(rank).unwrap_or(u8::MAX),
            max_rank: u8::try_from(max_rank).unwrap_or(u8::MAX),
        },
        Source::InFoundry => overlay::MasteryMark::InFoundry,
        Source::Unmastered {
            subject,
            parts,
            missing,
            completes,
        } => overlay::MasteryMark::Unmastered {
            subject,
            parts: parts
                .into_iter()
                .map(|part| overlay::SetPart {
                    name: part.name,
                    image: part.image,
                    uses: part.uses,
                    held: part.held,
                    this: part.this,
                })
                .collect(),
            missing,
            completes,
        },
    }
}

pub(super) fn populate_reward_evidence(view: &mut RewardView, slices: &Slices) {
    view.ownership_verified = false;
    let source = slices
        .collection
        .mastery_helper_holdings
        .as_ref()
        .zip(slices.collection.overlay_data.catalog.as_ref());
    for card in &mut view.cards {
        card.owned = 0;
        card.ownership_verified = false;
        card.mastery = None;
        if !(0.0..=1.0).contains(&card.confidence) || card.is_uncertain() {
            continue;
        }
        let Some((holdings, catalog)) = source else {
            continue;
        };
        if let Some(owned) = slices
            .mastery
            .marks
            .verified_reward_count_for(holdings, catalog, &card.name)
        {
            card.owned = owned;
            card.ownership_verified = true;
        }
        if slices.setup.preferences.mastery_marks
            && let Some((_, mark)) = slices
                .mastery
                .marks
                .verified_reward_for(holdings, catalog, &card.name)
        {
            card.mastery = Some(overlay_mark(mark));
        }
    }
}
