//! Worker event routing and overlay worker lifecycle on the core thread.

use std::sync::Arc;

use crate::access;
use crate::collection;
use crate::intent::{IntentError, IntentId, Outcome};
use crate::kiosk_poller;
use crate::market;
use crate::model::BackendError;
use crate::overlay::OverlayFeed;
use crate::reward_session;
use crate::rivens;
use crate::selling;
use crate::worker::{Capability, WorkerId};
use crate::worldstate;

use super::{Command, Core, Ctx, Event, inventory_lost};

fn on_collection_event(
    collection_state: &mut collection::CollectionState,
    selling_state: &mut selling::SellingState,
    kiosk_state: &mut kiosk_poller::KioskPollerState,
    data_state: &mut crate::data::DataState,
    backends: &super::Backends,
    e: collection::Event,
    ctx: &mut Ctx<'_>,
) {
    let data_changed = matches!(&e, collection::Event::SavedInventoryWritten(true));
    if let collection::Event::InventoryRefreshed {
        result, generation, ..
    } = &e
        && collection_state.inventory_generation_is_current(*generation)
    {
        selling::on_inventory_result(selling_state, result.is_ok());
    }
    if let collection::Event::InventoryPanicked { generation, .. } = &e
        && collection_state.inventory_generation_is_current(*generation)
    {
        selling::on_inventory_result(selling_state, false);
    }
    collection::on_event(collection_state, &backends.inventory, e, ctx);
    if data_changed && ctx.policy().acquire_inventory {
        let _ = crate::data::refresh(data_state, backends.inventory.clone(), None, ctx);
    }
    kiosk_poller::on_catalogue(
        kiosk_state,
        &backends.kiosk_poller,
        collection_state.relic_index(),
        collection_state.relic_index_failed(),
        ctx,
    );
}

impl Core {
    pub(super) fn start_overlay(&mut self, intent: Option<IntentId>, preview: bool) -> Outcome {
        if !self.access.policy().allows(Capability::Overlay) {
            return Outcome::Failed(IntentError::Denied(
                "the current access mode prohibits overlays",
            ));
        }
        if self.access.transition_pending() || self.access.suspended() {
            return Outcome::Failed(IntentError::Backend(BackendError::Refused(
                "overlay is unavailable during an access transition",
            )));
        }
        let Some(backend) = self.overlay.clone() else {
            return Outcome::Failed(IntentError::Backend(BackendError::Refused(
                "overlay is unavailable",
            )));
        };
        if preview {
            backend.preview_reward();
        }
        if self.workers.count(Capability::Overlay) > 0 {
            if self.overlay_ready {
                return Outcome::Done;
            }
            if let Some(id) = intent {
                self.overlay_pending.push(id);
            }
            return Outcome::Accepted;
        }
        self.overlay_generation = self.overlay_generation.wrapping_add(1);
        self.invalidate_overlay_scans();
        let generation = self.overlay_generation;
        let feed = OverlayFeed {
            hub: Arc::clone(&self.hub),
            generation,
        };
        let sender = self.commands.clone();
        let failure_observer = Arc::clone(&backend);
        let mut ctx = ctx!(self);
        let started = ctx.spawn(
            "overlay",
            Capability::Overlay,
            None,
            Event::Overlay {
                generation,
                result: Err(BackendError::Refused("overlay worker failed")),
            },
            move |cancel| {
                let ready = Box::new(move |result| {
                    let _ = sender.send(Command::OverlayReady(generation, result));
                });
                let result = backend.run(feed, cancel, ready);
                Event::Overlay { generation, result }
            },
        );
        match started {
            Ok(()) => {
                if let Some(id) = intent {
                    self.overlay_pending.push(id);
                }
                Outcome::Accepted
            }
            Err(error) => {
                failure_observer.startup_failed();
                Outcome::Failed(error)
            }
        }
    }

    pub(super) fn overlay_ready(&mut self, generation: u64, result: Result<(), BackendError>) {
        if generation != self.overlay_generation || !self.access.policy().show_overlays {
            return;
        }
        self.overlay_ready = result.is_ok();
        let outcome = match result {
            Ok(()) => Outcome::Done,
            Err(error) => Outcome::Failed(IntentError::Backend(error)),
        };
        for id in self.overlay_pending.drain(..) {
            self.outcomes.push((id, outcome.clone()));
        }
    }

    pub(super) fn worker(&mut self, id: WorkerId, result: Result<Event, Event>) {
        let Some((retired, intent)) = self.workers.finished(id) else {
            return;
        };
        if retired {
            self.finish_retired_worker(&result, intent);
            return;
        }
        let (event, panicked) = match result {
            Ok(event) => (event, false),
            Err(event) => (event, true),
        };
        if matches!(&event, Event::Overlay { generation, .. } if *generation == self.overlay_generation)
        {
            self.invalidate_overlay_scans();
        }
        let is_market = matches!(&event, Event::Market(_));
        let retirement_revision = self.market.retirement_revision();
        let waits_for_retirement =
            matches!(&event, Event::Market(event) if market::event_waits_for_retirement(event));
        let is_write = matches!(&event, Event::Market(event) if market::event_is_write(event));
        let outcome_start = self.outcomes.len();
        let mut ctx = ctx!(self);
        let mut apply_policy = false;
        match event {
            Event::Access(e) => {
                if let access::Event::SetupFinished {
                    cleanup_attempted: true,
                    cleanup_failed,
                    ..
                } = &e
                {
                    kiosk_poller::finish_retirement(&mut self.kiosk_poller, *cleanup_failed);
                }
                if let access::Event::MonitorExited { generation, .. } = &e
                    && self.access.monitor_is_live(*generation)
                {
                    inventory_lost(&mut self.selling, &mut self.collection);
                    self.collection.on_game_lost(&mut ctx);
                }
                let was_enabled = self.access.slice().preferences.whisper_notifications;
                apply_policy = access::on_event(&mut self.access, e, &mut ctx);
                let enabled = self.access.slice().preferences.whisper_notifications;
                if enabled != was_enabled {
                    self.whisper_enabled_since = enabled.then(std::time::Instant::now);
                }
            }
            Event::Data(e) => {
                crate::data::on_event(&mut self.data, self.backends.inventory.clone(), e, &mut ctx)
            }
            Event::Collection(e) => on_collection_event(
                &mut self.collection,
                &mut self.selling,
                &mut self.kiosk_poller,
                &mut self.data,
                &self.backends,
                e,
                &mut ctx,
            ),
            Event::KioskPoller(e) => kiosk_poller::on_event(
                &mut self.kiosk_poller,
                &self.backends.kiosk_poller,
                e,
                &mut ctx,
            ),
            Event::Market(e) => market::on_event(&mut self.market, e, &mut ctx),
            Event::Overlay { generation, result } => {
                if generation == self.overlay_generation {
                    self.overlay_ready = false;
                    let error = result
                        .err()
                        .map(IntentError::Backend)
                        .unwrap_or(IntentError::WorkerPanicked);
                    for id in self.overlay_pending.drain(..) {
                        self.outcomes.push((id, Outcome::Failed(error.clone())));
                    }
                }
            }
            Event::Selling(e) => selling::on_event(&mut self.selling, e, &mut ctx),
            Event::RewardSession(e) => reward_session::on_event(
                &mut self.reward_session,
                &self.backends.reward_session,
                e,
                &mut ctx,
            ),
            Event::Rivens(e) => {
                rivens::on_event(&mut self.rivens, &self.backends.inventory, e, &mut ctx);
            }
            Event::Worldstate(e) => worldstate::on_event(&mut self.worldstate, e, &mut ctx),
            Event::Arbitrations(_) => {}
        }
        if apply_policy {
            self.apply_policy();
        }
        if panicked
            && let Some(intent) = intent
            && !self.outcomes.iter().any(|(id, _)| *id == intent)
        {
            self.outcomes
                .push((intent, Outcome::Failed(IntentError::WorkerPanicked)));
        }
        if is_market {
            self.rescan_changed_stock();
            self.finish_market(
                outcome_start,
                intent,
                retirement_revision,
                waits_for_retirement,
                is_write,
            );
        }
    }

    fn finish_retired_worker(&mut self, result: &Result<Event, Event>, intent: Option<IntentId>) {
        if matches!(
            result,
            Ok(Event::Selling(selling::Event::MasteryPrices(_)))
                | Err(Event::Selling(selling::Event::MasteryPrices(_)))
        ) {
            selling::mastery_quotes_retired(&mut self.selling);
        }
        if matches!(
            result,
            Ok(Event::Selling(selling::Event::History(_)))
                | Err(Event::Selling(selling::Event::History(_)))
        ) {
            selling::history_retired(&mut self.selling);
        }
        if let Some(intent) = intent {
            self.outcomes
                .push((intent, Outcome::Failed(IntentError::Cancelled)));
        }
    }
}
