//! Cycle card reads that keep row locks across frames: a card already accounted for is reread
//! only on its pending rows; any other card is block read once and its rows accounted for.

use super::super::cycle_fingerprint::CardInk;
use super::super::cycle_rows::{Ctx, Refresh, RowSession, RowSessions};
use super::*;

/// Read one calibrated slot, reusing its row session when the same card is still there.
pub(super) fn read_cycle_slot_rows(
    sessions: &mut RowSessions,
    engine: &mut dyn recognize::OcrEngine,
    image: &ImageView<'_>,
    slot: usize,
    export: Option<&RivenExport>,
    catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<recognize::riven::Current>, recognize::OcrError> {
    let ctx = Ctx {
        export,
        catalog: catalog.map(Arc::as_ref),
    };
    let ink = CardInk::measure(image, slot);
    if let Some(ink) = &ink
        && let Some(mut session) = sessions.take(slot, ink)
    {
        match session.refresh(image, engine, ctx, cancelled)? {
            Refresh::Card(card) => {
                sessions.put(session);
                return Ok(Some(card));
            }
            Refresh::Cancelled => return Ok(None),
            Refresh::Replace => {}
        }
    }
    let Some(observation) =
        recognize::riven::observe_slot_unless(engine, *image, Interface::Full, slot, cancelled)?
    else {
        return Ok(None);
    };
    Ok(read_repaired_slot(
        sessions,
        (image, observation),
        engine,
        (export, catalog),
        slot,
        cancelled,
    ))
}

/// Repair a block-read slot with the bounded evidence checks and account for its printed rows.
pub(super) fn read_repaired_slot(
    sessions: &mut RowSessions,
    read: (&ImageView<'_>, recognize::riven::SlotObservation),
    engine: &mut dyn recognize::OcrEngine,
    data: (
        Option<&RivenExport>,
        Option<&Arc<warframe_acquisition::CatalogIndex>>,
    ),
    slot: usize,
    cancelled: &impl Fn() -> bool,
) -> Option<recognize::riven::Current> {
    let (image, observation) = read;
    let (export, catalog) = data;
    let region = observation.region;
    let original = recognize::riven::Current {
        text: observation.output.text(),
        rank: observation.rank,
        complete: observation.complete,
    };
    let Some((mut card, output)) = crate::riven_chat_preview::repair_cycle_slot_output_unless(
        image,
        observation,
        engine,
        export,
        catalog.map(Arc::as_ref),
        slot,
        cancelled,
    ) else {
        return Some(original);
    };
    let ctx = Ctx {
        export,
        catalog: catalog.map(Arc::as_ref),
    };
    if let Some(ink) = CardInk::measure(image, slot)
        && let Ok(crop) = image.crop(region)
        && let Some(mut session) =
            RowSession::from_read(ink, slot, &crop, &output, card.complete, ctx)
    {
        let repaired = match session.repair_malformed_rows(engine, &crop, ctx, cancelled) {
            Ok(repaired) => repaired,
            Err(_) => {
                session.strict = false;
                false
            }
        };
        if cancelled() {
            return None;
        }
        if repaired {
            card.text = session.text();
        }
        card.complete = session.complete(ctx);
        sessions.put(session);
    }
    Some(card)
}

/// A lone selected card whose rows are already accounted for is reread on its pending rows only.
/// `Ok(None)` when no session proves the card, so the whole screen must be read.
pub(super) fn read_selected_from_rows(
    sessions: &mut RowSessions,
    engine: &mut dyn recognize::OcrEngine,
    image: &ImageView<'_>,
    export: Option<&RivenExport>,
    catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<Option<recognize::riven::Current>>, recognize::OcrError> {
    if !recognize::riven::selected_geometry(image, Interface::Full)
        || !CardInk::measure(image, 1).is_some_and(|ink| sessions.matches(1, &ink))
    {
        return Ok(None);
    }
    let card = read_cycle_slot_rows(sessions, engine, image, 1, export, catalog, cancelled)?;
    Ok(Some(card.filter(|card| {
        !riven::cycle::parse_stats(&card.text).is_empty()
    })))
}

impl RivenCache {
    /// Show every printed row of a partial card: locked rows with their real grade once the roll
    /// shape is proven, pending rows with their best text and no grade.
    pub(super) fn with_row_evidence(
        &self,
        image: &ImageView<'_>,
        view: &mut RivenView,
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
    ) {
        let Some(cached) = &self.current else {
            return;
        };
        if cached.identity != ComparisonIdentity::ConsistentOrUnknown {
            return;
        }
        let ctx = Ctx {
            export,
            catalog: catalog.map(Arc::as_ref),
        };
        let (slots, texts): (Vec<usize>, Vec<&String>) = match (&cached.screen, cached.occupied) {
            (recognize::riven::Screen::Current(card), _) => (vec![1], vec![&card.text]),
            (recognize::riven::Screen::Comparison(cards), [true, true, false]) => {
                (vec![0, 1], vec![&cards.old, &cards.new])
            }
            (recognize::riven::Screen::Comparison(cards), _) => {
                (vec![1, 2], vec![&cards.old, &cards.new])
            }
        };
        for (index, slot) in slots.into_iter().enumerate() {
            let (complete, rank) = if index == 0 {
                (view.old_complete, view.old_details.rank)
            } else {
                (view.new_complete, view.new_details.rank)
            };
            if complete {
                continue;
            }
            let Some(session) = self.row_sessions.get(slot) else {
                continue;
            };
            // The session must spell the very card the screen carries, rows and values alike.
            if !CardInk::measure(image, slot).is_some_and(|ink| session.ink.same_card(&ink))
                || riven::cycle::parse_stats(&session.text())
                    != riven::cycle::parse_stats(texts[index])
            {
                continue;
            }
            if let Some(rows) = session.rows_view(ctx, rank) {
                if index == 0 {
                    view.old = rows;
                } else {
                    view.new = rows;
                }
            }
        }
    }
}
