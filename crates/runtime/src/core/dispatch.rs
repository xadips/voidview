//! Intent and monitor observation dispatch on the core thread.

use std::sync::Arc;
use std::time::Instant;

use crate::access;
use crate::collection;
use crate::hub::SliceUpdate;
use crate::intent::{Intent, IntentError, IntentId, Outcome};
use crate::kiosk_poller;
use crate::market;
use crate::monitor;
use crate::overlay::{
    OverlayScanRequest, OverlayScanResult, OverlayScanStatus, RelicPickerCue, RivenChatCue,
    RivenCycleCue, WhisperCue,
};
use crate::reward_session;
use crate::rivens;
use crate::selling;
use crate::worker::Capability;
use crate::worldstate;

use super::{Core, Ctx, Observation, inventory_lost, market_holdings};

/// Advances the cycle cue's sequence and builds the update announcing it.
fn riven_cycle_cue(sequence: &mut u64, observed_at: Option<Instant>) -> SliceUpdate {
    *sequence = sequence.wrapping_add(1);
    SliceUpdate::RivenCycle(Arc::new(RivenCycleCue {
        sequence: *sequence,
        observed_at,
    }))
}

/// Advances the chat cue's sequence and builds the update announcing it.
fn riven_chat_cue(sequence: &mut u64, observed_at: Option<Instant>) -> SliceUpdate {
    *sequence = sequence.wrapping_add(1);
    SliceUpdate::RivenChat(Arc::new(RivenChatCue {
        sequence: *sequence,
        observed_at,
    }))
}

fn relic_picker_cue(
    sequence: &mut u64,
    cue: Option<runtime_api::LogStamp>,
    mission_era: Option<runtime_api::FissureEra>,
    spends: Arc<[runtime_api::RelicPickerSpend]>,
) -> SliceUpdate {
    *sequence = sequence.wrapping_add(1);
    SliceUpdate::RelicPicker(Arc::new(RelicPickerCue {
        sequence: *sequence,
        observed_at: cue.map(|at| at.observed_at.unwrap_or_else(Instant::now)),
        source: cue.map(|at| at.source).unwrap_or_default(),
        mission_era,
        spends,
    }))
}

fn record_trade(
    state: &mut crate::data::DataState,
    backend: &Arc<dyn crate::collection::InventoryBackend>,
    event: runtime_api::CompletedTrade,
    ctx: &mut Ctx<'_>,
) -> u64 {
    let at = event.at;
    if ctx.policy().acquire_inventory
        && matches!(
            crate::data::profile(state).mode,
            crate::data::ProfileMode::Unmanaged | crate::data::ProfileMode::Live
        )
    {
        let outcome = super::trade_history::normalize(event)
            .map(|trade| crate::data::record_trade(Arc::clone(backend), trade, None, ctx));
        if !matches!(outcome, Some(Outcome::Accepted)) {
            crate::data::report_write_failure(state, ctx);
        }
    }
    at
}

fn record_observed_relic(
    state: &mut crate::data::DataState,
    backend: &Arc<dyn crate::collection::InventoryBackend>,
    at: u64,
    uptime_ms: u64,
    ctx: &mut Ctx<'_>,
) {
    if ctx.policy().acquire_inventory
        && matches!(
            crate::data::profile(state).mode,
            crate::data::ProfileMode::Unmanaged | crate::data::ProfileMode::Live
        )
    {
        let opening = crate::data::RelicOpening {
            id: format!(
                "relic:{}:{}",
                at.saturating_sub(uptime_ms / 1000),
                uptime_ms
            ),
            at,
        };
        if !matches!(
            crate::data::record_relic(Arc::clone(backend), opening, ctx),
            Outcome::Accepted
        ) {
            crate::data::report_write_failure(state, ctx);
        }
    }
}

fn observe_relic_picker(
    sequence: &mut u64,
    event: runtime_api::RelicPickerEvent,
    at: runtime_api::LogStamp,
    ctx: &mut Ctx<'_>,
) {
    let (open, mission_era, spends) = match event {
        runtime_api::RelicPickerEvent::Opened => (true, None, Arc::default()),
        runtime_api::RelicPickerEvent::RoundOpened(era) => (true, Some(era), Arc::default()),
        runtime_api::RelicPickerEvent::RoundOpenedWithSpends { era, spends } => {
            (true, Some(era), spends)
        }
        runtime_api::RelicPickerEvent::Closed => (false, None, Arc::default()),
    };
    // Buffered EE.log can arrive seconds late. The screen still has to verify it.
    if ctx.policy().acquire_inventory && (!open || at.stale_ms <= 10_000) {
        ctx.publish(relic_picker_cue(
            sequence,
            open.then_some(at),
            mission_era,
            spends,
        ));
    }
}

impl Core {
    pub(super) fn invalidate_overlay_scans(&mut self) {
        self.invalidate_riven_scans();
        self.invalidate_relic_picker();
    }

    fn invalidate_riven_scans(&mut self) {
        self.invalidate_screen_scan();
        let chat = riven_chat_cue(&mut self.riven_chat_sequence, None);
        let cycle = riven_cycle_cue(&mut self.riven_cycle_sequence, None);
        self.hub.publish([chat, cycle]);
    }

    fn invalidate_relic_picker(&mut self) {
        let picker = relic_picker_cue(&mut self.relic_picker_sequence, None, None, Arc::default());
        self.hub.publish([picker]);
    }

    fn invalidate_screen_scan(&mut self) {
        self.overlay_scan_sequence = self.overlay_scan_sequence.wrapping_add(1);
        self.hub.publish([
            SliceUpdate::OverlayScan(Arc::new(OverlayScanRequest {
                sequence: self.overlay_scan_sequence,
                generation: self.overlay_generation,
                requested_at: None,
            })),
            SliceUpdate::OverlayScanStatus(Arc::new(OverlayScanResult {
                sequence: self.overlay_scan_sequence,
                generation: self.overlay_generation,
                status: OverlayScanStatus::Idle,
            })),
        ]);
    }

    fn scan_screen(&mut self) -> crate::Outcome {
        use crate::intent::{IntentError, Outcome};
        if !self.access.policy().capture_screen {
            return Outcome::Failed(IntentError::Denied("screen capture is disabled"));
        }
        let preferences = self.hub.snapshot().slices.setup.preferences;
        if !preferences.riven_overlay && !preferences.relic_overlay && !preferences.kiosk_overlay {
            return Outcome::Failed(IntentError::Denied("all overlays are disabled"));
        }
        if !self.overlay_ready || self.workers.count(Capability::Overlay) == 0 {
            return Outcome::Failed(IntentError::Backend(crate::BackendError::Refused(
                "overlay is not ready",
            )));
        }
        self.overlay_scan_sequence = self.overlay_scan_sequence.wrapping_add(1);
        self.hub
            .publish([SliceUpdate::OverlayScan(Arc::new(OverlayScanRequest {
                sequence: self.overlay_scan_sequence,
                generation: self.overlay_generation,
                requested_at: Some(Instant::now()),
            }))]);
        Outcome::Done
    }

    fn overlay_intent(&mut self, id: IntentId, overlay: crate::OverlayIntent) {
        let outcome = if overlay == crate::OverlayIntent::ScanScreen {
            self.scan_screen()
        } else {
            self.start_overlay(
                Some(id),
                matches!(overlay, crate::OverlayIntent::PreviewReward),
            )
        };
        self.outcomes.push((id, outcome));
    }

    fn invalidate_for_intent(&mut self, intent: &Intent) {
        match intent {
            Intent::Access(access::AccessIntent::SetAccessMode(_)) => {
                self.invalidate_overlay_scans();
            }
            Intent::Access(access::AccessIntent::SetRivenOverlay(false)) => {
                self.invalidate_riven_scans();
            }
            Intent::Access(access::AccessIntent::SetRelicOverlay(false)) => {
                self.invalidate_relic_picker();
                self.invalidate_screen_scan();
            }
            Intent::Access(access::AccessIntent::SetKioskOverlay(false)) => {
                self.invalidate_screen_scan();
            }
            _ => {}
        }
    }

    pub(super) fn intent(&mut self, id: IntentId, intent: Intent, resumed: bool) {
        let intent = match intent {
            Intent::ScopedMarket {
                profile_generation,
                account_generation,
                action,
            } => {
                if profile_generation != crate::data::profile(&self.data).generation
                    || !self
                        .market
                        .credential_generation_matches(account_generation)
                {
                    self.outcomes
                        .push((id, Outcome::Failed(IntentError::Cancelled)));
                    return;
                }
                Intent::Market(action)
            }
            intent => intent,
        };
        if let Intent::Overlay(overlay) = intent {
            self.overlay_intent(id, overlay);
            return;
        }
        if self.profile_intent(id, &intent) {
            return;
        }
        let profile_refresh = matches!(
            &intent,
            Intent::Collection(collection::CollectionIntent::RefreshInventory)
        ) && self.profile_root.is_some();
        if profile_refresh && self.collection.inventory_running() {
            self.outcomes.push((
                id,
                Outcome::Failed(IntentError::Denied("an inventory read is already running")),
            ));
            return;
        }
        if profile_refresh
            && !(crate::data::profile(&self.data).mode == crate::data::ProfileMode::Saved
                && !self.health.game_running)
        {
            self.profile_refresh_boundary();
        }
        self.invalidate_for_intent(&intent);
        let before = self.access.policy();
        let is_market = matches!(&intent, Intent::Market(_));
        let retirement_revision = self.market.retirement_revision();
        let waits_for_retirement = matches!(
            &intent,
            Intent::Market(market::MarketIntent::SignOut)
                | Intent::Market(market::MarketIntent::SetPresence {
                    status: None,
                    auto: false
                })
        );
        if is_market {
            market::retry_retirement(&mut self.market);
        }
        let outcome_start = self.outcomes.len();
        let outcome = self.dispatch_action(id, intent, before);
        if profile_refresh
            && matches!(outcome, Outcome::Failed(_))
            && crate::data::profile(&self.data).mode != crate::data::ProfileMode::Saved
        {
            self.profile_boundary(crate::data::ProfileMode::Waiting);
        }
        if is_market {
            self.rescan_changed_stock();
        }
        self.apply_policy_change(before);
        if !resumed || outcome != Outcome::Accepted {
            self.outcomes.push((id, outcome));
        }
        if is_market {
            self.finish_market(
                outcome_start,
                Some(id),
                retirement_revision,
                waits_for_retirement,
                false,
            );
        }
    }

    fn dispatch_action(
        &mut self,
        id: IntentId,
        intent: Intent,
        before: crate::AccessPolicy,
    ) -> Outcome {
        if let Intent::Data(i) = intent {
            return self.data_action(id, i);
        }
        let mut backends = self.backends.clone();
        if matches!(
            &intent,
            Intent::Collection(collection::CollectionIntent::RefreshInventory)
        ) && crate::data::profile(&self.data).mode == crate::data::ProfileMode::Saved
            && let Some(root) = &self.profile_root
        {
            backends.inventory = root.clone();
        }
        let mut ctx = ctx!(self);
        match intent {
            Intent::Access(i) => {
                let recheck = matches!(i, access::AccessIntent::RecheckMemoryAccess);
                let retry_cleanup = self.access.suspended()
                    && !self.access.policy().allows(Capability::Capture)
                    && matches!(
                        i,
                        access::AccessIntent::SetAccessMode(_)
                            | access::AccessIntent::SetMasteryMarks(_)
                            | access::AccessIntent::SetRivenOverlay(_)
                            | access::AccessIntent::SetKioskOverlay(_)
                            | access::AccessIntent::SetRelicOverlay(_)
                            | access::AccessIntent::SetWhisperNotifications(_)
                            | access::AccessIntent::SetTradeSalePrompts(_)
                    );
                let dropping_capture = matches!(&i, access::AccessIntent::SetAccessMode(mode)
                    if *mode < self.access.mode() && (!mode.policy().allows(Capability::Capture) || backends.access.portal_capture_status().is_some()));
                let cleanup =
                    if !self.access.transition_pending() && (retry_cleanup || dropping_capture) {
                        kiosk_poller::retirement_backend(&self.kiosk_poller)
                    } else {
                        None
                    };
                let outcome = access::handle(
                    &mut self.access,
                    &backends.access,
                    id,
                    i,
                    cleanup.clone(),
                    &mut ctx,
                );
                if cleanup.is_some() && self.access.transition_pending() {
                    kiosk_poller::prepare_retirement(&mut self.kiosk_poller, &mut ctx);
                }
                if recheck && self.access.memory_denied() && before.acquire_inventory {
                    inventory_lost(&mut self.selling, &mut self.collection);
                }
                outcome
            }
            Intent::Collection(i) => {
                let refresh_data = matches!(i, collection::CollectionIntent::RefreshItemData);
                let outcome =
                    collection::handle(&mut self.collection, &backends.inventory, id, i, &mut ctx);
                if refresh_data {
                    rivens::on_refresh_item_data(&mut self.rivens, &backends.inventory, &mut ctx);
                }
                outcome
            }
            Intent::Rivens(i) => {
                rivens::handle(&mut self.rivens, &backends.inventory, id, i, &mut ctx)
            }
            Intent::Selling(i) => selling::handle(
                &mut self.selling,
                &self.market,
                &backends.market,
                id,
                i,
                &mut ctx,
            ),
            Intent::Market(i) => {
                let mut holdings = market_holdings(&self.collection, &self.selling);
                if self.profile_root.is_some()
                    && crate::data::profile(&self.data).mode != crate::data::ProfileMode::Live
                {
                    holdings.verified = false;
                }
                market::handle(
                    &mut self.market,
                    &backends.market,
                    holdings,
                    (
                        &selling::public_books(&self.selling),
                        selling::set_details(&self.selling),
                    ),
                    id,
                    i,
                    &mut ctx,
                )
            }
            Intent::Worldstate(i) => {
                worldstate::handle(&mut self.worldstate, &backends.worldstate, id, i, &mut ctx)
            }
            Intent::ScopedMarket { .. } => unreachable!("handled above"),
            Intent::Overlay(_) => unreachable!("handled above"),
            Intent::Data(_) => unreachable!("handled above"),
            Intent::CollectReport => Outcome::Failed(IntentError::NotImplemented {}),
        }
    }

    fn data_action(&mut self, id: IntentId, i: crate::data::DataIntent) -> Outcome {
        let backends = self.backends.clone();
        let mut ctx = ctx!(self);

        let status = crate::data::profile(&self.data).clone();
        let action = match i {
            crate::data::DataIntent::Scoped { generation, action }
                if generation == status.generation =>
            {
                Some(*action)
            }
            other if status.mode == crate::data::ProfileMode::Unmanaged => Some(other),
            _ => None,
        };
        match action {
            Some(action)
                if status.mode == crate::data::ProfileMode::Unmanaged
                    || status.mode == crate::data::ProfileMode::Live
                    || (status.mode == crate::data::ProfileMode::Saved
                        && matches!(
                            action,
                            crate::data::DataIntent::Refresh
                                | crate::data::DataIntent::ExportHistory { .. }
                        )) =>
            {
                crate::data::handle(
                    &mut self.data,
                    backends.inventory.clone(),
                    id,
                    action,
                    &mut ctx,
                )
            }
            _ => Outcome::Failed(IntentError::Denied("account profile is not available")),
        }
    }

    pub(super) fn finish_market(
        &mut self,
        start: usize,
        intent: Option<IntentId>,
        revision: u64,
        explicit: bool,
        is_write: bool,
    ) {
        let mut ctx = ctx!(self);
        market::retire_presence(&mut self.market, &mut ctx);
        self.market
            .wait_for_retirement(intent, revision, explicit, is_write);
        market::hold_outcomes(
            &mut self.market,
            &mut self.outcomes,
            start,
            &self.hub.active_intents(),
        );
    }

    /// Reads the inventory again once the market reports that the snapshot no longer matches
    /// what is held.
    pub(super) fn rescan_changed_stock(&mut self) {
        if !self.market.take_stock_changed()
            || !self.health.game_running
            || !matches!(
                crate::data::profile(&self.data).mode,
                crate::data::ProfileMode::Unmanaged | crate::data::ProfileMode::Live
            )
        {
            return;
        }
        let backends = self.backends.clone();
        let mut ctx = ctx!(self);
        if ctx.policy().acquire_inventory {
            selling::on_game_lost(&mut self.selling);
            collection::on_stock_changed(&mut self.collection, &backends.inventory, &mut ctx);
        }
    }

    pub(super) fn observation(&mut self, generation: u64, observation: Observation) {
        if !self.access.monitor_is_live(generation) {
            return;
        }
        let initial_stopped = self.profile_root.is_some()
            && crate::data::profile(&self.data).mode != crate::data::ProfileMode::Live
            && !self.health.game_presence_observed
            && matches!(observation, Observation::GameProcess { running: false });
        self.profile_observation(&observation);
        if matches!(observation, Observation::AccountLogout) {
            inventory_lost(&mut self.selling, &mut self.collection);
            let mut ctx = ctx!(self);
            self.collection.on_game_lost(&mut ctx);
        }
        let duplicate_trade = if let Observation::TradeCompleted(event) = &observation {
            let duplicate = self.trade_sales_seen.contains(&(event.at, event.uptime_ms));
            self.observe_trade_sale(event);
            duplicate
        } else {
            false
        };
        if matches!(
            observation,
            Observation::AccountLogin
                | Observation::AccountLogout
                | Observation::GameProcess { running: false }
                | Observation::GameReplaced
        ) {
            self.trade_sales_seen.clear();
        }
        if matches!(
            &observation,
            Observation::GameProcess { running: false } | Observation::GameReplaced
        ) {
            self.invalidate_overlay_scans();
        }
        let stopped = matches!(observation, Observation::GameProcess { running: false });
        self.handle_observation(observation, initial_stopped, duplicate_trade);
        if stopped {
            self.restore_latest_profile();
        }
    }

    pub(super) fn poll_trade_batch(&mut self) -> bool {
        let backend = self.backends.inventory.clone();
        let mut ctx = ctx!(self);
        collection::poll_trade_batch(&mut self.collection, &backend, Instant::now(), &mut ctx)
    }

    fn handle_observation(
        &mut self,
        observation: Observation,
        initial_stopped: bool,
        duplicate_trade: bool,
    ) {
        let backends = self.backends.clone();
        let mut ctx = ctx!(self);
        match observation {
            Observation::AccountLogin => {
                collection::on_inventory_synced(
                    &mut self.collection,
                    &backends.inventory,
                    &mut ctx,
                );
            }
            Observation::AccountLogout | Observation::InventoryVerificationRequired => {}
            Observation::GameProcess { running } => {
                if !running && !initial_stopped {
                    inventory_lost(&mut self.selling, &mut self.collection);
                    self.collection.on_game_lost(&mut ctx);
                }
                access::on_game_process(&mut self.access, &backends.access, running, &mut ctx);
                if running && self.access.memory_denied() && ctx.policy().acquire_inventory {
                    inventory_lost(&mut self.selling, &mut self.collection);
                }
                ctx.update_health(|h| collection::on_game_process(h, running));
            }
            Observation::GameReplaced => {
                inventory_lost(&mut self.selling, &mut self.collection);
                self.collection.on_game_lost(&mut ctx);
                access::on_game_process(&mut self.access, &backends.access, true, &mut ctx);
            }
            Observation::TradeCompleted(event) => {
                let at = record_trade(&mut self.data, &backends.inventory, event, &mut ctx);
                if !duplicate_trade
                    && matches!(
                        crate::data::profile(&self.data).mode,
                        crate::data::ProfileMode::Unmanaged | crate::data::ProfileMode::Live
                    )
                    && collection::on_trade_completed(
                        &mut self.collection,
                        &backends.inventory,
                        at,
                        &mut ctx,
                    )
                {
                    selling::on_game_lost(&mut self.selling);
                }
            }
            Observation::RelicOpened { at, uptime_ms } => {
                record_observed_relic(&mut self.data, &backends.inventory, at, uptime_ms, &mut ctx);
            }
            Observation::InventorySynced => {
                if ctx.policy().acquire_inventory {
                    selling::on_game_lost(&mut self.selling);
                }
                collection::on_inventory_synced(
                    &mut self.collection,
                    &backends.inventory,
                    &mut ctx,
                );
            }
            Observation::LogMonitor(report) => {
                ctx.update_health(|h| monitor::on_log_monitor(h, report));
            }
            Observation::RewardScreen { event, at } => {
                reward_session::on_log(
                    &mut self.reward_session,
                    &backends.reward_session,
                    event,
                    at,
                    self.collection.relic_index(),
                    &mut ctx,
                );
            }
            Observation::RelicPicker { event, at } => {
                observe_relic_picker(&mut self.relic_picker_sequence, event, at, &mut ctx);
            }
            Observation::RivenCycle { at } => {
                if ctx.policy().allows(Capability::Capture) && at.stale_ms <= 5_000 {
                    ctx.publish(riven_cycle_cue(
                        &mut self.riven_cycle_sequence,
                        Some(at.observed_at.unwrap_or_else(Instant::now)),
                    ));
                }
            }
            Observation::RivenChatPreview { open, at } => {
                if ctx.policy().allows(Capability::Capture) && at.stale_ms <= 2_000 {
                    ctx.publish(riven_chat_cue(
                        &mut self.riven_chat_sequence,
                        open.then(|| at.observed_at.unwrap_or_else(Instant::now)),
                    ));
                }
            }
            Observation::WhisperTab { at } => {
                let observed_at = at.observed_at.unwrap_or_else(Instant::now);
                let event_at =
                    observed_at.checked_sub(std::time::Duration::from_millis(at.stale_ms));
                if ctx.policy().allows(Capability::EeLog)
                    && self.access.slice().preferences.whisper_notifications
                    && !self.access.transition_pending()
                    && at.stale_ms <= 60_000
                    && event_at
                        .zip(self.whisper_enabled_since)
                        .is_some_and(|(event, enabled)| event >= enabled)
                {
                    self.whisper_sequence = self.whisper_sequence.wrapping_add(1);
                    ctx.publish(SliceUpdate::Whisper(Arc::new(WhisperCue {
                        sequence: self.whisper_sequence,
                        observed_at: Some(observed_at),
                    })));
                }
            }
            Observation::Kiosk { event, at } => {
                kiosk_poller::on_log(
                    &mut self.kiosk_poller,
                    &backends.kiosk_poller,
                    event,
                    at,
                    self.collection.relic_index(),
                    self.collection.relic_index_failed(),
                    &mut ctx,
                );
            }
        }
    }
}
