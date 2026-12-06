use super::*;

impl RivenCache {
    // Both previous choices may become the old roll of the next cycle. Require a
    // unique full printed-card match before carrying either choice forward.
    fn previous_choice(
        &self,
        seen: &super::cycle_fingerprint::CardInk,
    ) -> Option<(recognize::riven::Current, bool)> {
        let (old, old_ink, new) = self.retained_selected.as_ref()?;
        let old_match = old_ink.same_comparison_card(seen);
        let new_match = new
            .as_ref()
            .is_some_and(|(_, ink)| ink.same_comparison_card(seen));
        match (old_match, new_match) {
            (true, false) => Some((old.clone(), false)),
            (false, true) => new.as_ref().map(|(card, _)| (card.clone(), true)),
            _ => None,
        }
    }

    pub(super) fn promote_previous_choice(&mut self, image: &ImageView<'_>, occupied: [bool; 3]) {
        let old_slot = if occupied[0] { 0 } else { 1 };
        let Some(seen) = super::cycle_fingerprint::CardInk::measure(image, old_slot) else {
            return;
        };
        let Some((card, true)) = self.previous_choice(&seen) else {
            return;
        };
        self.retained_selected = Some((card, seen, None));
        // The previous locks refer to different roles after the choice.
        self.comparison_locks = [None, None];
    }

    pub(super) fn comparison_inks_match(&self, image: &ImageView<'_>) -> bool {
        let Some(cached) = &self.current else {
            return false;
        };
        let Some(occupied) = recognize::riven::comparison_occupancy(image, Interface::Full) else {
            return false;
        };
        if !matches!(cached.screen, recognize::riven::Screen::Comparison(_))
            || cached.identity != ComparisonIdentity::ConsistentOrUnknown
        {
            return false;
        }
        let slots = if occupied[0] { [0, 1] } else { [1, 2] };
        slots.into_iter().enumerate().all(|(index, slot)| {
            self.comparison_locks[index]
                .as_ref()
                .is_some_and(|(_, saved, _)| {
                    super::cycle_fingerprint::CardInk::measure(image, slot)
                        .is_some_and(|seen| saved.same_comparison_card(&seen))
                })
        })
    }

    // Reuse a projection when both printed cards and focused rank agree. A changed
    // focus must still pass through reconciliation to assign the correct rank badges.
    pub(super) fn same_comparison_focus(&self, image: &ImageView<'_>) -> bool {
        let Some(cached) = &self.current else {
            return false;
        };
        let recognize::riven::Screen::Comparison(cards) = &cached.screen else {
            return false;
        };
        let matches_cached = self.comparison_locks[0]
            .as_ref()
            .is_some_and(|(card, _, _)| cards.old_complete && card.text == cards.old)
            && self.comparison_locks[1]
                .as_ref()
                .is_some_and(|(card, _, _)| cards.new_complete && card.text == cards.new);
        matches_cached
            && recognize::riven::comparison_occupancy(image, Interface::Full)
                == Some(cached.occupied)
            && recognize::riven::focused_rank(image, Interface::Full)
                .is_none_or(|rank| Some(rank) == cards.rank)
    }

    pub(super) fn defer_partial_comparison(
        &mut self,
        image: &ImageView<'_>,
        previous: Option<&RivenRead>,
        screen: &recognize::riven::Screen,
        occupied: [bool; 3],
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
    ) -> bool {
        // Preserve the last shown pair briefly while a previously verified side is unreadable.
        // A contradictory title or printed value is replacement evidence, never a transition.
        if let (Some(prior), recognize::riven::Screen::Comparison(cards)) = (previous, screen)
            && prior.identity == ComparisonIdentity::ConsistentOrUnknown
            && !same_slot_conflict(&prior.screen, screen, export, catalog)
        {
            let slots = if occupied[0] { [0, 1] } else { [1, 2] };
            let texts = [&cards.old, &cards.new];
            let complete = [cards.old_complete, cards.new_complete];
            let shown = [prior.best.old_complete, prior.best.new_complete];
            let title = |text: &str| {
                text.lines()
                    .find(|line| {
                        line.split_whitespace().count() >= 2
                            && !line.trim_start().starts_with(['+', '-', 'x'])
                    })
                    .map(|line| line.trim().to_ascii_lowercase())
            };
            let recognize::riven::Screen::Comparison(prior_cards) = &prior.screen else {
                return false;
            };
            let prior_texts = [&prior_cards.old, &prior_cards.new];
            let contradicted = (0..2).any(|index| {
                let saved = self.comparison_locks[index].as_ref();
                let after = texts[index];
                saved.is_some_and(|(card, _, _)| {
                    matches!((title(&card.text), title(after)), (Some(old), Some(new)) if old != new)
                }) || changed_printed_value(
                    saved.map_or(prior_texts[index], |(card, _, _)| &card.text),
                    after,
                )
            });
            if contradicted {
                return false;
            }
            let uncertain = (0..2).any(|index| {
                self.comparison_locks[index]
                    .as_ref()
                    .is_some_and(|(_, ink, _)| {
                        shown[index]
                            && !complete[index]
                            && !super::cycle_fingerprint::CardInk::measure(image, slots[index])
                                .is_some_and(|seen| ink.same_comparison_card(&seen))
                    })
            });
            if uncertain
                && riven_view_with_sheet(
                    screen,
                    export,
                    catalog.map(Arc::as_ref),
                    self.sheet.as_deref(),
                )
                .1 == ComparisonIdentity::ConsistentOrUnknown
                && self.within_ambiguity_grace()
            {
                return true;
            }
        }
        false
    }

    pub(super) fn lock_comparison(
        &mut self,
        image: &ImageView<'_>,
        screen: &recognize::riven::Screen,
        occupied: [bool; 3],
        result: &mut RivenView,
        identity: ComparisonIdentity,
        data: (
            Option<&RivenExport>,
            Option<&Arc<warframe_acquisition::CatalogIndex>>,
        ),
    ) {
        let (export, catalog) = data;
        let recognize::riven::Screen::Comparison(cards) = screen else {
            self.comparison_locks = [None, None];
            return;
        };
        if identity != ComparisonIdentity::ConsistentOrUnknown {
            self.comparison_locks = [None, None];
            return;
        }
        let slots = if occupied[0] { [0, 1] } else { [1, 2] };
        for (index, slot) in slots.into_iter().enumerate() {
            let ink = super::cycle_fingerprint::CardInk::measure(image, slot);
            let mut matches_lock =
                self.comparison_locks[index]
                    .as_ref()
                    .is_some_and(|(_, saved, _)| {
                        ink.as_ref()
                            .is_some_and(|seen| saved.same_comparison_card(seen))
                    });
            let (text, complete, verified, weapon) = if index == 0 {
                (
                    &cards.old,
                    cards.old_complete,
                    result.old_complete,
                    result.old_details.weapon.is_some(),
                )
            } else {
                (
                    &cards.new,
                    cards.new_complete,
                    result.new_complete,
                    result.new_details.weapon.is_some(),
                )
            };
            matches_lock |= super::cycle_continuity::keeps_clean_lock(
                self.comparison_locks[index].as_ref(),
                ink.as_ref(),
                text,
            );
            let (stats, suffix) = if index == 0 {
                (&result.old, &result.old_details.suffix)
            } else {
                (&result.new, &result.new_details.suffix)
            };
            if complete
                && (2..=4).contains(&stats.len())
                && suffix.is_some()
                && distinct_stat_identities(stats)
                && verified
                && weapon
                && !matches_lock
                && let Some(ink) = ink
            {
                matches_lock = true;
                self.comparison_locks[index] = Some((
                    recognize::riven::Current {
                        text: text.clone(),
                        rank: cards.rank,
                        complete: true,
                    },
                    ink,
                    if index == 0 {
                        result.old_details.rank
                    } else {
                        result.new_details.rank
                    },
                ));
            }
            if matches_lock && let Some((card, _, badge)) = &mut self.comparison_locks[index] {
                if slot == 1 && cards.rank.is_some() {
                    card.rank = cards.rank;
                    *badge = cards.rank;
                }
                let mut projected = current_view_with_sheet(
                    card,
                    export,
                    catalog.map(Arc::as_ref),
                    self.sheet.as_deref(),
                );
                projected.old_details.rank = *badge;
                if index == 0 {
                    result.old = projected.old;
                    result.old_details = projected.old_details;
                    result.old_complete = projected.old_complete;
                } else {
                    result.new = projected.old;
                    result.new_details = projected.old_details;
                    result.new_complete = projected.old_complete;
                }
            }
        }
    }

    fn promoted_selected(&self, image: &ImageView<'_>) -> Option<recognize::riven::Current> {
        if recognize::riven::selected_geometry(image, Interface::Full) {
            self.retained_selected
                .as_ref()
                .and_then(|(old, old_ink, saved_new)| {
                    let selected = super::cycle_fingerprint::CardInk::measure(image, 1)?;
                    let old_match = old_ink.same_comparison_card(&selected);
                    let new_match = saved_new
                        .as_ref()
                        .is_some_and(|(_, ink)| ink.same_comparison_card(&selected));
                    match (old_match, new_match) {
                        (true, false) => Some(old.clone()),
                        (false, true) => saved_new.as_ref().map(|(card, _)| card.clone()),
                        _ => None,
                    }
                })
        } else {
            None
        }
    }

    pub(super) fn observe_screen(
        &self,
        image: &ImageView<'_>,
        engine: &mut dyn recognize::OcrEngine,
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Option<(recognize::riven::Screen, [bool; 3])>, recognize::OcrError> {
        if let Some(occupancy) = recognize::riven::comparison_occupancy(image, Interface::Full) {
            let slots = if occupancy[0] { [0, 1] } else { [1, 2] };
            let locked: Vec<_> = slots
                .iter()
                .enumerate()
                .map(|(index, &slot)| {
                    let seen = super::cycle_fingerprint::CardInk::measure(image, slot)?;
                    self.comparison_locks[index]
                        .as_ref()
                        .and_then(|(card, ink, _)| {
                            ink.same_comparison_card(&seen).then(|| card.clone())
                        })
                        .or_else(|| {
                            self.retained_selected.as_ref().and_then(|(_, _, new)| {
                                if index == 0 {
                                    self.previous_choice(&seen).map(|(card, _)| card)
                                } else {
                                    new.as_ref().and_then(|(card, ink)| {
                                        ink.same_card(&seen).then(|| card.clone())
                                    })
                                }
                            })
                        })
                })
                .collect();
            if locked.iter().any(Option::is_some) {
                let mut cards = Vec::new();
                for (index, slot) in slots.into_iter().enumerate() {
                    let card = if locked[index].is_some() {
                        locked[index].clone()
                    } else {
                        read_cycle_slot(engine, image, slot, export, catalog, cancelled)
                            .ok()
                            .flatten()
                    };
                    if cancelled() {
                        return Ok(None);
                    }
                    cards.push(card.unwrap_or(recognize::riven::Current {
                        text: String::new(),
                        rank: None,
                        complete: false,
                    }));
                }
                return Ok(Some((
                    recognize::riven::Screen::Comparison(recognize::riven::Comparison {
                        old: cards[0].text.clone(),
                        new: cards[1].text.clone(),
                        rank: recognize::riven::focused_rank(image, Interface::Full),
                        old_complete: cards[0].complete,
                        new_complete: cards[1].complete,
                    }),
                    occupancy,
                )));
            }
        }
        let promoted = self.promoted_selected(image);
        if let Some(mut selected) = promoted {
            if let Some(rank) = recognize::riven::focused_rank(image, Interface::Full) {
                selected.rank = Some(rank);
            }
            Ok(Some((
                recognize::riven::Screen::Current(selected),
                [false, true, false],
            )))
        } else if let Some(occupied) =
            recognize::riven::comparison_occupancy(image, Interface::Full)
        {
            read_cycle_comparison(engine, image, occupied, export, catalog, &cancelled)
        } else {
            recognize::riven::read_located_unless(engine, *image, Interface::Full, cancelled).map(
                |found| {
                    found.map(|mut found| {
                        for (slot, occupied) in found.occupied.into_iter().enumerate() {
                            if !occupied || cancelled() {
                                continue;
                            }
                            if let Some(repaired) =
                                crate::riven_chat_preview::repair_cycle_slot_unless(
                                    image,
                                    found.observations[slot].clone(),
                                    engine,
                                    export,
                                    catalog.map(Arc::as_ref),
                                    slot,
                                    cancelled,
                                )
                            {
                                match &mut found.screen {
                                    recognize::riven::Screen::Current(card) => *card = repaired,
                                    recognize::riven::Screen::Comparison(cards) => {
                                        let old = (slot == 0 && found.occupied[0])
                                            || (slot == 1 && found.occupied[2]);
                                        if old {
                                            cards.old = repaired.text;
                                            cards.old_complete = repaired.complete;
                                        } else {
                                            cards.new = repaired.text;
                                            cards.new_complete = repaired.complete;
                                        }
                                    }
                                }
                            }
                        }
                        (found.screen, found.occupied)
                    })
                },
            )
        }
    }
}

pub(super) fn read_cycle_slot(
    engine: &mut dyn recognize::OcrEngine,
    image: &ImageView<'_>,
    slot: usize,
    export: Option<&RivenExport>,
    catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<recognize::riven::Current>, recognize::OcrError> {
    Ok(
        recognize::riven::observe_slot_unless(engine, *image, Interface::Full, slot, cancelled)?
            .map(|observation| {
                let original = recognize::riven::Current {
                    text: observation.output.text(),
                    rank: observation.rank,
                    complete: observation.complete,
                };
                crate::riven_chat_preview::repair_cycle_slot_unless(
                    image,
                    observation,
                    engine,
                    export,
                    catalog.map(Arc::as_ref),
                    slot,
                    cancelled,
                )
                .unwrap_or(original)
            }),
    )
}

pub(super) fn read_cycle_comparison(
    engine: &mut dyn recognize::OcrEngine,
    image: &ImageView<'_>,
    occupied: [bool; 3],
    export: Option<&RivenExport>,
    catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<(recognize::riven::Screen, [bool; 3])>, recognize::OcrError> {
    let (old_slot, new_slot) = if occupied[0] { (0, 1) } else { (1, 2) };
    let old = read_cycle_slot(engine, image, old_slot, export, catalog, cancelled);
    if cancelled() {
        return Ok(None);
    }
    let new = read_cycle_slot(engine, image, new_slot, export, catalog, cancelled);
    if cancelled() {
        return Ok(None);
    }
    let mut error = None;
    let mut take = |read: Result<Option<recognize::riven::Current>, recognize::OcrError>| match read
    {
        Ok(card) => card,
        Err(failure) => {
            error.get_or_insert(failure);
            None
        }
    };
    let old = take(old);
    let new = take(new);
    let empty = || recognize::riven::Current {
        text: String::new(),
        rank: None,
        complete: false,
    };
    let old = old.unwrap_or_else(empty);
    let new = new.unwrap_or_else(empty);
    let has_stats = |text: &str| !riven::cycle::parse_stats(text).is_empty();
    if !has_stats(&old.text) && !has_stats(&new.text) {
        return error.map_or(Ok(None), Err);
    }
    let rank = if old_slot == 1 { old.rank } else { new.rank };
    Ok(Some((
        recognize::riven::Screen::Comparison(recognize::riven::Comparison {
            old: old.text,
            new: new.text,
            rank,
            old_complete: old.complete,
            new_complete: new.complete,
        }),
        occupied,
    )))
}

pub(super) fn apply_rank_badges(
    view: &mut RivenView,
    screen: &recognize::riven::Screen,
    occupied: [bool; 3],
    prior: Option<&RivenView>,
) {
    if let recognize::riven::Screen::Comparison(cards) = screen {
        view.old_details.rank = prior.and_then(|v| v.old_details.rank);
        view.new_details.rank = prior.and_then(|v| v.new_details.rank);
        match occupied {
            [false, true, true] => view.old_details.rank = cards.rank,
            [true, true, false] => view.new_details.rank = cards.rank,
            _ => {
                view.old_details.rank = None;
                view.new_details.rank = None;
            }
        }
    }
}

pub(super) fn same_printed_value(left: &cycle::PrintedStat, right: &cycle::PrintedStat) -> bool {
    left.value.to_bits() == right.value.to_bits()
        && left.unit == right.unit
        && left.half_step == right.half_step
}

fn changed_printed_value(before: &str, after: &str) -> bool {
    let after = cycle::parse_stats(after);
    cycle::parse_stats(before).iter().any(|old| {
        after.iter().any(|new| {
            cycle::canonical_stat_name(&old.name)
                .eq_ignore_ascii_case(cycle::canonical_stat_name(&new.name))
                && !same_printed_value(old, new)
        })
    })
}

fn distinct_stat_identities(stats: &[overlay::RivenStatView]) -> bool {
    let mut identities = std::collections::BTreeSet::new();
    stats.iter().all(|stat| {
        stat.identity
            .as_deref()
            .is_some_and(|identity| identities.insert(identity))
    })
}

// Replacement requires physically plausible, complete reads of both rolls. A changed title and
// a changed signed value or unit must corroborate each other on the same roll.
pub(super) fn proven_replacement(
    prior: &recognize::riven::Screen,
    next: &recognize::riven::Screen,
    shown: &RivenView,
    export: Option<&RivenExport>,
) -> bool {
    use recognize::riven::Screen;
    let (Screen::Comparison(prior), Screen::Comparison(next), Some(export)) = (prior, next, export)
    else {
        return false;
    };
    let supported_roll = |stats: &[overlay::RivenStatView]| {
        (2..=4).contains(&stats.len())
            && distinct_stat_identities(stats)
            && stats.iter().all(|stat| stat.range.is_some())
    };
    if next.rank != Some(8)
        || !shown.old_complete
        || !shown.new_complete
        || shown.old_details.weapon.is_none()
        || shown.new_details.weapon.is_none()
        || !supported_roll(&shown.old)
        || !supported_roll(&shown.new)
    {
        return false;
    }
    let changed = |before: &str, after: &str| {
        let title = |text: &str| {
            text.lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("")
                .trim()
                .to_owned()
        };
        if title(before).eq_ignore_ascii_case(&title(after))
            || identified_weapon(export, before).is_none()
            || identified_weapon(export, after).is_none()
        {
            return false;
        }
        let new_stats = cycle::parse_stats(after);
        cycle::parse_stats(before).iter().any(|old| {
            new_stats.iter().any(|new| {
                old.name.eq_ignore_ascii_case(&new.name)
                    && (old.value != new.value || old.unit != new.unit)
            })
        })
    };
    changed(&prior.old, &next.old) || changed(&prior.new, &next.new)
}

// Focus swaps move the cards between physical slots. Reuse the prior read only when both full
// titles, the measured rank, and multiple independent printed values establish the same pair.
pub(super) fn same_comparison(
    left: &recognize::riven::Screen,
    right: &recognize::riven::Screen,
) -> bool {
    use recognize::riven::Screen;
    let (Screen::Comparison(left), Screen::Comparison(right)) = (left, right) else {
        return false;
    };
    if left.rank != Some(8) || right.rank != left.rank {
        return false;
    }
    fn title(text: &str) -> &str {
        text.lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim()
    }
    let (old_title, new_title) = (title(&left.old), title(&left.new));
    if old_title.split_whitespace().count() < 2
        || new_title.split_whitespace().count() < 2
        || old_title.eq_ignore_ascii_case(new_title)
        || !old_title.eq_ignore_ascii_case(title(&right.old))
        || !new_title.eq_ignore_ascii_case(title(&right.new))
    {
        return false;
    }
    let matches = |left: &str, right: &str| {
        let left = cycle::parse_stats(left);
        let right = cycle::parse_stats(right);
        let mut right_names = std::collections::BTreeSet::new();
        if right.iter().any(|stat| {
            !right_names.insert(cycle::canonical_stat_name(&stat.name).to_ascii_lowercase())
        }) {
            return None;
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut count = 0;
        for first in &left {
            let name = cycle::canonical_stat_name(&first.name);
            if !seen.insert(name.to_ascii_lowercase()) {
                return None;
            }
            if let Some(second) = right
                .iter()
                .find(|stat| cycle::canonical_stat_name(&stat.name).eq_ignore_ascii_case(name))
            {
                if !same_printed_value(first, second) {
                    return None;
                }
                count += 1;
            }
        }
        Some(count)
    };
    matches(&left.old, &right.old).is_some_and(|count| count >= 1)
        && matches(&left.new, &right.new).is_some_and(|count| count >= 2)
}

#[cfg(test)]
pub(super) fn riven_view(
    screen: &recognize::riven::Screen,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> (RivenView, ComparisonIdentity) {
    riven_view_with_sheet(screen, export, catalog, None)
}

pub(super) fn riven_view_with_sheet(
    screen: &recognize::riven::Screen,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    sheet: Option<&Sheet>,
) -> (RivenView, ComparisonIdentity) {
    match screen {
        recognize::riven::Screen::Current(card) => (
            current_view_with_sheet(card, export, catalog, sheet),
            ComparisonIdentity::ConsistentOrUnknown,
        ),
        recognize::riven::Screen::Comparison(cards) => {
            view_with_identity(cards, export, catalog, sheet)
        }
    }
}

pub(super) fn clear_grades(view: &mut RivenView) {
    for stat in view.old.iter_mut().chain(&mut view.new) {
        stat.grade = None;
        stat.quality = None;
        stat.curse = None;
    }
    for details in [&mut view.old_details, &mut view.new_details] {
        **details = Default::default();
    }
}

pub(super) fn complete(view: &RivenView) -> bool {
    view.old_complete && (view.single || view.new_complete)
}

pub(super) fn slot_improves(
    candidate: &[overlay::RivenStatView],
    candidate_complete: bool,
    best: &[overlay::RivenStatView],
    best_complete: bool,
) -> bool {
    let grade_count =
        |stats: &[overlay::RivenStatView]| stats.iter().filter(|stat| stat.grade.is_some()).count();
    if candidate_complete && !best_complete {
        // A retry can remove an OCR duplicate when it preserves each independently
        // read row in order. Disagreeing duplicates cannot establish a printed value.
        let mut by_identity = std::collections::BTreeMap::new();
        let mut evidence = Vec::with_capacity(best.len());
        for stat in best {
            if let Some(identity) = stat.identity.as_deref()
                && let Some(previous) = by_identity.insert(identity, stat.text.as_str())
            {
                if previous != stat.text {
                    return false;
                }
                continue;
            }
            evidence.push(&stat.text);
        }
        if evidence.len() < best.len() {
            let mut remaining = candidate.iter();
            return (2..=4).contains(&candidate.len())
                && distinct_stat_identities(candidate)
                && grade_count(candidate) >= grade_count(best)
                && evidence
                    .into_iter()
                    .all(|text| remaining.any(|seen| seen.text == *text));
        }
    }

    let mut remaining = candidate.iter();
    let preserves_values = best.iter().all(|known| {
        remaining.any(|seen| {
            seen.text == known.text
                || (!best_complete
                    && seen
                        .text
                        .strip_prefix(&known.text)
                        .is_some_and(|suffix| suffix.starts_with(char::is_whitespace)))
        })
    });
    let same_shape = candidate.len() >= best.len()
        && (!best_complete || candidate_complete)
        && grade_count(candidate) >= grade_count(best)
        && preserves_values;
    let better_evidence = candidate.len() > best.len()
        || (candidate_complete && !best_complete)
        || grade_count(candidate) > grade_count(best);
    same_shape && better_evidence
}

pub(super) fn merge_better_screen(
    best_screen: &mut recognize::riven::Screen,
    best: &RivenView,
    candidate_screen: &recognize::riven::Screen,
    candidate: &RivenView,
) -> bool {
    use recognize::riven::Screen;
    let old = slot_improves(
        &candidate.old,
        candidate.old_complete,
        &best.old,
        best.old_complete,
    );
    let new = slot_improves(
        &candidate.new,
        candidate.new_complete,
        &best.new,
        best.new_complete,
    );
    match (best_screen, candidate_screen) {
        (Screen::Current(best), Screen::Current(candidate)) if old => {
            *best = candidate.clone();
            true
        }
        (Screen::Comparison(best), Screen::Comparison(candidate)) => {
            if old {
                best.old.clone_from(&candidate.old);
                best.old_complete = candidate.old_complete;
            }
            if new {
                best.new.clone_from(&candidate.new);
                best.new_complete = candidate.new_complete;
            }
            old || new
        }
        _ => false,
    }
}

pub(crate) fn same_catalog(
    left: Option<&Arc<warframe_acquisition::CatalogIndex>>,
    right: Option<&Arc<warframe_acquisition::CatalogIndex>>,
) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => Arc::ptr_eq(left, right),
        (None, None) => true,
        _ => false,
    }
}

#[cfg(test)]
mod comparison_error_tests {
    use super::*;
    use recognize::{OcrLine, OcrOutput, OcrWord, PixelFormat, PixelRect};
    use std::time::Duration;

    fn readable() -> OcrOutput {
        let lines = ["Ether Daggers Acri", "+100% Damage", "+100% Heat"]
            .iter()
            .enumerate()
            .map(|(index, text)| {
                let bbox = PixelRect {
                    x: 100,
                    y: 30 + index as u32 * 30,
                    width: 120,
                    height: 20,
                };
                OcrLine {
                    words: vec![OcrWord {
                        text: (*text).into(),
                        confidence: 1.0,
                        bbox,
                        symbols: vec![],
                    }],
                    bbox,
                    confidence: 1.0,
                }
            })
            .collect();
        OcrOutput {
            lines,
            elapsed: Duration::ZERO,
        }
    }

    #[test]
    fn comparison_reads_both_slots_when_either_ocr_fails() {
        for (bytes, occupied) in [
            (
                include_bytes!("../../recognize/tests/fixtures/riven-cycle/comparison.png")
                    .as_slice(),
                [false, true, true],
            ),
            (
                include_bytes!("../../recognize/tests/fixtures/riven-cycle/comparison2.png")
                    .as_slice(),
                [true, true, false],
            ),
        ] {
            let data = corpus_test_data::decode_png(bytes).unwrap();
            let pixels = data.rgba().unwrap();
            let frame = ImageView::new(
                data.width,
                data.height,
                data.width as usize * 4,
                PixelFormat::Rgba8,
                &pixels,
            )
            .unwrap();
            assert_eq!(
                recognize::riven::comparison_occupancy(&frame, Interface::Full),
                Some(occupied)
            );
            for failed in 0..2 {
                let mut engine = recognize::fake::FakeEngine::new();
                let script = engine.script().clone();
                for slot in 0..2 {
                    script.push(if slot == failed {
                        Err(recognize::OcrError::Engine("slot failed"))
                    } else {
                        Ok(readable())
                    });
                }
                let (screen, found) =
                    read_cycle_comparison(&mut engine, &frame, occupied, None, None, &|| false)
                        .unwrap()
                        .unwrap();
                assert_eq!(found, occupied);
                let recognize::riven::Screen::Comparison(cards) = screen else {
                    panic!("comparison expected")
                };
                assert_eq!(cards.old.is_empty(), failed == 0);
                assert_eq!(cards.new.is_empty(), failed == 1);
                assert!(!if failed == 0 {
                    cards.old_complete
                } else {
                    cards.new_complete
                });
                assert_eq!(script.requests().len(), 2);
            }
            let mut engine = recognize::fake::FakeEngine::new();
            let mut one_row = readable();
            one_row.lines.pop();
            engine
                .script()
                .push(Err(recognize::OcrError::Engine("first failed")));
            engine.script().push(Ok(one_row));
            let Some((recognize::riven::Screen::Comparison(cards), _)) =
                read_cycle_comparison(&mut engine, &frame, occupied, None, None, &|| false)
                    .unwrap()
            else {
                panic!("one readable row remains visible")
            };
            assert!(cards.old.is_empty());
            assert!(cards.new.contains("+100% Damage"));
            assert!(!cards.new_complete);
            let mut engine = recognize::fake::FakeEngine::new();
            engine
                .script()
                .push(Err(recognize::OcrError::Engine("first failed")));
            engine.script().push(Ok(OcrOutput {
                lines: vec![],
                elapsed: Duration::ZERO,
            }));
            assert!(matches!(
                read_cycle_comparison(&mut engine, &frame, occupied, None, None, &|| false),
                Err(recognize::OcrError::Engine("first failed"))
            ));
            assert_eq!(engine.requests().len(), 2);
            let mut engine = recognize::fake::FakeEngine::always(Err(recognize::OcrError::Engine(
                "both failed",
            )));
            assert!(matches!(
                read_cycle_comparison(&mut engine, &frame, occupied, None, None, &|| false),
                Err(recognize::OcrError::Engine("both failed"))
            ));
            assert_eq!(engine.requests().len(), 2);
            let mut engine =
                recognize::fake::FakeEngine::always(Err(recognize::OcrError::Engine("cancelled")));
            let script = engine.script().clone();
            assert!(
                read_cycle_comparison(&mut engine, &frame, occupied, None, None, &|| !script
                    .requests()
                    .is_empty())
                .unwrap()
                .is_none()
            );
            assert_eq!(script.requests().len(), 1);
        }
    }
}

#[cfg(test)]
mod comparison_evidence_tests {
    use super::*;
    use recognize::{
        PixelFormat,
        riven::{Comparison, Current, Screen},
    };

    #[test]
    fn contradictory_side_vetoes_grace_for_other_unreadable_side() {
        let decoded = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/comparison.png"
        ))
        .unwrap();
        let pixels = decoded.rgba().unwrap();
        let blank = vec![0; pixels.len()];
        let image = |pixels| {
            ImageView::new(
                decoded.width,
                decoded.height,
                decoded.width as usize * 4,
                PixelFormat::Rgba8,
                pixels,
            )
            .unwrap()
        };
        let saved_image = image(&pixels);
        let transition = image(&blank);
        let occupied = [false, true, true];
        let old = "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage";
        let new = "Ether Daggers Argi\n+135.8% Heat\nx1.7 Damage to Grineer\n+12.3% Critical Chance on Slide Attack";
        let saved = Comparison {
            old: old.into(),
            new: new.into(),
            rank: Some(8),
            old_complete: true,
            new_complete: true,
        };
        let prior_screen = Screen::Comparison(saved.clone());
        let prior = RivenRead {
            fingerprint: card_fingerprint(&saved_image, occupied).unwrap(),
            occupied,
            best: riven_view(&prior_screen, None, None).0,
            screen: prior_screen,
            identity: ComparisonIdentity::ConsistentOrUnknown,
            catalog: None,
            attempts: 1,
            next_attempt: Instant::now(),
        };
        let mut cache = RivenCache {
            comparison_locks: [
                Some((
                    Current {
                        text: old.into(),
                        rank: Some(8),
                        complete: true,
                    },
                    super::super::cycle_fingerprint::CardInk::measure(&saved_image, 1).unwrap(),
                    Some(8),
                )),
                None,
            ],
            ..Default::default()
        };
        let partial = Comparison {
            old: "Ether Daggers Acri".into(),
            old_complete: false,
            ..saved
        };
        assert!(cache.defer_partial_comparison(
            &transition,
            Some(&prior),
            &Screen::Comparison(partial.clone()),
            occupied,
            None,
            None,
        ));
        for changed in [
            new.replace("+135.8%", "-135.8%"),
            new.replace("+135.8%", "+135.8"),
            new.replace("+135.8%", "+135.80%"),
            new.replace(
                "+12.3% Critical Chance on Slide Attack",
                "+12.4% Critical Chance for Slide Attack",
            ),
        ] {
            let contradictory = Screen::Comparison(Comparison {
                new: changed,
                ..partial.clone()
            });
            assert!(!cache.defer_partial_comparison(
                &transition,
                Some(&prior),
                &contradictory,
                occupied,
                None,
                None,
            ));
        }
    }

    #[test]
    fn same_pair_rejects_conflicting_or_repeated_alias_evidence() {
        let saved = Comparison {
            old: "Ether Daggers Acri\n+104.5% Critical Damage".into(),
            new: "Ether Daggers Argi\n+135.8% Heat\nx1.7 Damage to Grineer\n+12.3% Critical Chance on Slide Attack".into(),
            rank: Some(8),
            old_complete: true,
            new_complete: true,
        };
        let prior = Screen::Comparison(saved.clone());
        let candidate = |new| {
            Screen::Comparison(Comparison {
                new,
                ..saved.clone()
            })
        };
        let alias = saved.new.replace("on Slide Attack", "for Slide Attack");
        assert!(same_comparison(&prior, &candidate(alias.clone())));
        assert!(!same_comparison(
            &prior,
            &candidate(alias.replace("+12.3%", "+12.4%")),
        ));
        let duplicate = candidate(format!(
            "{}\n+12.3% Critical Chance for Slide Attack",
            saved.new
        ));
        assert!(!same_comparison(&prior, &duplicate));
        assert!(!same_comparison(&duplicate, &prior));
    }

    #[test]
    fn complete_retry_can_remove_identical_ocr_duplicates() {
        let row = |identity: &str, text: &str| overlay::RivenStatView {
            identity: Some(identity.into()),
            text: text.into(),
            ..Default::default()
        };
        let damage = row("damage", "+104.5% Melee Damage");
        let heat = row("heat", "+135.8% Heat");
        let range = row("range", "+1.2m Range");
        let clean = [damage.clone(), heat.clone()];
        let repeated = [damage.clone(), heat.clone(), damage.clone()];
        assert!(slot_improves(&clean, true, &repeated, false));
        assert!(!slot_improves(&clean, false, &repeated, false));
        assert!(!slot_improves(
            &[heat.clone(), damage.clone()],
            true,
            &repeated,
            false,
        ));
        assert!(!slot_improves(
            &[damage.clone(), range.clone()],
            true,
            &repeated,
            false,
        ));
        assert!(!slot_improves(&repeated, true, &repeated, false));

        let changed_heat = row("heat", "+135.9% Heat");
        assert!(!slot_improves(
            &[damage.clone(), changed_heat],
            true,
            &repeated,
            false,
        ));
        let disagreement = [damage, heat, row("damage", "+104.6% Melee Damage")];
        assert!(!slot_improves(&clean, true, &disagreement, false));
    }

    #[test]
    fn replacement_accepts_plausible_rounded_values_and_requires_independent_evidence() {
        let export = super::super::super::tests::export();
        let old = "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage\n+9.2s Combo Duration\n-96.6% Chance to Gain Combo Count";
        let rounded = "Ether Daggers Argi-vex\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested";
        let next = Comparison {
            old: old.into(),
            new: rounded.into(),
            rank: Some(8),
            old_complete: true,
            new_complete: true,
        };
        let prior = Screen::Comparison(Comparison {
            old: old.replace("Acri", "Tempia").replace("+104.5%", "+105.5%"),
            ..next.clone()
        });
        let screen = Screen::Comparison(next.clone());
        let (shown, identity) = riven_view(&screen, Some(&export), None);
        assert_eq!(identity, ComparisonIdentity::ConsistentOrUnknown);
        assert!(
            shown
                .new
                .iter()
                .all(|stat| stat.grade.is_some() && stat.quality.is_some())
        );
        assert!(shown.new.iter().all(|stat| stat.range.is_some()));
        assert!(proven_replacement(&prior, &screen, &shown, Some(&export)));

        for new in [
            rounded.replace("+135.8%", "+9999.9%"),
            rounded.replace("Ether Daggers", "Unknown Weapon"),
            rounded.replace("x1.7 Damage to Grineer", "+135.8% Heat"),
        ] {
            let invalid = Screen::Comparison(Comparison {
                new,
                ..next.clone()
            });
            let shown = riven_view(&invalid, Some(&export), None).0;
            assert!(!proven_replacement(&prior, &invalid, &shown, Some(&export)));
        }
        let title_only = Screen::Comparison(Comparison {
            old: old.replace("Acri", "Tempia"),
            ..next.clone()
        });
        assert!(!proven_replacement(
            &title_only,
            &screen,
            &shown,
            Some(&export)
        ));
        let partial = Screen::Comparison(Comparison {
            new_complete: false,
            ..next
        });
        let partial_view = riven_view(&partial, Some(&export), None).0;
        assert!(!proven_replacement(
            &prior,
            &partial,
            &partial_view,
            Some(&export)
        ));
    }
}
