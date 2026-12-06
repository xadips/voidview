use super::*;

#[cfg(test)]
pub(super) fn cold_snapshot(
    image: &ImageView<'_>,
    screen: &recognize::riven::Screen,
    occupied: [bool; 3],
    view: &RivenView,
    identity: ComparisonIdentity,
) -> Option<RivenSnapshot> {
    refresh_comparison_snapshot(image, screen, occupied, view, identity, None)
}

pub(super) fn refresh_comparison_snapshot(
    image: &ImageView<'_>,
    screen: &recognize::riven::Screen,
    occupied: [bool; 3],
    view: &RivenView,
    identity: ComparisonIdentity,
    previous: Option<&RivenSnapshot>,
) -> Option<RivenSnapshot> {
    let recognize::riven::Screen::Comparison(cards) = screen else {
        return None;
    };
    if recognize::riven::comparison_occupancy(image, Interface::Full) != Some(occupied)
        || identity != ComparisonIdentity::ConsistentOrUnknown
    {
        return None;
    }
    let (old_slot, new_slot) = if occupied[0] { (0, 1) } else { (1, 2) };
    let old = recognize::riven::Current {
        text: cards.old.clone(),
        rank: (old_slot == 1).then_some(cards.rank).flatten(),
        complete: true,
    };
    let new = recognize::riven::Current {
        text: cards.new.clone(),
        rank: (new_slot == 1).then_some(cards.rank).flatten(),
        complete: true,
    };
    let mut old = (cards.old_complete && view.old_complete && view.old_details.weapon.is_some())
        .then(|| super::cycle_fingerprint::CardInk::measure(image, old_slot).map(|ink| (old, ink)))
        .flatten();
    let mut new = (cards.new_complete && view.new_complete && view.new_details.weapon.is_some())
        .then(|| super::cycle_fingerprint::CardInk::measure(image, new_slot).map(|ink| (new, ink)))
        .flatten();
    if let Some(previous) = previous {
        let matches_previous = |slot| {
            let seen = super::cycle_fingerprint::CardInk::measure(image, slot)?;
            let candidates = [
                Some((&previous.0, &previous.1)),
                previous.2.as_ref().map(|(card, ink)| (card, ink)),
            ];
            let mut matching = candidates
                .into_iter()
                .flatten()
                .filter(|(_, ink)| ink.same_comparison_card(&seen));
            match (matching.next(), matching.next()) {
                (Some((card, _)), None) => Some((card.clone(), seen)),
                _ => None,
            }
        };
        if old.is_none() {
            old = matches_previous(old_slot);
        }
        if new.is_none() {
            let primary_matches_old = super::cycle_fingerprint::CardInk::measure(image, old_slot)
                .is_some_and(|ink| previous.1.same_comparison_card(&ink));
            let incoming_matches = previous.2.as_ref().and_then(|(card, ink)| {
                let seen = super::cycle_fingerprint::CardInk::measure(image, new_slot)?;
                (primary_matches_old && ink.same_comparison_card(&seen))
                    .then(|| (card.clone(), seen))
            });
            new = incoming_matches.or_else(|| {
                (previous.2.is_none() && !primary_matches_old)
                    .then(|| matches_previous(new_slot))
                    .flatten()
            });
        }
    }
    let mut snapshot = match (old, new) {
        (Some((old, ink)), new) => Some((old, ink, new)),
        (None, Some((new, ink))) => Some((new, ink, None)),
        (None, None) => None,
    };
    if let (Some(snapshot), Some(previous)) = (&mut snapshot, previous) {
        preserve_snapshot_evidence(snapshot, previous);
    }
    snapshot
}

pub(super) fn preserve_snapshot_evidence(snapshot: &mut RivenSnapshot, previous: &RivenSnapshot) {
    let candidates = [
        Some((&previous.0, &previous.1)),
        previous.2.as_ref().map(|(card, ink)| (card, ink)),
    ];
    let preserve = |card: &mut recognize::riven::Current,
                    ink: &mut super::cycle_fingerprint::CardInk| {
        let mut matches = candidates
            .iter()
            .flatten()
            .filter(|(_, saved)| saved.same_comparison_card(ink));
        if let (Some((saved, saved_ink)), None) = (matches.next(), matches.next()) {
            if card.rank.is_none() {
                card.rank = saved.rank;
            }
            if saved_ink.centered() && !ink.centered() {
                *ink = (*saved_ink).clone();
            }
        }
    };
    preserve(&mut snapshot.0, &mut snapshot.1);
    if let Some((card, ink)) = &mut snapshot.2 {
        preserve(card, ink);
    }
}
