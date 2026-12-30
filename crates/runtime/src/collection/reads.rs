//! Inventory reads and collection intent handling.
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::{
    AccessPolicy, AcquisitionStageHealth, Arc, BackendError, BackendHealth, CancelToken,
    Capability, CatalogLoadSource, CatalogRead, CollectionIntent, CollectionState, Ctx, Event,
    HashSet, HealthSlice, HealthState, IntentError, IntentId, InventoryBackend, InventoryRead,
    MasteryFacts, Outcome, RefreshState, SnapshotMeta, core, fake_session, item_data, pricing,
};

pub(crate) fn handle(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    id: IntentId,
    intent: CollectionIntent,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    match intent {
        CollectionIntent::RefreshInventory => {
            match start_inventory_read(state, backend, Some(id), Duration::ZERO, ctx) {
                Ok(()) => Outcome::Accepted,
                Err(error) => Outcome::Failed(error),
            }
        }
        CollectionIntent::SetQuery(query) => {
            state.set_query(query);
            state.publish_refreshed(ctx);
            Outcome::Done
        }
        CollectionIntent::RefreshPrices { row_ids } => {
            let row_ids: HashSet<&str> = row_ids.iter().map(String::as_str).collect();
            pricing::start(state, backend, id, &row_ids, ctx)
        }
        CollectionIntent::CancelPrices => {
            pricing::cancel(state);
            Outcome::Done
        }
        CollectionIntent::RefreshItemData => {
            let outcome = item_data::request(state, backend, id, ctx);
            state.publish(ctx);
            outcome
        }
        CollectionIntent::LoadFakeSession => fake_session::load(state, ctx),
    }
}

pub(super) const STOCK_SETTLE: Duration = Duration::from_secs(2);

const TRADE_BATCH_DELAY: Duration = Duration::from_secs(300);
const TRADE_BATCH_SIZE: u8 = 3;

#[derive(Debug, Default)]
pub(super) struct TradeBatch {
    count: u8,
    deadline: Option<Instant>,
}

impl TradeBatch {
    fn add(&mut self, now: Instant) -> bool {
        self.count = self.count.saturating_add(1);
        self.deadline = Some(now + TRADE_BATCH_DELAY);
        self.count >= TRADE_BATCH_SIZE
    }

    fn due(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline)
    }

    pub(super) fn clear(&mut self) {
        self.count = 0;
        self.deadline = None;
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Coordinates requests that arrive before a delayed inventory read starts.
#[derive(Debug)]
pub(super) struct Settle(Mutex<Option<Instant>>);

impl Settle {
    fn new(delay: Duration) -> Self {
        Self(Mutex::new(Some(Instant::now() + delay)))
    }

    pub(super) fn defer_if_waiting(&self, delay: Duration) -> bool {
        let mut deadline = self.0.lock().unwrap_or_else(|error| error.into_inner());
        let Some(current) = deadline.as_mut() else {
            return false;
        };
        *current = (*current).max(Instant::now() + delay);
        true
    }

    fn wait(&self, cancel: &CancelToken) -> bool {
        loop {
            let remaining = {
                let mut deadline = self.0.lock().unwrap_or_else(|error| error.into_inner());
                let Some(at) = *deadline else {
                    return false;
                };
                let remaining = at.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    *deadline = None;
                    return !cancel.is_cancelled();
                }
                remaining
            };
            if !cancel.sleep(remaining) {
                return false;
            }
        }
    }
}

fn start_inventory_read(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    intent: Option<IntentId>,
    delay: Duration,
    ctx: &mut Ctx<'_>,
) -> Result<(), IntentError> {
    if !ctx.policy().acquire_inventory {
        return Err(IntentError::Denied("inventory reads need Full access"));
    }
    if state.inventory == RefreshState::Running {
        return Err(IntentError::Denied("an inventory read is already running"));
    }
    let settle = (!delay.is_zero()).then(|| Arc::new(Settle::new(delay)));
    let worker_settle = settle.clone();
    let backend = Arc::clone(backend);
    let generation = state.inventory_generation;
    let commands = ctx.command_sender();
    ctx.spawn(
        "inventory",
        Capability::ProcessMemory,
        intent,
        core::Event::Collection(Event::InventoryPanicked { intent, generation }),
        move |c| {
            let event = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if worker_settle.as_ref().is_some_and(|settle| !settle.wait(c)) {
                    return Err(BackendError::Cancelled);
                }
                backend.acquire_inventory_tracked(c, &|observation| {
                    let _ = commands.send(core::Command::CatalogObservation(observation));
                })
            })) {
                Ok(result) => Event::InventoryRefreshed {
                    intent,
                    generation,
                    result: Box::new(result),
                },
                Err(_) => Event::InventoryPanicked { intent, generation },
            };
            core::Event::Collection(event)
        },
    )?;
    state.trade_batch.clear();
    state.batch_read = false;
    state.inventory = RefreshState::Running;
    state.settle = settle;
    state.reading_generation = Some(generation);
    state.publish(ctx);
    Ok(())
}

/// The game logged a complete inventory sync. In Full mode this reads the inventory again, unless
/// a read is already running; outside Full mode it does nothing.
pub(crate) fn on_inventory_synced(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    ctx: &mut Ctx<'_>,
) {
    read_again(state, backend, Duration::ZERO, ctx);
}

/// A trade completed or an edit needs newer held counts. Order times
/// have whole seconds, and a snapshot must be newer than the order it verifies, so the read
/// starts a moment later.
pub(crate) fn on_stock_changed(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    ctx: &mut Ctx<'_>,
) {
    read_again(state, backend, STOCK_SETTLE, ctx);
}

/// Keep the last snapshot for display and batch refreshes after completed trades.
pub(crate) fn on_trade_completed(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    at: u64,
    ctx: &mut Ctx<'_>,
) -> bool {
    if !ctx.policy().acquire_inventory {
        return false;
    }
    let ready = state.trade_batch.add(Instant::now());
    if state.absorb_pending_stock_change(ctx) {
        state.trade_batch.clear();
        state.batch_read = true;
        return true;
    }
    state.mark_trade_stale(false, ctx);
    if ready {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|duration| duration.as_secs());
        read_again(state, backend, trade_settle(at, now), ctx);
        state.batch_read = state.inventory_running();
    }
    true
}

/// Start the trailing read once five minutes have elapsed since the last trade.
pub(crate) fn poll_trade_batch(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    now: Instant,
    ctx: &mut Ctx<'_>,
) -> bool {
    if !state.trade_batch.due(now) || !ctx.policy().acquire_inventory {
        return false;
    }
    read_again(state, backend, Duration::ZERO, ctx);
    state.batch_read = state.inventory_running();
    true
}

fn trade_settle(at: u64, now: Option<u64>) -> Duration {
    // Whole-second event timestamps can be almost a second earlier than the actual event.
    if at != 0
        && now.is_some_and(|now| {
            now.checked_sub(at)
                .is_some_and(|age| age > STOCK_SETTLE.as_secs())
        })
    {
        Duration::ZERO
    } else {
        STOCK_SETTLE
    }
}

fn read_again(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    delay: Duration,
    ctx: &mut Ctx<'_>,
) {
    if !ctx.policy().acquire_inventory {
        return;
    }
    if state.inventory == RefreshState::Running {
        if state.reading_generation == Some(state.inventory_generation)
            && state
                .settle
                .as_ref()
                .is_some_and(|settle| settle.defer_if_waiting(delay))
        {
            state.trade_batch.clear();
            return;
        }
        if state.reading_generation == Some(state.inventory_generation) {
            state.invalidate_inventory_reads();
        }
        state.sync_after_stale_read = true;
        state.trade_batch.clear();
        return;
    }
    if let Err(error) = start_inventory_read(state, backend, None, delay, ctx) {
        tracing::warn!(%error, "automatic inventory read did not start");
    }
}

/// Called once, after the access policy is known. Announces the policy to the collection and
/// starts reading the item-data caches off the core thread.
pub(crate) fn on_start(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    ctx: &mut Ctx<'_>,
) {
    state.policy = Some(ctx.policy());
    if !backend.manages_profiles() || backend.profile_id().is_some() {
        load_saved_rivens(state, backend, ctx);
        load_saved_facts(state, backend, ctx);
    }
    item_data::load_caches(state, backend, ctx);
    state.publish(ctx);
}

pub(crate) fn publish_profile(state: &mut CollectionState, ctx: &mut Ctx<'_>) {
    state.publish(ctx);
}

/// Load account-scoped evidence after binding without reloading public datasets.
pub(crate) fn on_profile(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    ctx: &mut Ctx<'_>,
) {
    load_saved_rivens(state, backend, ctx);
    load_saved_facts(state, backend, ctx);
    state.publish(ctx);
}

/// Called after the access policy changed. Prohibited workers are already joined, and their
/// events will never arrive.
pub(crate) fn on_policy(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    policy: AccessPolicy,
    ctx: &mut Ctx<'_>,
) {
    state.policy = Some(policy);
    if !policy.acquire_inventory {
        state.trade_batch.reset();
        state.batch_read = false;
        state.invalidate_inventory_reads();
        // Facts describe the account as the last read left it; without inventory access nothing
        // backs them.
        state.live_read = false;
        state.snapshot_live = false;
        state.facts = None;
        state.clear_checklist_evidence();
        state.rivens = None;
        state.saved_rivens = None;
        state.saved_facts = None;
        state.saved_facts_requested = false;
        state.saved_rivens_requested = false;
        state.saved_rivens_generation = state.saved_rivens_generation.wrapping_add(1);
        if state.inventory == RefreshState::Running {
            state.inventory = RefreshState::Idle;
            state.reading_generation = None;
        }
    } else {
        load_saved_rivens(state, backend, ctx);
        load_saved_facts(state, backend, ctx);
    }
    state.publish(ctx);
}

fn load_saved_facts(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    ctx: &mut Ctx<'_>,
) {
    if !ctx.policy().acquire_inventory || state.saved_facts_requested || state.fake_session {
        return;
    }
    if state.snapshot.is_some() && state.saved_facts.is_none() {
        state.saved_facts = Some(Arc::new(MasteryFacts::default()));
    }
    let worker = Arc::clone(backend);
    let generation = state.saved_rivens_generation;
    if ctx
        .spawn(
            "saved-facts-load",
            Capability::ProcessMemory,
            None,
            core::Event::Collection(Event::SavedFactsLoaded {
                generation,
                result: Box::new(Ok(None)),
            }),
            move |_| {
                let result = (|| {
                    let saved = worker.load_saved()?;
                    let Some((id, facts)) = worker.load_saved_facts()? else {
                        return Ok(None);
                    };
                    Ok((saved.saved_audit_id == Some(id)).then_some((facts, saved)))
                })();
                core::Event::Collection(Event::SavedFactsLoaded {
                    generation,
                    result: Box::new(result),
                })
            },
        )
        .is_ok()
    {
        state.saved_facts_requested = true;
    }
}

fn load_saved_rivens(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    ctx: &mut Ctx<'_>,
) {
    if !ctx.policy().acquire_inventory || state.saved_rivens_requested || state.fake_session {
        return;
    }
    let worker = Arc::clone(backend);
    let generation = state.saved_rivens_generation;
    if ctx
        .spawn(
            "saved-rivens-load",
            Capability::ProcessMemory,
            None,
            core::Event::Collection(Event::SavedRivensLoaded {
                generation,
                result: Err(BackendError::Store("saved Rivens could not be read".into())),
            }),
            move |_| {
                core::Event::Collection(Event::SavedRivensLoaded {
                    generation,
                    result: worker.load_saved_rivens(),
                })
            },
        )
        .is_ok()
    {
        state.saved_rivens_requested = true;
    }
}

pub(crate) fn on_event(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    event: Event,
    ctx: &mut Ctx<'_>,
) {
    match event {
        Event::SavedFactsLoaded { generation, result } => {
            if ctx.policy().acquire_inventory
                && generation == state.saved_rivens_generation
                && !state.live_read
                && let Ok(Some((facts, saved))) = *result
                && saved.saved_audit_id.is_some()
                && (state.saved_audit_id == saved.saved_audit_id
                    || (state.raw.as_ref() == saved.rows.as_slice()
                        && state.snapshot == saved.meta))
            {
                state.saved_audit_id = saved.saved_audit_id;
                state.saved_facts = Some(Arc::new(facts));
                state.publish(ctx);
            }
        }
        Event::SavedRivensLoaded { generation, result } => {
            if ctx.policy().acquire_inventory
                && generation == state.saved_rivens_generation
                && let Ok(Some(saved)) = result
                && saved.is_valid()
                && state.saved_rivens.as_ref().is_none_or(|current| {
                    (saved.complete && !current.complete)
                        || (saved.complete == current.complete && current.revision < saved.revision)
                })
            {
                state.saved_rivens_revision = state.saved_rivens_revision.max(saved.revision);
                state.saved_rivens = Some(Arc::new(saved));
            }
        }
        Event::SavedRivensWritten(success) => {
            if !success {
                state.session_reader_fault = false;
                ctx.update_health(|health| {
                    health.game_reader = BackendHealth::new(
                        HealthState::Degraded,
                        "The saved Riven inventory could not be updated",
                    )
                    .with_last_success(health.game_reader.last_success);
                });
            }
        }
        Event::SavedInventoryWritten(success) => {
            if !success {
                state.session_reader_fault = false;
                ctx.update_health(|health| {
                    health.game_reader = BackendHealth::new(
                        HealthState::Degraded,
                        "Private account evidence could not be saved",
                    )
                    .with_last_success(health.game_reader.last_success);
                });
            }
        }
        Event::InventoryPanicked { intent, generation } => {
            let current = state.inventory_generation_is_current(generation);
            state.reading_generation = None;
            state.settle = None;
            state.inventory = if current {
                RefreshState::Failed
            } else {
                RefreshState::Idle
            };
            state.publish(ctx);
            if current {
                state.session_reader_fault = true;
                ctx.update_health(|health| {
                    health.game_reader = BackendHealth::new(
                        HealthState::Failed,
                        "The inventory reader failed unexpectedly",
                    )
                });
            }
            if let Some(intent) = intent {
                ctx.complete(
                    intent,
                    Outcome::Failed(if current {
                        IntentError::WorkerPanicked
                    } else {
                        IntentError::Cancelled
                    }),
                );
            }
            if !current {
                start_queued_inventory_read(state, backend, ctx);
            } else {
                state.batch_read = false;
            }
        }
        Event::InventoryRefreshed {
            intent,
            generation,
            result,
        } => {
            on_inventory_refreshed(state, backend, intent, generation, *result, ctx);
        }
        Event::ItemDataCached(cached) => {
            item_data::on_cached(state, backend, cached, ctx);
            state.publish(ctx);
        }
        Event::ItemDataFetched(fetched) => {
            item_data::on_fetched(state, backend, fetched, ctx);
            state.publish(ctx);
        }
        Event::ItemDataPanicked(kind, sequence) => {
            item_data::on_panicked(state, backend, kind, sequence, ctx);
            state.publish(ctx);
        }
        Event::PricePanicked { pass } => {
            pricing::on_panicked(state, backend, pass, ctx);
            state.publish(ctx);
        }
        Event::PriceChecked { pass, name, lookup } => {
            pricing::on_checked(state, backend, pass, &name, lookup, ctx);
            state.publish(ctx);
        }
    }
}

fn on_inventory_refreshed(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    intent: Option<IntentId>,
    generation: u64,
    result: Result<InventoryRead, BackendError>,
    ctx: &mut Ctx<'_>,
) {
    state.reading_generation = None;
    state.settle = None;
    if !state.inventory_generation_is_current(generation) {
        state.inventory = RefreshState::Idle;
        state.publish(ctx);
        if let Some(intent) = intent {
            ctx.complete(intent, Outcome::Failed(IntentError::Cancelled));
        }
        start_queued_inventory_read(state, backend, ctx);
        return;
    }
    state.batch_read = false;
    let outcome = match result {
        Ok(mut read) => {
            state.fake_session = false;
            state.saved_audit_id = None;
            state.saved_facts = Some(Arc::new(read.facts.clone().unwrap_or_default()));
            save_accepted_inventory(state, backend, &mut read, ctx);
            if state.checklist_live_facts.as_deref() != read.facts.as_ref() {
                state.checklist_live_facts = read.facts.clone().map(Arc::new);
            }
            if let (Some(held), Some(meta)) = (&read.rivens, &read.meta) {
                let observed_at =
                    u64::try_from(meta.observed_at().unix_seconds()).unwrap_or_default();
                let revision = next_revision(state.saved_rivens_revision);
                if let Some(saved) =
                    crate::rivens::SavedRivens::from_holdings(held, observed_at, revision)
                    && state
                        .saved_rivens
                        .as_ref()
                        .is_none_or(|current| saved.complete || !current.complete)
                {
                    state.saved_rivens_revision = revision;
                    state.saved_rivens = Some(Arc::new(saved.clone()));
                    let worker = Arc::clone(backend);
                    let _ = ctx.spawn(
                        "saved-rivens-write",
                        Capability::ProcessMemory,
                        None,
                        core::Event::Collection(Event::SavedRivensWritten(false)),
                        move |cancel| {
                            let success = worker.save_rivens(saved, cancel).is_ok();
                            core::Event::Collection(Event::SavedRivensWritten(success))
                        },
                    );
                }
            }
            apply_read(state, read, ctx);
            state.live_read = true;
            item_data::refresh_stale(state, backend, ctx);
            Outcome::Done
        }
        Err(error) => {
            // A failed read changes neither the rows nor the facts.
            state.inventory = RefreshState::Failed;
            record_failure(state, &error, ctx);
            Outcome::Failed(error.into())
        }
    };
    state.publish(ctx);
    if let Some(intent) = intent {
        ctx.complete(intent, outcome);
    }
}

/// A persistence revision: the wall clock in nanoseconds, but always past `previous`.
fn next_revision(previous: u64) -> u64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_nanos()).ok())
        .unwrap_or_default();
    now.max(previous.saturating_add(1))
}

fn save_accepted_inventory(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    read: &mut InventoryRead,
    ctx: &mut Ctx<'_>,
) {
    if let (Some(snapshot), Some(meta)) = (read.pending_snapshot.take(), read.meta.clone()) {
        let revision = next_revision(state.saved_collection_revision);
        state.saved_collection_revision = revision;
        let facts = read.facts.clone();
        let worker = Arc::clone(backend);
        if ctx
            .spawn(
                "saved-inventory-write",
                Capability::ProcessMemory,
                None,
                core::Event::Collection(Event::SavedInventoryWritten(false)),
                move |_| {
                    core::Event::Collection(Event::SavedInventoryWritten(
                        worker
                            .save_accepted_inventory(snapshot, meta, facts, revision)
                            .unwrap_or(false),
                    ))
                },
            )
            .is_err()
        {
            read.account_save_failed = true;
        }
    }
}

fn start_queued_inventory_read(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    ctx: &mut Ctx<'_>,
) {
    let batch_read = std::mem::take(&mut state.batch_read);
    if std::mem::take(&mut state.sync_after_stale_read) && ctx.policy().acquire_inventory {
        match start_inventory_read(state, backend, None, STOCK_SETTLE, ctx) {
            Ok(()) => state.batch_read = batch_read,
            Err(error) => tracing::warn!(%error, "queued inventory read did not start"),
        }
    }
}

/// Replaces the snapshot as a whole. Inputs that did not change keep their `Arc`, which is what
/// lets [`crate::slices::SliceCache`] skip the rebuild.
pub(super) fn apply_read(state: &mut CollectionState, read: InventoryRead, ctx: &mut Ctx<'_>) {
    let account_save_failed = read.account_save_failed;
    let catalog = read.catalog;
    let catalog_is_current = catalog.as_ref().is_none_or(|read| {
        state
            .items
            .catalog_stamp()
            .is_none_or(|held| read.fetched_unix >= held)
    });
    if let Some(CatalogRead {
        index: Some(index),
        source,
        fetched_unix,
        coverage,
    }) = catalog.as_ref()
        && state
            .items
            .catalog_stamp()
            .is_none_or(|held| *fetched_unix > held)
    {
        state.install_catalog(
            Arc::clone(index),
            Some(*fetched_unix),
            item_data::Via::from(*source),
            coverage.clone(),
        );
    }
    state.set_raw(read.rows);
    state.display_saved = false;
    state.snapshot_live = read.meta.is_some();
    state.snapshot = read.meta.or_else(|| state.snapshot.take());
    state.read = true;
    state.inventory = RefreshState::Idle;
    if let Some(query) = state.pending_preview_query.take() {
        state.query = query;
    }
    if let Some(facts) = read.facts
        && state.facts.as_deref() != Some(&facts)
    {
        state.facts = Some(Arc::new(facts));
    }
    // Identical holdings keep their `Arc`, so a reread that changed nothing regrades nothing.
    if let Some(rivens) = read.rivens
        && state.rivens.as_deref() != Some(&rivens)
    {
        state.rivens = Some(Arc::new(rivens));
    }
    state.session_reader_fault = false;
    let meta = state.snapshot.clone();
    let stages: Vec<AcquisitionStageHealth> = read.stages.into_iter().map(Into::into).collect();
    ctx.update_health(|health| {
        fake_session::reset_health(health);
        health.game_reader = inventory_sync(meta.as_ref());
        if account_save_failed {
            health.game_reader = BackendHealth::new(
                HealthState::Degraded,
                "Private account evidence could not be saved",
            )
            .with_last_success(health.game_reader.last_success);
        }
        health.acquisition_stages = stages;
        if catalog_is_current {
            health.catalog = catalog_health(catalog.as_ref(), &health.catalog, read.catalog_reused);
        }
    });
}

fn inventory_sync(meta: Option<&SnapshotMeta>) -> BackendHealth {
    let Some(meta) = meta else {
        return BackendHealth::new(HealthState::Ready, "Inventory synchronized");
    };
    let message = if meta.is_fake() {
        "Deterministic fake inventory loaded".to_owned()
    } else {
        format!("Inventory synchronized from {}", meta.source())
    };
    BackendHealth::new(HealthState::Ready, message)
        .with_last_success(u64::try_from(meta.observed_at().unix_seconds()).ok())
}

fn catalog_health(
    read: Option<&CatalogRead>,
    previous: &BackendHealth,
    reused: bool,
) -> BackendHealth {
    if reused {
        return previous.clone();
    }
    match read {
        Some(CatalogRead {
            source: CatalogLoadSource::Network,
            fetched_unix,
            ..
        }) => BackendHealth::new(HealthState::Ready, "Current public item catalog loaded")
            .with_last_success(Some(*fetched_unix)),
        Some(CatalogRead {
            source: CatalogLoadSource::StaleCache,
            fetched_unix,
            ..
        }) => BackendHealth::new(HealthState::Degraded, "Using cached public item catalog")
            .with_last_success(Some(*fetched_unix)),
        None => BackendHealth::new(HealthState::Degraded, "Catalog status unavailable")
            .with_last_success(previous.last_success),
    }
}

/// Stage health for a failed read. Nothing here touches the collection.
fn record_failure(state: &mut CollectionState, error: &BackendError, ctx: &mut Ctx<'_>) {
    match error {
        BackendError::Acquisition(report) => {
            state.session_reader_fault = true;
            ctx.update_health(|health| {
                health.acquisition_stages.clone_from(&report.stages);
                health.game_reader = BackendHealth::new(report.state, report.message.clone())
                    .with_last_success(health.game_reader.last_success);
            });
        }
        BackendError::Catalog(message) => {
            ctx.update_health(|health| {
                health.catalog = BackendHealth::new(HealthState::Failed, message.to_string());
            });
        }
        _ => {}
    }
}

/// Records whether the game process is up. Seeing it start reports the reader connected, and
/// drops a transient "game not found" stage left by a read made before it was up.
pub(crate) fn on_game_process(health: &mut HealthSlice, running: bool) {
    health.game_presence_observed = true;
    let was_running = std::mem::replace(&mut health.game_running, running);
    if running && !was_running {
        game_process_ready(health);
    }
}

/// A transient "game not found" stage from before the process was seen again must not linger,
/// but an unrelated failure (authorization, say) is still true.
fn game_process_ready(health: &mut HealthSlice) {
    // Without memory access (off by policy or kernel-refused) the reader row stays as it is: a
    // process being up does not mean its memory can be read.
    if health.game_reader.state != HealthState::Off
        && health.memory_access.state != HealthState::Failed
    {
        health.game_reader = BackendHealth::new(HealthState::Ready, "Warframe process connected")
            .with_last_success(health.game_reader.last_success.take());
    }
    if health.acquisition_stages.iter().all(|stage| {
        stage.stage == AcquisitionStageHealth::GAME_DISCOVERY && stage.state != HealthState::Ready
    }) {
        health.acquisition_stages.clear();
    }
}

#[cfg(test)]
mod catalog_reuse_tests {
    use super::*;

    #[test]
    fn reuse_preserves_failed_health_while_missing_still_degrades() {
        let previous =
            BackendHealth::new(HealthState::Failed, "refresh failed").with_last_success(Some(42));
        assert_eq!(catalog_health(None, &previous, true), previous);
        let missing = catalog_health(None, &previous, false);
        assert_eq!(missing.state, HealthState::Degraded);
        assert_eq!(missing.last_success, Some(42));
    }
}

#[cfg(test)]
mod settle_tests {
    use super::*;

    #[test]
    fn trade_batch_waits_for_three_trades_or_five_idle_minutes() {
        let mut batch = TradeBatch::default();
        let start = Instant::now();
        assert!(!batch.add(start));
        assert!(!batch.due(start + Duration::from_secs(299)));
        assert!(batch.due(start + Duration::from_secs(300)));
        assert!(!batch.add(start + Duration::from_secs(299)));
        assert!(!batch.due(start + Duration::from_secs(300)));
        assert!(batch.add(start + Duration::from_secs(300)));
        batch.clear();
        assert!(!batch.due(start + Duration::from_secs(1000)));
        assert!(!batch.add(start));
        batch.reset();
        assert!(!batch.add(start));
    }

    #[test]
    fn trade_settle_requires_unambiguously_old_timestamp() {
        assert_eq!(trade_settle(97, Some(100)), Duration::ZERO);
        assert_eq!(trade_settle(98, Some(100)), STOCK_SETTLE);
        assert_eq!(trade_settle(100, Some(100)), STOCK_SETTLE);
        assert_eq!(trade_settle(101, Some(100)), STOCK_SETTLE);
        assert_eq!(trade_settle(0, Some(100)), STOCK_SETTLE);
        assert_eq!(trade_settle(97, None), STOCK_SETTLE);
    }

    #[test]
    fn requests_extend_a_pending_settle_but_cannot_join_a_started_read() {
        let settle = Settle::new(Duration::from_secs(1));
        let first = settle.0.lock().unwrap().unwrap();
        assert!(settle.defer_if_waiting(Duration::ZERO));
        assert_eq!(settle.0.lock().unwrap().unwrap(), first);
        assert!(settle.defer_if_waiting(Duration::from_secs(2)));
        assert!(settle.0.lock().unwrap().unwrap() > first);
        *settle.0.lock().unwrap() = Some(Instant::now());
        assert!(settle.wait(&CancelToken::new()));
        assert!(!settle.defer_if_waiting(Duration::ZERO));
    }
}
