//! The network-backed item data and its refresh policy; see the module docs of
//! [`crate::collection`] for the policy itself.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use warframe_acquisition::{
    CatalogIndex, CatalogLoadSource, CraftCatalog, DucatTable, PriceLookup, PriceTable,
    RelicRewardIndex, dump_is_current,
};

use super::{CatalogRead, CollectionState, Event, InventoryBackend};
use crate::core::{self, Ctx};
use crate::intent::{IntentError, IntentId, Outcome};
use crate::model::{BackendError, BackendHealth, HealthState};
use crate::worker::{CancelToken, Capability};

mod catalog_projection;
mod observation;
mod status;
pub(crate) use observation::on_catalog_observation;
pub use status::{DatasetAttempt, DatasetFreshness, PERSISTED_FAILURE};

/// Check for new public equipment and recipe manifests every twelve hours.
pub const CATALOG_MAX_AGE: u64 = 12 * 3600;

/// Check for updated public relic data after 24 hours.
pub const RELIC_CATALOG_MAX_AGE: u64 = 24 * 3600;

/// What the collection's price health says about a checked price that could not be saved.
const CHECKED_PRICES_UNSAVED: &str = "Checked prices could not be saved for the next start";

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ItemKind {
    Catalog,
    Relics,
    Recipes,
    Prices,
}

impl ItemKind {
    const ALL: [Self; 4] = [Self::Catalog, Self::Relics, Self::Recipes, Self::Prices];
}

/// The relic catalogue as the cache or the network gave it.
#[derive(Clone, Debug)]
pub struct RelicCatalogRead {
    pub index: Arc<RelicRewardIndex>,
    pub source: CatalogLoadSource,
    pub fetched_unix: u64,
    pub snapshot_date: Option<String>,
    /// A production cache predates the official export and must be refreshed.
    pub requires_refresh: bool,
}

impl PartialEq for RelicCatalogRead {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.index, &other.index)
            && self.source == other.source
            && self.fetched_unix == other.fetched_unix
            && self.snapshot_date == other.snapshot_date
            && self.requires_refresh == other.requires_refresh
    }
}

/// A validated public crafting export and its source revision.
#[derive(Clone, Debug)]
pub struct CraftCatalogRead {
    pub index: Arc<CraftCatalog>,
    pub fetched_unix: u64,
    pub modified_unix: Option<u64>,
    pub manifest: String,
}

impl PartialEq for CraftCatalogRead {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.index, &other.index)
            && self.fetched_unix == other.fetched_unix
            && self.modified_unix == other.modified_unix
            && self.manifest == other.manifest
    }
}

/// A process-local sequence distinguishes catalogue attempts within the same second.
pub fn next_catalog_attempt() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// One independent catalogue attempt made while acquiring inventory.
#[derive(Debug)]
pub enum CatalogObservation {
    Started {
        at_unix: u64,
        sequence: u64,
    },
    Finished {
        sequence: u64,
        attempt: DatasetAttempt,
        read: Option<CatalogRead>,
        error: Option<String>,
    },
    Cancelled {
        sequence: u64,
    },
}

/// What the caches held when the runtime started.
#[derive(Debug)]
pub struct Cached {
    value: CachedValue,
    attempt: Option<DatasetAttempt>,
}

#[derive(Debug)]
enum CachedValue {
    Catalog(Option<CatalogRead>),
    Relics(Option<RelicCatalogRead>),
    Recipes(Option<CraftCatalogRead>),
    Prices(Option<Box<PriceTable>>),
}

impl Cached {
    const fn kind(&self) -> ItemKind {
        match &self.value {
            CachedValue::Catalog(_) => ItemKind::Catalog,
            CachedValue::Relics(_) => ItemKind::Relics,
            CachedValue::Recipes(_) => ItemKind::Recipes,
            CachedValue::Prices(_) => ItemKind::Prices,
        }
    }
}

/// How a refresh ended.
#[derive(Debug)]
pub enum Fetched {
    Catalog(Result<CatalogRead, BackendError>),
    Relics(Result<RelicCatalogRead, BackendError>),
    Recipes(Result<CraftCatalogRead, BackendError>),
    /// The newest dump on offer, not yet folded into the table the runtime serves.
    Prices(Result<Box<PriceTable>, BackendError>),
}

impl Fetched {
    const fn kind(&self) -> ItemKind {
        match self {
            Self::Catalog(_) => ItemKind::Catalog,
            Self::Relics(_) => ItemKind::Relics,
            Self::Recipes(_) => ItemKind::Recipes,
            Self::Prices(_) => ItemKind::Prices,
        }
    }
}

/// The item data a backend can read from disk and fetch from the network. Every method that does
/// I/O runs on a `Network` worker, and those that wait on the network poll `cancel`.
pub trait ItemData: Send + Sync {
    /// Now, as Unix seconds; the clock staleness is judged by.
    fn now_unix(&self) -> u64 {
        platform::unix_now().unwrap_or(0)
    }

    /// Whether this backend can contact the public data sources.
    fn network_available(&self) -> bool {
        true
    }

    /// Whether this backend supplies the independent crafting export.
    fn supports_recipes(&self) -> bool {
        false
    }
    fn cached_recipes(&self) -> Option<CraftCatalogRead> {
        None
    }
    fn fetch_recipes(
        &self,
        _now_unix: u64,
        _cancel: &CancelToken,
    ) -> Result<CraftCatalogRead, BackendError> {
        Err(BackendError::Unavailable(
            "Recipe data source unavailable".into(),
        ))
    }

    /// Attempts may be persisted separately from validated datasets.
    fn cached_attempt(&self, _kind: ItemKind) -> Option<DatasetAttempt> {
        None
    }
    fn save_attempt(&self, _kind: ItemKind, _attempt: DatasetAttempt) {}

    /// The catalogue on disk, if a valid one is saved.
    fn cached_catalog(&self) -> Option<CatalogRead>;
    fn cached_relic_catalog(&self) -> Option<RelicCatalogRead>;
    /// The price table on disk, with every price already checked against warframe.market.
    fn cached_prices(&self) -> Option<PriceTable>;

    /// Fetches the catalogue and saves it. When the network fails and a saved one exists, returns
    /// that with `CatalogLoadSource::StaleCache`; with neither, `BackendError::Catalog`.
    fn fetch_catalog(
        &self,
        now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<CatalogRead, BackendError>;
    /// Reports only an actual source attempt, not time spent waiting for a shared source.
    fn fetch_catalog_tracked(
        &self,
        now_unix: u64,
        cancel: &CancelToken,
        report: &dyn Fn(CatalogObservation),
    ) -> Result<CatalogRead, BackendError> {
        observation::default_fetch(self, now_unix, cancel, report)
    }
    fn fetch_relic_catalog(
        &self,
        now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<RelicCatalogRead, BackendError>;
    /// Downloads the newest price dump on offer. Saving is a separate step ([`Self::save_prices`])
    /// because the table it is folded into is whatever the runtime serves when the download ends.
    fn fetch_price_dump(
        &self,
        now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<PriceTable, BackendError>;
    fn save_prices(&self, table: &PriceTable) -> Result<(), BackendError>;

    /// The cheapest in-game sell price warframe.market has for `market_name`, paced against the
    /// process-wide request budget. `Unavailable` once `cancel` is set.
    fn lookup_price(&self, market_name: &str, cancel: &CancelToken) -> PriceLookup;
}

/// How the held catalogue was obtained.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Via {
    Network,
    /// Read from the cache at startup.
    Cache,
    /// The network failed and the cache stood in.
    Fallback,
}

impl From<CatalogLoadSource> for Via {
    fn from(source: CatalogLoadSource) -> Self {
        match source {
            CatalogLoadSource::Network => Self::Network,
            CatalogLoadSource::StaleCache => Self::Fallback,
        }
    }
}

/// A `RefreshItemData` waiting for the kinds it covers.
#[derive(Debug)]
struct Request {
    intent: IntentId,
    pending: BTreeSet<ItemKind>,
    /// Reported in the order of the kinds, not of arrival, so the outcome does not depend on which
    /// worker finished first.
    failures: BTreeMap<ItemKind, BackendError>,
}

#[derive(Debug, Default)]
pub(super) struct ItemDataState {
    /// Kinds with a cache read or a refresh in flight: at most one each.
    running: BTreeSet<ItemKind>,
    fetching: BTreeSet<ItemKind>,
    attempts: BTreeMap<ItemKind, u64>,
    failures: BTreeMap<ItemKind, u8>,
    refreshed: BTreeSet<ItemKind>,
    requests: Vec<Request>,
    catalog_stamp: Option<u64>,
    catalog_coverage: Option<String>,
    base_catalog: Option<Arc<CatalogIndex>>,
    catalog_via: Option<Via>,
    catalog_error: Option<String>,
    pub(super) ducats: Option<Arc<DucatTable>>,
    pub(super) inventory_catalog_refreshing: bool,
    catalog_attempt_sequence: u64,
    pub(super) relics: Option<RelicCatalogRead>,
    relics_error: Option<String>,
    pub(super) recipes: Option<CraftCatalogRead>,
    recipes_error: Option<String>,
    pub(super) prices: Option<Arc<PriceTable>>,
    dump_error: Option<String>,
    pub(super) pass_error: Option<String>,
    pub(super) prices_unsaved: bool,
    /// Unix seconds of the last price load that succeeded.
    prices_ok: Option<u64>,
    pub(super) passes: u64,
}

fn now(backend: &Arc<dyn InventoryBackend>) -> u64 {
    backend.item_data().map_or(0, ItemData::now_unix)
}

/// Whether a catalogue fetch time has passed the refresh age or is unknown.
pub fn catalog_is_stale(stamp: Option<u64>, now: u64) -> bool {
    older(stamp, now, CATALOG_MAX_AGE)
}

/// Whether a relic catalogue fetch is unknown or more than 24 hours old.
pub fn relic_catalog_is_stale(stamp: Option<u64>, now: u64) -> bool {
    stamp.is_none_or(|at| now.saturating_sub(at) > RELIC_CATALOG_MAX_AGE)
}

/// Historical price dumps are published daily. Coverage dates describe the source data;
/// the last successful fetch determines freshness.
pub fn bulk_prices_are_stale(stamp: Option<u64>, now: u64) -> bool {
    const DAILY: u64 = 24 * 60 * 60;
    older(stamp, now, DAILY)
}

/// Whether `stamp` is unknown or at least `max` seconds before `now`.
fn older(stamp: Option<u64>, now: u64, max: u64) -> bool {
    stamp.is_none_or(|at| now.saturating_sub(at) >= max)
}

fn is_stale(state: &CollectionState, kind: ItemKind, now: u64) -> bool {
    match kind {
        ItemKind::Catalog => catalog_is_stale(state.items.catalog_stamp, now),
        ItemKind::Relics => state.items.relics.as_ref().is_none_or(|read| {
            read.requires_refresh || relic_catalog_is_stale(Some(read.fetched_unix), now)
        }),
        ItemKind::Recipes => older(
            state.items.recipes.as_ref().map(|r| r.fetched_unix),
            now,
            CATALOG_MAX_AGE,
        ),
        ItemKind::Prices => state.items.prices.as_ref().is_none_or(|table| {
            const LATE_DUMP_RETRY: u64 = 6 * 60 * 60;
            let success = table.fetched_unix();
            let attempt = state.items.attempts.get(&kind).copied();
            if table.needs_exact_refresh() {
                let failed_upgrade =
                    attempt.filter(|at| state.items.dump_error.is_some() && Some(*at) >= success);
                return older(failed_upgrade, now, LATE_DUMP_RETRY);
            }
            if dump_is_current(table.dump_date(), now) {
                return bulk_prices_are_stale(success, now);
            }
            older(success.max(attempt), now, LATE_DUMP_RETRY)
        }),
    }
}

// Minimum delay before automatically retrying a failed public dataset.
const ITEM_DATA_RETRY_SECS: u64 = 3600;

impl ItemDataState {
    fn record_result(&mut self, kind: ItemKind, failed: bool) {
        if failed {
            let count = self.failures.entry(kind).or_default();
            *count = count.saturating_add(1);
        } else {
            self.failures.remove(&kind);
        }
    }

    fn retry_due(&self, kind: ItemKind, now: u64) -> bool {
        let count = self.failures.get(&kind).copied().unwrap_or(0);
        count == 0
            || older(
                self.attempts.get(&kind).copied(),
                now,
                if count >= 3 {
                    CATALOG_MAX_AGE
                } else {
                    ITEM_DATA_RETRY_SECS
                },
            )
    }
}

fn supported_kinds(backend: &Arc<dyn InventoryBackend>) -> impl Iterator<Item = ItemKind> {
    let recipes = backend.item_data().is_some_and(ItemData::supports_recipes);
    ItemKind::ALL
        .into_iter()
        .filter(move |kind| *kind != ItemKind::Recipes || recipes)
}

/// Reads the caches off the core thread; the policy runs when each read comes back.
pub(super) fn load_caches(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    ctx: &mut Ctx<'_>,
) {
    if backend.item_data().is_none() {
        return;
    }
    for kind in supported_kinds(backend) {
        let backend = Arc::clone(backend);
        let spawned = ctx.spawn(
            "item-cache",
            Capability::Network,
            None,
            core::Event::Collection(Event::ItemDataPanicked(kind, 0)),
            move |_| core::Event::Collection(Event::ItemDataCached(read_cache(&*backend, kind))),
        );
        if spawned.is_ok() {
            state.items.running.insert(kind);
        }
    }
}

fn read_cache(backend: &dyn InventoryBackend, kind: ItemKind) -> Cached {
    let data = backend.item_data();
    let value = match kind {
        ItemKind::Catalog => CachedValue::Catalog(data.and_then(ItemData::cached_catalog)),
        ItemKind::Relics => CachedValue::Relics(data.and_then(ItemData::cached_relic_catalog)),
        ItemKind::Recipes => CachedValue::Recipes(data.and_then(ItemData::cached_recipes)),
        ItemKind::Prices => {
            CachedValue::Prices(data.and_then(ItemData::cached_prices).map(Box::new))
        }
    };
    Cached {
        value,
        attempt: data.and_then(|data| data.cached_attempt(kind)),
    }
}

pub(super) fn on_cached(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    cached: Cached,
    ctx: &mut Ctx<'_>,
) {
    let kind = cached.kind();
    state.items.running.remove(&kind);
    let now = now(backend);
    if let Some(attempt) = cached.attempt
        && state
            .items
            .attempts
            .get(&kind)
            .is_none_or(|latest| attempt.at_unix > *latest)
    {
        state.items.attempts.insert(kind, attempt.at_unix);
        state.items.record_result(kind, attempt.failed);
        let error = attempt.failed.then(|| PERSISTED_FAILURE.to_owned());
        *state.items.error_mut(kind) = error;
    }
    match cached.value {
        CachedValue::Catalog(Some(CatalogRead {
            index: Some(index),
            fetched_unix,
            coverage,
            ..
        })) if state
            .items
            .catalog_stamp
            .is_none_or(|held| fetched_unix > held) =>
        {
            state.install_catalog(index, Some(fetched_unix), Via::Cache, coverage);
            state.describe();
        }
        CachedValue::Relics(Some(read)) if state.items.relics.is_none() => {
            state.items.relics = Some(read);
        }
        CachedValue::Recipes(Some(read)) if state.items.recipes.is_none() => {
            state.items.recipes = Some(read);
            state.merge_recipe_components();
        }
        CachedValue::Prices(Some(table)) if state.items.prices.is_none() => {
            state.items.prices_ok = table.fetched_unix();
            state.items.prices = Some(Arc::new(*table));
            state.price();
        }
        _ => {}
    }
    update_health(state, now, ctx);
    if backend
        .item_data()
        .is_some_and(|data| !data.network_available())
    {
        ctx.update_health(|health| match kind {
            ItemKind::Catalog if state.catalog.is_none() => {
                health.catalog =
                    BackendHealth::new(HealthState::Failed, "Catalogue unavailable offline");
            }
            ItemKind::Prices if state.items.prices.is_none() => {
                health.prices =
                    BackendHealth::new(HealthState::Failed, "Bulk prices unavailable offline");
            }
            _ => {}
        });
    }
    let requested = state
        .items
        .requests
        .iter()
        .any(|request| request.pending.contains(&kind));
    if backend.item_data().is_some_and(ItemData::network_available)
        && (requested
            || (!(kind == ItemKind::Catalog && state.items.inventory_catalog_refreshing)
                && is_stale(state, kind, now)
                && state.items.retry_due(kind, now)))
        && start_fetch(state, backend, kind, now, ctx).is_err()
    {
        state.items.attempts.insert(kind, now);
        state.items.record_result(kind, true);
        finish_kind(
            state,
            kind,
            Some(BackendError::Unavailable("could not start a worker".into())),
            ctx,
        );
    }
}

/// Starts the refresh of one kind unless one is already running.
fn start_fetch(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    kind: ItemKind,
    now: u64,
    ctx: &mut Ctx<'_>,
) -> Result<(), IntentError> {
    if state.items.running.contains(&kind) {
        return Ok(());
    }
    let worker = Arc::clone(backend);
    let held_dump_date = state
        .items
        .prices
        .as_ref()
        .map(|table| table.dump_date().to_owned());
    let commands = ctx.command_sender();
    ctx.spawn(
        "item-fetch",
        Capability::Network,
        None,
        core::Event::Collection(Event::ItemDataPanicked(kind, 0)),
        move |cancel| {
            let started = std::cell::Cell::new(0);
            let fetched = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                fetch(
                    &*worker,
                    kind,
                    now,
                    cancel,
                    &commands,
                    &started,
                    held_dump_date.as_deref(),
                )
            }));
            core::Event::Collection(match fetched {
                Ok(fetched) => Event::ItemDataFetched(fetched),
                Err(_) => Event::ItemDataPanicked(kind, started.get()),
            })
        },
    )?;
    state.items.running.insert(kind);
    state.items.fetching.insert(kind);
    if kind != ItemKind::Catalog && backend.item_data().is_some_and(ItemData::network_available) {
        state.items.attempts.insert(kind, now);
    }
    Ok(())
}

fn fetch(
    backend: &dyn InventoryBackend,
    kind: ItemKind,
    now: u64,
    cancel: &CancelToken,
    commands: &std::sync::mpsc::Sender<core::Command>,
    started: &std::cell::Cell<u64>,
    held_dump_date: Option<&str>,
) -> Fetched {
    let Some(data) = backend.item_data() else {
        let none = || BackendError::Unavailable("no item data source".into());
        return match kind {
            ItemKind::Catalog => Fetched::Catalog(Err(none())),
            ItemKind::Relics => Fetched::Relics(Err(none())),
            ItemKind::Recipes => Fetched::Recipes(Err(none())),
            ItemKind::Prices => Fetched::Prices(Err(none())),
        };
    };
    let fetched = match kind {
        ItemKind::Catalog => {
            Fetched::Catalog(data.fetch_catalog_tracked(now, cancel, &|observation| {
                if let CatalogObservation::Started { sequence, .. } = &observation {
                    started.set(*sequence);
                }
                let _ = commands.send(core::Command::CatalogObservation(observation));
            }))
        }
        ItemKind::Relics => Fetched::Relics(data.fetch_relic_catalog(now, cancel)),
        ItemKind::Recipes => Fetched::Recipes(data.fetch_recipes(now, cancel)),
        ItemKind::Prices => Fetched::Prices(data.fetch_price_dump(now, cancel).and_then(|table| {
            if held_dump_date.is_some_and(|held| table.is_older_than_coverage(held)) {
                Err(BackendError::Unavailable(
                    "No price dump at least as recent as the retained data could be read".into(),
                ))
            } else {
                Ok(Box::new(table))
            }
        })),
    };
    let failed = match &fetched {
        Fetched::Catalog(result) => !result
            .as_ref()
            .is_ok_and(|read| read.source == CatalogLoadSource::Network && read.index.is_some()),
        Fetched::Relics(result) => !result
            .as_ref()
            .is_ok_and(|read| read.source == CatalogLoadSource::Network),
        Fetched::Recipes(result) => result.is_err(),
        Fetched::Prices(result) => result.is_err(),
    };
    let cancelled = cancel.is_cancelled()
        || match &fetched {
            Fetched::Catalog(result) => matches!(result, Err(BackendError::Cancelled)),
            Fetched::Relics(result) => matches!(result, Err(BackendError::Cancelled)),
            Fetched::Recipes(result) => matches!(result, Err(BackendError::Cancelled)),
            Fetched::Prices(result) => matches!(result, Err(BackendError::Cancelled)),
        };
    if !cancelled && data.network_available() && kind != ItemKind::Catalog {
        data.save_attempt(
            kind,
            DatasetAttempt {
                at_unix: now,
                failed,
            },
        );
    }
    fetched
}

/// Refreshes whatever is stale and not already running.
pub(crate) fn refresh_stale(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    ctx: &mut Ctx<'_>,
) {
    if !backend.item_data().is_some_and(ItemData::network_available) {
        return;
    }
    let now = now(backend);
    let mut started = false;
    for kind in supported_kinds(backend) {
        if !state.items.running.contains(&kind)
            && !(kind == ItemKind::Catalog && state.items.inventory_catalog_refreshing)
            && is_stale(state, kind, now)
            && state.items.retry_due(kind, now)
        {
            match start_fetch(state, backend, kind, now, ctx) {
                Ok(()) => started = true,
                Err(_) => {
                    state.items.attempts.insert(kind, now);
                    state.items.record_result(kind, true);
                }
            }
        }
    }
    if started {
        state.publish(ctx);
    }
}

/// `RefreshItemData`: every kind, whatever its age, joining any that is already running.
pub(super) fn request(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    id: IntentId,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if !backend.item_data().is_some_and(ItemData::network_available) {
        return Outcome::Failed(IntentError::Backend(BackendError::Unavailable(
            "this backend has no available item data source".into(),
        )));
    }
    let now = now(backend);
    state.items.requests.push(Request {
        intent: id,
        pending: supported_kinds(backend).collect(),
        failures: BTreeMap::new(),
    });
    for kind in supported_kinds(backend) {
        if let Err(error) = start_fetch(state, backend, kind, now, ctx) {
            state.items.requests.retain(|request| request.intent != id);
            return Outcome::Failed(error);
        }
    }
    Outcome::Accepted
}

pub(super) fn on_fetched(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    fetched: Fetched,
    ctx: &mut Ctx<'_>,
) {
    let kind = fetched.kind();
    state.items.running.remove(&kind);
    state.items.fetching.remove(&kind);
    let now = now(backend);
    if let Fetched::Catalog(result) = fetched {
        let failure = match result {
            Ok(CatalogRead {
                source: CatalogLoadSource::Network,
                index: Some(_),
                ..
            }) => None,
            Ok(_) => Some(BackendError::Catalog(
                "Catalogue refresh failed; retaining cached data".into(),
            )),
            Err(error) => Some(error),
        };
        finish_kind(state, kind, failure, ctx);
        return;
    }
    let failure = match fetched {
        Fetched::Catalog(_) => unreachable!("catalogue completions are handled above"),
        Fetched::Relics(Ok(read)) => {
            if read.source == CatalogLoadSource::StaleCache {
                if state.items.relics.is_none() {
                    state.items.relics = Some(read);
                }
                let error =
                    BackendError::Catalog("Relic refresh failed; retaining cached data".into());
                state.items.relics_error = Some(describe_error(&error));
                Some(error)
            } else {
                state.items.relics = Some(read);
                state.items.relics_error = None;
                None
            }
        }
        Fetched::Relics(Err(error)) => {
            state.items.relics_error = Some(describe_error(&error));
            Some(error)
        }
        Fetched::Recipes(Ok(read)) => {
            state.items.recipes = Some(read);
            state.merge_recipe_components();
            state.items.recipes_error = None;
            None
        }
        Fetched::Recipes(Err(error)) => {
            state.items.recipes_error = Some(describe_error(&error));
            Some(error)
        }
        Fetched::Prices(Ok(table)) => {
            let mut table = *table;
            table.set_fetched_unix(now);
            // The table being served, not the one read at startup: a price checked while the
            // dump downloaded is in it, and a download must not erase it.
            if let Some(current) = &state.items.prices {
                table.adopt(current);
            }
            state.items.prices_unsaved = backend
                .item_data()
                .is_some_and(|data| data.save_prices(&table).is_err());
            state.items.dump_error = None;
            state.items.prices_ok = table.fetched_unix();
            state.items.prices = Some(Arc::new(table));
            state.price();
            None
        }
        Fetched::Prices(Err(error)) => {
            state.items.dump_error = Some(describe_error(&error));
            Some(error)
        }
    };
    state.items.record_result(kind, failure.is_some());
    if failure.is_none() {
        state.items.refreshed.insert(kind);
    } else {
        state.items.refreshed.remove(&kind);
    }
    update_health(state, now, ctx);
    finish_kind(state, kind, failure, ctx);
}

pub(super) fn on_panicked(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    kind: ItemKind,
    sequence: u64,
    ctx: &mut Ctx<'_>,
) {
    state.items.running.remove(&kind);
    state.items.fetching.remove(&kind);
    let message = "The item data worker failed unexpectedly".to_owned();
    if kind == ItemKind::Catalog
        && (sequence == 0 || sequence != state.items.catalog_attempt_sequence)
    {
        state.items.attempts.insert(kind, now(backend));
        state.items.record_result(kind, true);
        finish_kind(
            state,
            kind,
            Some(BackendError::Unavailable(message.into())),
            ctx,
        );
        return;
    }
    if kind == ItemKind::Catalog {
        state.items.inventory_catalog_refreshing = false;
    }
    state.items.record_result(kind, true);
    state
        .items
        .attempts
        .entry(kind)
        .or_insert_with(|| now(backend));
    state.items.refreshed.remove(&kind);
    *state.items.error_mut(kind) = Some(message.clone());
    update_health(state, now(backend), ctx);
    finish_kind(
        state,
        kind,
        Some(BackendError::Unavailable(message.into())),
        ctx,
    );
}

/// Completes every `RefreshItemData` that was waiting only on `kind` among what is left.
fn finish_kind(
    state: &mut CollectionState,
    kind: ItemKind,
    failure: Option<BackendError>,
    ctx: &mut Ctx<'_>,
) {
    for request in &mut state.items.requests {
        if request.pending.remove(&kind)
            && let Some(failure) = &failure
        {
            request.failures.insert(kind, failure.clone());
        }
    }
    let (done, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut state.items.requests)
        .into_iter()
        .partition(|request| request.pending.is_empty());
    state.items.requests = waiting;
    for request in done {
        ctx.complete(
            request.intent,
            match request.failures.into_values().next() {
                Some(error) => Outcome::Failed(error.into()),
                None => Outcome::Done,
            },
        );
    }
}

fn describe_error(error: &BackendError) -> String {
    match error {
        BackendError::Catalog(message) | BackendError::Unavailable(message) => message.to_string(),
        other => other.to_string(),
    }
}

/// Writes the catalogue and price rows from what is held and what last failed. A row with nothing
/// to report is left as it is.
pub(super) fn update_health(state: &CollectionState, now: u64, ctx: &mut Ctx<'_>) {
    let catalog = catalog_health(state, now);
    let prices = prices_health(state);
    ctx.update_health(|health| {
        if let Some(catalog) = catalog {
            health.catalog = catalog;
        }
        if let Some(prices) = prices {
            health.prices = prices;
        }
    });
}

fn catalog_health(state: &CollectionState, now: u64) -> Option<BackendHealth> {
    let items = &state.items;
    let held = state.catalog.is_some();
    let last = items.catalog_stamp;
    let base = if let Some(message) = &items.catalog_error {
        let health_state = if held {
            HealthState::Degraded
        } else {
            HealthState::Failed
        };
        Some(BackendHealth::new(health_state, message.clone()).with_last_success(last))
    } else if held {
        let fresh_cache =
            items.catalog_via == Some(Via::Cache) && !is_stale(state, ItemKind::Catalog, now);
        Some(
            match items.catalog_via {
                Some(Via::Network) => {
                    BackendHealth::new(HealthState::Ready, "Current public item catalog loaded")
                }
                _ if fresh_cache => {
                    BackendHealth::new(HealthState::Ready, "Public item catalog loaded from cache")
                }
                _ => BackendHealth::new(HealthState::Degraded, "Using cached public item catalog"),
            }
            .with_last_success(last),
        )
    } else {
        None
    };
    match (base, &items.relics_error) {
        (Some(base), Some(message)) if base.state == HealthState::Ready => Some(
            BackendHealth::new(
                HealthState::Degraded,
                format!("{}; relic catalogue unavailable: {message}", base.message),
            )
            .with_last_success(base.last_success),
        ),
        (None, Some(message)) => Some(BackendHealth::new(
            HealthState::Degraded,
            format!("Relic catalogue unavailable: {message}"),
        )),
        (base, _) => base,
    }
}

pub(super) fn prices_health(state: &CollectionState) -> Option<BackendHealth> {
    let items = &state.items;
    let Some(table) = &items.prices else {
        return items
            .dump_error
            .as_ref()
            .map(|message| BackendHealth::new(HealthState::Failed, message.clone()));
    };
    let degraded = if items.prices_unsaved {
        Some(CHECKED_PRICES_UNSAVED.to_owned())
    } else {
        items
            .pass_error
            .clone()
            .or_else(|| items.dump_error.clone())
    };
    let (health_state, message) = match degraded {
        Some(message) => (HealthState::Degraded, message),
        None => (
            HealthState::Ready,
            format!(
                "{} items priced from the {} price dump",
                table.len(),
                table.dump_date()
            ),
        ),
    };
    Some(BackendHealth::new(health_state, message).with_last_success(items.prices_ok))
}

#[cfg(test)]
mod refresh_policy_tests {
    use super::*;

    #[test]
    fn catalog_and_recipes_age_at_twelve_hours() {
        assert!(!catalog_is_stale(Some(100), 100 + 12 * 3600 - 1));
        assert!(catalog_is_stale(Some(100), 100 + 12 * 3600));
        assert!(catalog_is_stale(None, 100));
    }

    #[test]
    fn failures_are_throttled_per_kind_then_back_off_and_success_resets() {
        let mut state = ItemDataState::default();
        let kind = ItemKind::Catalog;
        state.attempts.insert(kind, 100);
        state.record_result(kind, true);
        assert!(!state.retry_due(kind, 100 + ITEM_DATA_RETRY_SECS - 1));
        assert!(state.retry_due(kind, 100 + ITEM_DATA_RETRY_SECS));
        assert!(state.retry_due(ItemKind::Recipes, 100));
        state.record_result(kind, true);
        state.record_result(kind, true);
        assert!(!state.retry_due(kind, 100 + CATALOG_MAX_AGE - 1));
        assert!(state.retry_due(kind, 100 + CATALOG_MAX_AGE));
        state.record_result(kind, false);
        assert!(state.retry_due(kind, 100));
    }
}
