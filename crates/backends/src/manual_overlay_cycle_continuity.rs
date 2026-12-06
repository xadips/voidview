//! Preserve an independently verified roll when a later OCR read contains the same evidence.

use super::*;

fn matches_partial(
    saved: &recognize::riven::Current,
    observed: &recognize::riven::Current,
    export: Option<&RivenExport>,
    allow_missing: bool,
) -> bool {
    if !saved.complete || observed.complete {
        return false;
    }
    fn title(text: &str) -> &str {
        text.lines()
            .find(|line| line.split_whitespace().count() >= 2)
            .unwrap_or("")
            .trim()
    }
    let expected_title = title(&saved.text);
    if expected_title.split_whitespace().count() < 2 {
        return false;
    }
    let mut found_title = false;
    for line in observed
        .text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if line.eq_ignore_ascii_case(expected_title) {
            found_title = true;
            break;
        }
        // A short, single-token artwork OCR fragment can precede the title. A
        // different title or a stat before it is contradictory evidence.
        if line.split_whitespace().count() != 1
            || line.starts_with(['+', '-', '−', '＋', '－', '﹣'])
            || line.starts_with(char::is_numeric)
        {
            return false;
        }
    }
    if !found_title {
        return false;
    }
    let expected = cycle::parse_stats(&saved.text);
    let actual = cycle::parse_stats(&observed.text);
    let signed_lines = observed
        .text
        .lines()
        .filter(|line| {
            let line = line.trim_start();
            line.starts_with(['+', '-', '−', '＋', '－', '﹣'])
                || line.starts_with(char::is_numeric)
                || line
                    .strip_prefix(['x', 'X', '×'])
                    .is_some_and(|rest| rest.starts_with(char::is_numeric))
        })
        .count();
    if !(2..=4).contains(&expected.len())
        || actual.is_empty()
        || actual.len() > expected.len()
        || (!allow_missing && actual.len() != expected.len())
        || signed_lines != actual.len()
    {
        return false;
    }
    let mut exact_labels = 0;
    let mut next = 0;
    for actual in &actual {
        let actual_name = cycle::canonical_stat_name(&actual.name);
        let known_other_label = export.is_some_and(|export| {
            export.classes.iter().any(|(class, bases)| {
                bases.keys().any(|tag| {
                    riven::stat_name(tag, class.is_melee()).eq_ignore_ascii_case(actual_name)
                })
            })
        });
        let matching: Vec<_> = expected
            .iter()
            .enumerate()
            .skip(next)
            .filter(|(_, expected)| {
                let expected_name = cycle::canonical_stat_name(&expected.name);
                let same_label = expected_name.eq_ignore_ascii_case(actual_name);
                let numeric_suffix = !known_other_label
                    && actual_name
                        .strip_suffix(|c: char| c.is_ascii_digit())
                        .is_some_and(|name| expected_name.eq_ignore_ascii_case(name));
                let typo = !known_other_label
                    && export.is_some()
                    && expected_name.len() >= 4
                    && actual_name.len() >= 3
                    && expected_name.is_ascii()
                    && actual_name.is_ascii()
                    && recognize::matching::edit_distance(
                        &expected_name.to_ascii_lowercase(),
                        &actual_name.to_ascii_lowercase(),
                    ) == 1;
                same_printed_value(expected, actual) && (same_label || numeric_suffix || typo)
            })
            .collect();
        if matching.len() != 1 {
            return false;
        }
        let (index, found) = matching[0];
        exact_labels +=
            usize::from(cycle::canonical_stat_name(&found.name).eq_ignore_ascii_case(actual_name));
        next = index + 1;
    }
    exact_labels > 0
}

/// Keep the clean signature when OCR confirms its text and only detached art changed.
pub(super) fn keeps_clean_lock(
    lock: Option<&(
        recognize::riven::Current,
        super::cycle_fingerprint::CardInk,
        Option<u8>,
    )>,
    seen: Option<&super::cycle_fingerprint::CardInk>,
    text: &str,
) -> bool {
    lock.is_some_and(|(saved, reference, _)| {
        saved.text == text
            && seen.is_some_and(|seen| reference.same_comparison_card_allow_leading_art(seen))
    })
}

fn trusted_candidate(
    candidate: &recognize::riven::Current,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    sheet: Option<&Sheet>,
) -> bool {
    let projected = current_view_with_sheet(candidate, export, catalog, sheet);
    let mut identities = std::collections::BTreeSet::new();
    export.is_some()
        && projected.old_details.weapon.is_some()
        && projected.old_complete
        && (2..=4).contains(&projected.old.len())
        && projected.old.iter().all(|row| {
            row.identity
                .as_deref()
                .is_some_and(|id| identities.insert(id))
        })
}

fn matched_candidate<'a>(
    observed: &recognize::riven::Current,
    candidates: impl IntoIterator<Item = &'a recognize::riven::Current>,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    sheet: Option<&Sheet>,
) -> Option<recognize::riven::Current> {
    let mut matched: Option<&recognize::riven::Current> = None;
    for candidate in candidates {
        if !matches_partial(candidate, observed, export, false)
            || matches!((candidate.rank, observed.rank), (Some(a), Some(b)) if a != b)
        {
            continue;
        }
        if !trusted_candidate(candidate, export, catalog, sheet) {
            continue;
        }
        if matched.is_some_and(|previous| {
            previous.text != candidate.text
                || matches!((previous.rank, candidate.rank), (Some(a), Some(b)) if a != b)
        }) {
            return None;
        }
        if matched.is_none_or(|previous| previous.rank.is_none() && candidate.rank.is_some()) {
            matched = Some(candidate);
        }
    }
    matched.cloned()
}

fn weak(
    complete: bool,
    rows: &[overlay::RivenStatView],
    weapon: bool,
    export: Option<&RivenExport>,
) -> bool {
    !complete
        || rows.len() < 2
        || (export.is_some() && weapon && rows.iter().any(|row| row.identity.is_none()))
}

fn previous_cards(prior: Option<&RivenRead>) -> [Option<recognize::riven::Current>; 2] {
    let previous = prior.and_then(|prior| match &prior.screen {
        recognize::riven::Screen::Comparison(cards) => Some((cards, &prior.best)),
        _ => None,
    });
    [0, 1].map(|index| {
        previous.and_then(|(cards, view)| {
            let (text, complete, verified, rank) = if index == 0 {
                (
                    &cards.old,
                    cards.old_complete,
                    view.old_complete,
                    view.old_details.rank,
                )
            } else {
                (
                    &cards.new,
                    cards.new_complete,
                    view.new_complete,
                    view.new_details.rank,
                )
            };
            (complete && verified).then(|| recognize::riven::Current {
                text: text.clone(),
                rank,
                complete: true,
            })
        })
    })
}

impl RivenCache {
    pub(super) fn observe_with_continuity(
        &self,
        image: &ImageView<'_>,
        engine: &mut dyn recognize::OcrEngine,
        data: (
            Option<&RivenExport>,
            Option<&Arc<warframe_acquisition::CatalogIndex>>,
        ),
        cancelled: &impl Fn() -> bool,
        prior: Option<&RivenRead>,
        sessions: &mut super::super::cycle_rows::RowSessions,
    ) -> Result<Option<(recognize::riven::Screen, [bool; 3])>, recognize::OcrError> {
        let (export, catalog) = data;
        let mut found = self.observe_screen(image, engine, export, catalog, cancelled, sessions);
        if let Ok(Some((screen, occupied))) = &mut found {
            self.preserve_complete_cards(screen, image, *occupied, export, catalog, prior);
        }
        found
    }

    fn preserve_current(
        &self,
        card: &mut recognize::riven::Current,
        view: &RivenView,
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
        prior: Option<&RivenRead>,
    ) {
        if !weak(
            view.old_complete,
            &view.old,
            view.old_details.weapon.is_some(),
            export,
        ) {
            return;
        }
        let mut observed = card.clone();
        observed.complete = false;
        let previous = prior.and_then(|prior| match &prior.screen {
            recognize::riven::Screen::Current(card) if card.complete && prior.best.old_complete => {
                Some(card)
            }
            _ => None,
        });
        let snapshot = self.retained_selected.as_ref();
        let candidates = snapshot
            .into_iter()
            .flat_map(|(old, _, new)| std::iter::once(old).chain(new.iter().map(|(card, _)| card)))
            .chain(previous);
        if let Some(saved) = matched_candidate(
            &observed,
            candidates,
            export,
            catalog.map(Arc::as_ref),
            self.sheet.as_deref(),
        ) {
            card.text = saved.text;
            card.complete = true;
            card.rank = card.rank.or(saved.rank);
        }
    }

    pub(super) fn preserve_complete_cards(
        &self,
        screen: &mut recognize::riven::Screen,
        image: &ImageView<'_>,
        occupied: [bool; 3],
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
        prior: Option<&RivenRead>,
    ) {
        if prior.is_none()
            && self.comparison_locks.iter().all(Option::is_none)
            && self.retained_selected.is_none()
        {
            return;
        }
        let (view, identity) = riven_view_with_sheet(
            screen,
            export,
            catalog.map(Arc::as_ref),
            self.sheet.as_deref(),
        );
        if identity != ComparisonIdentity::ConsistentOrUnknown {
            return;
        }
        let prior = prior.filter(|prior| prior.identity == ComparisonIdentity::ConsistentOrUnknown);
        match screen {
            recognize::riven::Screen::Current(card) => {
                self.preserve_current(card, &view, export, catalog, prior)
            }
            recognize::riven::Screen::Comparison(cards) => {
                let prior_cards = previous_cards(prior);
                for index in 0..2 {
                    let is_weak = if index == 0 {
                        weak(
                            view.old_complete,
                            &view.old,
                            view.old_details.weapon.is_some(),
                            export,
                        )
                    } else {
                        weak(
                            view.new_complete,
                            &view.new,
                            view.new_details.weapon.is_some(),
                            export,
                        )
                    };
                    if !is_weak {
                        continue;
                    }
                    let (text, complete) = if index == 0 {
                        (&mut cards.old, &mut cards.old_complete)
                    } else {
                        (&mut cards.new, &mut cards.new_complete)
                    };
                    let focused = if occupied[0] { index == 1 } else { index == 0 };
                    let observed = recognize::riven::Current {
                        text: text.clone(),
                        rank: focused.then_some(cards.rank).flatten(),
                        complete: false,
                    };
                    let lock = self.comparison_locks[index]
                        .as_ref()
                        .map(|(card, _, rank)| {
                            let mut card = card.clone();
                            card.rank = *rank;
                            card
                        });
                    let snapshot_candidates =
                        self.retained_selected
                            .as_ref()
                            .into_iter()
                            .flat_map(|(old, _, new)| {
                                let old = (index == 0).then_some(old);
                                let new = new.as_ref().filter(|_| index == 0).map(|(card, _)| card);
                                old.into_iter().chain(new)
                            });
                    let ink_candidate = self.comparison_locks[index].as_ref().and_then(
                        |(card, ink, rank)| {
                            let slot = if occupied[0] { index } else { index + 1 };
                            let seen = super::cycle_fingerprint::CardInk::measure(image, slot)?;
                            if !ink.same_comparison_card_allow_leading_art(&seen)
                                || !matches_partial(card, &observed, export, true)
                                || matches!((*rank, observed.rank), (Some(a), Some(b)) if a != b)
                                || !trusted_candidate(
                                    card,
                                    export,
                                    catalog.map(Arc::as_ref),
                                    self.sheet.as_deref(),
                                )
                            {
                                return None;
                            }
                            let mut card = card.clone();
                            card.rank = *rank;
                            Some(card)
                        },
                    );
                    if let Some(saved) = matched_candidate(
                        &observed,
                        lock.iter()
                            .chain(prior_cards[index].iter())
                            .chain(snapshot_candidates),
                        export,
                        catalog.map(Arc::as_ref),
                        self.sheet.as_deref(),
                    )
                    .or(ink_candidate)
                    {
                        *text = saved.text;
                        *complete = true;
                        if focused {
                            cards.rank = cards.rank.or(saved.rank);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(text: &str, complete: bool) -> recognize::riven::Current {
        recognize::riven::Current {
            text: text.into(),
            rank: Some(8),
            complete,
        }
    }

    #[test]
    fn matching_requires_title_every_printed_value_and_each_row() {
        let saved = card("Cinta Heracan\n+111.1% Multishot\n+77.8% Zoom", true);
        let weak = card("Cinta Heracan\n+111.1% Multishot\n+77.8% Zoom1", false);
        assert!(matches_partial(&saved, &weak, None, false));
        let noisy_saved = card(&format!("OVI8r\n{}", saved.text), true);
        assert!(matches_partial(&noisy_saved, &weak, None, false));
        assert!(matches_partial(
            &saved,
            &card(&format!("OVI8r\n{}", weak.text), false),
            None,
            false
        ));
        assert!(!matches_partial(
            &saved,
            &card(&format!("Dread Heracan\n{}", weak.text), false),
            None,
            false
        ));
        for changed in [
            weak.text.replace("Heracan", "Arma-puratox"),
            weak.text.replace("Cinta", "Dread"),
            weak.text.replace("111.1%", "111.2%"),
            weak.text.replace("77.8%", "77.80%"),
            weak.text.replace("77.8%", "77.8"),
            weak.text.replace("+77.8%", "-77.8%"),
            weak.text.replace("Zoom1", "Reload Speed"),
            weak.text.replace("+77.8% Zoom1", "+77.8% Heat"),
            weak.text.replace("+77.8% Zoom1", "+77.8% Zoom1\n+5% Heat"),
            weak.text
                .replace("+77.8% Zoom1", "+77.8% Zoom1\n+oops Heat"),
            weak.text.replace("+77.8% Zoom1", ""),
            weak.text.replace("+77.8% Zoom1", "+111.1% Multishot"),
        ] {
            assert!(
                !matches_partial(&saved, &card(&changed, false), None, false),
                "{changed}"
            );
        }
        assert!(!matches_partial(
            &saved,
            &card(&weak.text, true),
            None,
            false
        ));
        let missing = card("Cinta Heracan\n+111.1% Multishot", false);
        assert!(!matches_partial(&saved, &missing, None, false));
        assert!(matches_partial(&saved, &missing, None, true));
        let unsigned_change = card("Cinta Heracan\n+111.1% Multishot\n78.8% Zoom", false);
        assert!(!matches_partial(&saved, &unsigned_change, None, true));
        let changed_stat = card("Cinta Heracan\n+111.1% Multishot\n+77.8% Heat", false);
        assert!(!matches_partial(
            &saved,
            &changed_stat,
            Some(&super::super::super::tests::export()),
            true
        ));
        let typo = card("Cinta Heracan\n+111.1% Multishot\n+77.8% Zom", false);
        let export = super::super::super::tests::export();
        assert!(matches_partial(&saved, &typo, Some(&export), false));
    }

    #[test]
    fn complete_prior_survives_partial_geometry_without_pixel_locks() {
        let frame = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/comparison.png"
        ))
        .unwrap();
        let pixels = frame.rgba().unwrap();
        let image = ImageView::new(
            frame.width,
            frame.height,
            frame.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        let old = "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage";
        let new = "Ether Daggers Argi\n+135.8% Heat\nx1.7 Damage to Grineer";
        let screen = recognize::riven::Screen::Comparison(recognize::riven::Comparison {
            old: old.into(),
            new: new.into(),
            rank: Some(8),
            old_complete: true,
            new_complete: true,
        });
        let export = super::super::super::tests::export();
        let (mut best, identity) = riven_view(&screen, Some(&export), None);
        apply_rank_badges(&mut best, &screen, [false, true, true], None);
        assert!(best.old_complete && best.old.iter().all(|row| row.grade.is_some()));
        let prior = RivenRead {
            fingerprint: card_fingerprint(&image, [false, true, true]).unwrap(),
            occupied: [false, true, true],
            best,
            screen,
            identity,
            catalog: None,
            attempts: 3,
            next_attempt: Instant::now(),
        };
        let cache = RivenCache::default();
        let candidate = |old: String, other: String, complete: bool| {
            recognize::riven::Screen::Comparison(recognize::riven::Comparison {
                old,
                new: other,
                rank: Some(8),
                old_complete: complete,
                new_complete: true,
            })
        };
        for (weak, complete) in [
            (old.replace("Melee Damage", "Melee Damage1"), true),
            (old.replace("Melee Damage", "Melee Damag"), true),
        ] {
            let mut observed = candidate(weak, new.into(), complete);
            cache.preserve_complete_cards(
                &mut observed,
                &image,
                [false, true, true],
                Some(&export),
                None,
                Some(&prior),
            );
            let recognize::riven::Screen::Comparison(cards) = &observed else {
                unreachable!()
            };
            assert_eq!(cards.old, old);
            assert!(cards.old_complete);
            let (view, _) = riven_view(&observed, Some(&export), None);
            assert!(view.old_complete && view.old.iter().all(|row| row.grade.is_some()));
        }
        for changed in [
            old.replace("104.5%", "104.6%"),
            old.replace("178.8%", "178.8"),
            old.replace("+178.8%", "178.9%"),
            old.replace("Melee Damage", "Heat"),
            old.replace("Acri", "Other"),
            "Ether Daggers Acri\n+104.5% Critical Damage\n+oops Heat".into(),
        ] {
            let mut observed = candidate(changed.clone(), new.into(), false);
            cache.preserve_complete_cards(
                &mut observed,
                &image,
                [false, true, true],
                Some(&export),
                None,
                Some(&prior),
            );
            let recognize::riven::Screen::Comparison(cards) = observed else {
                unreachable!()
            };
            assert_eq!(cards.old, changed);
            assert!(!cards.old_complete);
        }
        let mut focused_without_rank = candidate(
            old.replace("Melee Damage", "Melee Damage1"),
            new.into(),
            true,
        );
        if let recognize::riven::Screen::Comparison(cards) = &mut focused_without_rank {
            cards.rank = None;
        }
        cache.preserve_complete_cards(
            &mut focused_without_rank,
            &image,
            [false, true, true],
            Some(&export),
            None,
            Some(&prior),
        );
        let recognize::riven::Screen::Comparison(cards) = focused_without_rank else {
            unreachable!()
        };
        assert_eq!(cards.rank, Some(8));
        assert_eq!(cards.old, old);

        let mut unfocused_without_rank = candidate(
            old.replace("Melee Damage", "Melee Damage1"),
            new.into(),
            true,
        );
        if let recognize::riven::Screen::Comparison(cards) = &mut unfocused_without_rank {
            cards.rank = None;
        }
        cache.preserve_complete_cards(
            &mut unfocused_without_rank,
            &image,
            [true, true, false],
            Some(&export),
            None,
            Some(&prior),
        );
        let recognize::riven::Screen::Comparison(cards) = unfocused_without_rank else {
            unreachable!()
        };
        assert_eq!(cards.rank, None);
        assert_eq!(cards.old, old);

        // An unchanged sibling cannot identify a roll with a missing row.
        let missing = "Ether Daggers Acri\n+104.5% Critical Damage";
        let mut observed = candidate(missing.into(), new.replace("135.8%", "135.9%"), false);
        cache.preserve_complete_cards(
            &mut observed,
            &image,
            [false, true, true],
            Some(&export),
            None,
            Some(&prior),
        );
        let recognize::riven::Screen::Comparison(cards) = observed else {
            unreachable!()
        };
        assert_eq!(cards.old, missing);
        assert!(!cards.old_complete);
    }
}
