//! The live pricing pass behind `RefreshPrices`; see the module docs of [`crate::collection`].
//!
//! One worker per lookup rather than one for the pass: a worker returns a single event, and the
//! core can only publish progress between names if it gets control between them. The backend paces
//! lookups against the process-wide budget, so the thread per name costs nothing that matters.

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::sync::Arc;

use warframe_acquisition::{PriceLookup, WarmOutcome};

use super::item_data;
use super::rows::live_lookup_names;
use super::{CollectionState, Event, InventoryBackend};
use crate::core::{self, Ctx};
use crate::intent::{IntentError, IntentId, Outcome};
use crate::model::BackendError;
use crate::worker::Capability;

/// How far through a live pricing pass the collection is: one statement for the whole pass,
/// whoever asked for it, because every request comes out of one rate-limited budget.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PricingProgress {
    pub done: usize,
    pub total: usize,
}

#[derive(Debug)]
pub(super) struct PricePass {
    id: u64,
    /// Every `RefreshPrices` joined to this pass.
    waiters: Vec<IntentId>,
    queue: VecDeque<String>,
    /// Every name the pass has been asked about, asked or not.
    requested: BTreeSet<String>,
    done: usize,
    stats: WarmOutcome,
    cancelled: bool,
}

impl PricePass {
    pub(super) fn progress(&self) -> PricingProgress {
        PricingProgress {
            done: self.done,
            total: self.requested.len(),
        }
    }
}

pub(super) fn start(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    id: IntentId,
    row_ids: &HashSet<&str>,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if backend.item_data().is_none() {
        return Outcome::Failed(IntentError::Backend(BackendError::Unavailable(
            "this backend has no market price source".into(),
        )));
    }
    let names = live_lookup_names(&state.priced, row_ids);
    if let Some(pass) = &mut state.pass {
        if pass.cancelled {
            return Outcome::Failed(IntentError::Backend(BackendError::Unavailable(
                "the previous price pass is still stopping".into(),
            )));
        }
        for name in names {
            if pass.requested.insert(name.clone()) {
                pass.queue.push_back(name);
            }
        }
        pass.waiters.push(id);
        state.publish(ctx);
        return Outcome::Accepted;
    }
    if names.is_empty() {
        return Outcome::Done;
    }
    state.items.passes += 1;
    state.pass = Some(PricePass {
        id: state.items.passes,
        waiters: vec![id],
        requested: names.iter().cloned().collect(),
        queue: names.into(),
        done: 0,
        stats: WarmOutcome::default(),
        cancelled: false,
    });
    match step(state, backend, ctx) {
        Ok(()) => {
            state.publish(ctx);
            Outcome::Accepted
        }
        Err(error) => {
            state.pass = None;
            Outcome::Failed(error)
        }
    }
}

/// Stops the pass after the lookup in flight.
pub(super) fn cancel(state: &mut CollectionState) {
    if let Some(pass) = &mut state.pass {
        pass.cancelled = true;
        pass.queue.clear();
    }
}

/// Starts the lookup of the next queued name.
fn step(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    ctx: &mut Ctx<'_>,
) -> Result<(), IntentError> {
    let Some(pass) = &mut state.pass else {
        return Ok(());
    };
    let Some(name) = pass.queue.pop_front() else {
        return Ok(());
    };
    let (pass_id, backend) = (pass.id, Arc::clone(backend));
    ctx.spawn(
        "price",
        Capability::Network,
        None,
        core::Event::Collection(Event::PricePanicked { pass: pass_id }),
        move |cancel| {
            let lookup = backend
                .item_data()
                .map_or(PriceLookup::Unavailable, |data| {
                    data.lookup_price(&name, cancel)
                });
            core::Event::Collection(Event::PriceChecked {
                pass: pass_id,
                name,
                lookup,
            })
        },
    )
}

pub(super) fn on_checked(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    pass_id: u64,
    name: &str,
    lookup: PriceLookup,
    ctx: &mut Ctx<'_>,
) {
    let Some(pass) = state.pass.as_mut().filter(|pass| pass.id == pass_id) else {
        return;
    };
    pass.done += 1;
    let table = state.items.prices.as_mut().map(Arc::make_mut);
    match lookup {
        PriceLookup::Priced(price) => {
            pass.stats.stored += 1;
            if let Some(table) = table {
                table.insert_checked(name, price);
            }
        }
        // "Nobody is selling this" is an answer; an unreachable endpoint is a reason to try
        // again, and recording it would blacklist an item over a router that rebooted.
        PriceLookup::NoSellers => {
            pass.stats.no_sellers += 1;
            if let Some(table) = table {
                table.mark_checked_unpriced(name);
            }
        }
        PriceLookup::Unavailable => pass.stats.unavailable += 1,
        PriceLookup::Oversize => pass.stats.oversize += 1,
    }
    state.price();
    let more = state
        .pass
        .as_ref()
        .is_some_and(|pass| !pass.queue.is_empty());
    if !more {
        finish(state, backend, None, ctx);
    } else if let Err(error) = step(state, backend, ctx) {
        finish(state, backend, Some(error), ctx);
    }
}

pub(super) fn on_panicked(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    pass_id: u64,
    ctx: &mut Ctx<'_>,
) {
    if state.pass.as_ref().is_some_and(|pass| pass.id == pass_id) {
        finish(state, backend, Some(IntentError::WorkerPanicked), ctx);
        state.items.pass_error = Some("The price worker failed unexpectedly".to_owned());
        item_data::update_health(
            state,
            backend.item_data().map_or(0, |data| data.now_unix()),
            ctx,
        );
    }
}

/// Saves what the pass priced, reports how it went and completes everything joined to it.
fn finish(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    error: Option<IntentError>,
    ctx: &mut Ctx<'_>,
) {
    let Some(pass) = state.pass.take() else {
        return;
    };
    if let (Some(table), Some(data)) = (state.items.prices.as_deref(), backend.item_data()) {
        state.items.prices_unsaved = data.save_prices(table).is_err();
    }
    state.items.pass_error = pass.stats.failure().map(str::to_owned);
    let now = backend.item_data().map_or(0, |data| data.now_unix());
    item_data::update_health(state, now, ctx);
    let outcome = match error {
        Some(error) => Outcome::Failed(error),
        None if pass.cancelled => Outcome::Failed(IntentError::Cancelled),
        None => Outcome::Done,
    };
    for waiter in pass.waiters {
        ctx.complete(waiter, outcome.clone());
    }
}
