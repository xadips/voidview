//! An in-memory backend for tests and the CLI's fake session. Touches no disk, network, keyring
//! or game process.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::access::{AccessBackend, PersistedSetup};
use warframe_acquisition::{
    CatalogIndex, CatalogLoadSource, MemoryAccess, PriceLookup, PriceTable, RelicRewardIndex,
};
use warframe_market::MarketTransport;
use warframe_status::Presence;

use crate::collection::{
    CatalogRead, CollectionRow, CraftCatalogRead, InventoryBackend, InventoryRead, ItemData,
    ItemKind, RelicCatalogRead,
};
use crate::core::Backends;
use crate::intent::Secret;
use crate::market::{MarketBackend, PresenceConnector, PresenceLink};
use crate::model::BackendError;
use crate::monitor::{MonitorBackend, ObservationSink};
use crate::rivens::RivenData;
use crate::secrets::{FallbackSecrets, SecretError, SecretStore};
use crate::worker::CancelToken;

use platform::lock;

/// Polls every `millis` while `held` is true; cancelling ends the wait with an error.
pub(crate) fn hold_while(
    cancel: &CancelToken,
    millis: u64,
    mut held: impl FnMut() -> bool,
) -> Result<(), BackendError> {
    while held() {
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        thread::sleep(Duration::from_millis(millis));
    }
    Ok(())
}

/// What the fake's item data caches hold, fetches return and lookups answer.
#[derive(Default)]
struct FakeItemData {
    enabled: AtomicBool,
    /// Zero reads the system clock.
    now: AtomicU64,
    cached_catalog: Mutex<Option<CatalogRead>>,
    cached_relics: Mutex<Option<RelicCatalogRead>>,
    cached_prices: Mutex<Option<PriceTable>>,
    /// `None` fails with `BackendError::Unavailable`.
    catalog: Mutex<Option<Result<CatalogRead, BackendError>>>,
    relics: Mutex<Option<Result<RelicCatalogRead, BackendError>>>,
    dump: Mutex<Option<Result<PriceTable, BackendError>>>,
    recipes_enabled: AtomicBool,
    cached_recipes: Mutex<Option<CraftCatalogRead>>,
    recipes: Mutex<Option<Result<CraftCatalogRead, BackendError>>>,
    fetches: [AtomicUsize; 4],
    hold_fetches: AtomicBool,
    panic_fetches: AtomicBool,
    panic_lookup: AtomicBool,
    prices: Mutex<HashMap<String, PriceLookup>>,
    asked: Mutex<Vec<String>>,
    hold_lookup: Mutex<Option<String>>,
    saved_prices: Mutex<Option<PriceTable>>,
    price_saves: AtomicUsize,
    fail_price_saves: AtomicBool,
}

pub struct FakeBackend {
    items: FakeItemData,
    rivens: Option<Arc<dyn RivenData>>,
    setup: Mutex<Option<PersistedSetup>>,
    saved: InventoryRead,
    saved_rivens: Mutex<Option<crate::rivens::SavedRivens>>,
    saved_facts: Mutex<Option<(i64, warframe_acquisition::MasteryFacts)>>,
    catalog: Option<Arc<CatalogIndex>>,
    game: Mutex<InventoryRead>,
    game_failure: Mutex<Option<BackendError>>,
    hold_inventory: AtomicBool,
    panic_inventory: AtomicBool,
    inventory_running: AtomicUsize,
    fail_saves: AtomicBool,
    memory_access: Mutex<MemoryAccess>,
    memory_access_calls: AtomicUsize,
    sinks: Mutex<Vec<ObservationSink>>,
    monitors_running: AtomicUsize,
    most_monitors_running: AtomicUsize,
    secrets: FallbackSecrets,
    transport: Box<dyn MarketTransport + Send + Sync>,
    presence: Arc<dyn PresenceConnector>,
}

/// The default presence connector: a connection that commits whatever it is asked for at once.
struct Instant;

#[derive(Debug)]
struct InstantLink(Mutex<Presence>);

impl PresenceLink for InstantLink {
    fn committed(&self) -> Option<Presence> {
        Some(*lock(&self.0))
    }

    fn set(&self, status: Presence) {
        *lock(&self.0) = status;
    }
}

impl PresenceConnector for Instant {
    fn connect(&self, _token: &Secret, initial: Presence) -> Arc<dyn PresenceLink> {
        Arc::new(InstantLink(Mutex::new(initial)))
    }
}

impl FakeBackend {
    pub fn new() -> Self {
        Self {
            items: FakeItemData::default(),
            rivens: None,
            setup: Mutex::new(None),
            saved: InventoryRead::default(),
            saved_rivens: Mutex::new(None),
            saved_facts: Mutex::new(None),
            catalog: None,
            game: Mutex::new(InventoryRead::default()),
            game_failure: Mutex::new(None),
            hold_inventory: AtomicBool::new(false),
            panic_inventory: AtomicBool::new(false),
            inventory_running: AtomicUsize::new(0),
            fail_saves: AtomicBool::new(false),
            memory_access: Mutex::new(MemoryAccess::Unrestricted),
            memory_access_calls: AtomicUsize::new(0),
            sinks: Mutex::new(Vec::new()),
            monitors_running: AtomicUsize::new(0),
            most_monitors_running: AtomicUsize::new(0),
            secrets: FallbackSecrets::new(Err(SecretError(
                "the fake backend has no keyring".into(),
            ))),
            transport: Box::new(warframe_market::NullTransport),
            presence: Arc::new(Instant),
        }
    }

    pub fn with_setup(self, setup: PersistedSetup) -> Self {
        *lock(&self.setup) = Some(setup);
        self
    }

    /// Rows the "store" holds at startup.
    pub fn with_saved_rows(mut self, rows: Vec<CollectionRow>) -> Self {
        self.saved.rows = rows;
        self
    }

    /// The whole saved snapshot: rows plus freshness.
    pub fn with_saved_read(mut self, saved: InventoryRead) -> Self {
        self.saved = saved;
        self
    }

    /// Set the previous normalized Riven observation for startup fixtures.
    pub fn set_saved_rivens(&self, saved: Option<crate::rivens::SavedRivens>) {
        *lock(&self.saved_rivens) = saved;
    }

    pub fn set_saved_facts(&self, saved: Option<(i64, warframe_acquisition::MasteryFacts)>) {
        *lock(&self.saved_facts) = saved;
    }

    /// The catalogue the "store" holds at startup.
    pub fn with_catalog(mut self, catalog: Arc<CatalogIndex>) -> Self {
        self.catalog = Some(catalog);
        self
    }

    /// Rows an inventory read returns.
    pub fn with_game_rows(self, rows: Vec<CollectionRow>) -> Self {
        self.set_game_read(rows.into());
        self
    }

    /// Rows from a game inventory observed at a fixed fixture timestamp.
    pub fn with_game_rows_at(self, rows: Vec<CollectionRow>, observed_at: &str) -> Self {
        let instant = local_store::SnapshotInstant::parse_rfc_3339(observed_at)
            .expect("valid fake inventory timestamp");
        let meta = local_store::SnapshotMeta::new(
            instant,
            "fixture-build".to_owned(),
            "fixture-game".to_owned(),
        )
        .expect("valid fake inventory metadata");
        self.set_game_read(InventoryRead {
            rows,
            meta: Some(meta),
            ..Default::default()
        });
        self
    }

    /// What the next inventory reads return; may change between reads.
    pub fn set_game_read(&self, read: InventoryRead) {
        *lock(&self.game) = read;
    }

    /// Makes inventory reads fail with `error`, or succeed again with `None`.
    pub fn fail_inventory(&self, error: Option<BackendError>) {
        *lock(&self.game_failure) = error;
    }

    /// Gives the backend item data (see [`ItemData`]), so the collection runs its refresh policy
    /// against the scripted caches, fetches and lookups below. Without it no refresh is attempted.
    pub fn with_item_data(self) -> Self {
        self.items.enabled.store(true, Ordering::SeqCst);
        self
    }

    /// Gives the backend riven grading data, so the rivens module runs its refresh policy
    /// against it (see [`crate::rivens::fake::ScriptedRivenData`]). Without it nothing is fetched.
    pub fn with_riven_data(mut self, data: Arc<dyn RivenData>) -> Self {
        self.rivens = Some(data);
        self
    }

    /// The catalogue the cache holds at startup, fetched at `fetched_unix`.
    pub fn with_cached_catalog(self, index: Arc<CatalogIndex>, fetched_unix: u64) -> Self {
        *lock(&self.items.cached_catalog) = Some(CatalogRead {
            index: Some(index),
            source: CatalogLoadSource::StaleCache,
            fetched_unix,
            coverage: None,
        });
        self.with_item_data()
    }

    pub fn with_cached_relic_read(self, read: RelicCatalogRead) -> Self {
        *lock(&self.items.cached_relics) = Some(read);
        self.with_item_data()
    }

    pub fn with_cached_relic_catalog(self, index: RelicRewardIndex, fetched_unix: u64) -> Self {
        *lock(&self.items.cached_relics) = Some(RelicCatalogRead {
            index: Arc::new(index),
            source: CatalogLoadSource::StaleCache,
            fetched_unix,
            snapshot_date: None,
            requires_refresh: false,
        });
        self.with_item_data()
    }

    pub fn with_cached_prices(self, table: PriceTable) -> Self {
        *lock(&self.items.cached_prices) = Some(table);
        self.with_item_data()
    }

    /// Gives the fake a recipe cache and enables recipe refreshes.
    pub fn with_cached_recipes(self, read: CraftCatalogRead) -> Self {
        self.items.recipes_enabled.store(true, Ordering::SeqCst);
        *lock(&self.items.cached_recipes) = Some(read);
        self.with_item_data()
    }

    /// What the recipe source returns after a refresh.
    pub fn script_recipes(&self, result: Result<CraftCatalogRead, BackendError>) {
        self.items.recipes_enabled.store(true, Ordering::SeqCst);
        *lock(&self.items.recipes) = Some(result);
    }

    /// Fixes the clock item data staleness is judged by.
    pub fn with_clock(self, now_unix: u64) -> Self {
        self.set_clock(now_unix);
        self
    }

    pub fn set_clock(&self, now_unix: u64) {
        self.items.now.store(now_unix, Ordering::SeqCst);
    }

    /// What catalogue fetches return from now on.
    pub fn script_catalog(&self, result: Result<CatalogRead, BackendError>) {
        *lock(&self.items.catalog) = Some(result);
    }

    pub fn script_relic_catalog(&self, result: Result<RelicCatalogRead, BackendError>) {
        *lock(&self.items.relics) = Some(result);
    }

    /// What price dump downloads return from now on.
    pub fn script_price_dump(&self, result: Result<PriceTable, BackendError>) {
        *lock(&self.items.dump) = Some(result);
    }

    /// How many fetches of `kind` have started.
    pub fn fetch_count(&self, kind: ItemKind) -> usize {
        self.items.fetches[kind as usize].load(Ordering::SeqCst)
    }

    /// Makes item data fetches block until released or cancelled.
    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_fetches(&self, hold: bool) {
        self.items.hold_fetches.store(hold, Ordering::SeqCst);
    }

    /// Makes item-data workers panic instead of returning.
    #[cfg(any(test, feature = "test-support"))]
    pub fn panic_item_fetches(&self, panic: bool) {
        self.items.panic_fetches.store(panic, Ordering::SeqCst);
    }

    /// Makes price lookup workers panic instead of returning.
    #[cfg(any(test, feature = "test-support"))]
    pub fn panic_price_lookups(&self, panic: bool) {
        self.items.panic_lookup.store(panic, Ordering::SeqCst);
    }

    /// What a live lookup of `market_name` answers; unscripted names are unavailable.
    pub fn script_price(&self, market_name: &str, lookup: PriceLookup) {
        lock(&self.items.prices).insert(market_name.to_owned(), lookup);
    }

    /// The names looked up so far, in order.
    pub fn lookups(&self) -> Vec<String> {
        lock(&self.items.asked).clone()
    }

    /// Makes the lookup of `market_name` block until cleared (with `None`) or cancelled.
    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_lookup(&self, market_name: Option<&str>) {
        *lock(&self.items.hold_lookup) = market_name.map(str::to_owned);
    }

    /// The price table last saved, if any.
    pub fn saved_prices(&self) -> Option<PriceTable> {
        lock(&self.items.saved_prices).clone()
    }

    pub fn price_saves(&self) -> usize {
        self.items.price_saves.load(Ordering::SeqCst)
    }

    pub fn fail_price_saves(&self, fail: bool) {
        self.items.fail_price_saves.store(fail, Ordering::SeqCst);
    }

    pub fn with_keyring(mut self, keyring: Box<dyn SecretStore>) -> Self {
        self.secrets = FallbackSecrets::new(Ok(keyring));
        self
    }

    /// The transport market requests go through; by default every request fails as unreachable.
    pub fn with_market_transport(
        mut self,
        transport: impl MarketTransport + Send + Sync + 'static,
    ) -> Self {
        self.transport = Box::new(transport);
        self
    }

    /// The presence connector; by default a connection that commits what it is asked for.
    pub fn with_presence(mut self, presence: Arc<dyn PresenceConnector>) -> Self {
        self.presence = presence;
        self
    }

    /// Makes inventory reads block until cancelled, to exercise join-before-downgrade.
    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_inventory(&self, hold: bool) {
        self.hold_inventory.store(hold, Ordering::SeqCst);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn panic_inventory(&self, panic: bool) {
        self.panic_inventory.store(panic, Ordering::SeqCst);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_saves(&self, fail: bool) {
        self.fail_saves.store(fail, Ordering::SeqCst);
    }

    /// What the memory-access preflight reports from now on.
    pub fn set_memory_access(&self, access: MemoryAccess) {
        *lock(&self.memory_access) = access;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn inventory_running(&self) -> usize {
        self.inventory_running.load(Ordering::SeqCst)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn memory_access_calls(&self) -> usize {
        self.memory_access_calls.load(Ordering::SeqCst)
    }

    /// Monitors currently inside `run`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn monitors_running(&self) -> usize {
        self.monitors_running.load(Ordering::SeqCst)
    }

    /// The most monitors that were ever inside `run` at once.
    #[cfg(any(test, feature = "test-support"))]
    pub fn most_monitors_running(&self) -> usize {
        self.most_monitors_running.load(Ordering::SeqCst)
    }

    /// The sink of every monitor run so far, oldest first; a test sends scripted observations
    /// through it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn monitor_sinks(&self) -> Vec<ObservationSink> {
        lock(&self.sinks).clone()
    }

    pub fn saved_setup(&self) -> Option<PersistedSetup> {
        *lock(&self.setup)
    }

    pub fn backends(self: &Arc<Self>) -> Backends {
        Backends {
            access: Arc::clone(self) as _,
            inventory: Arc::clone(self) as _,
            market: Arc::clone(self) as _,
            monitor: Arc::clone(self) as _,
            worldstate: Arc::new(crate::worldstate::NoWorldstate),
            arbitrations: Arc::new(crate::arbitrations::NoArbitrations),
            reward_session: Arc::new(crate::reward_session::Unavailable),
            kiosk_poller: Arc::new(crate::kiosk_poller::Unavailable),
        }
    }
}

impl Default for FakeBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl AccessBackend for FakeBackend {
    fn load_setup(&self) -> Result<Option<PersistedSetup>, BackendError> {
        Ok(*lock(&self.setup))
    }

    fn save_setup(&self, setup: &PersistedSetup) -> Result<(), BackendError> {
        if self.fail_saves.load(Ordering::SeqCst) {
            return Err(BackendError::Store("fake save failure".into()));
        }
        *lock(&self.setup) = Some(*setup);
        Ok(())
    }

    fn memory_access(&self) -> MemoryAccess {
        self.memory_access_calls.fetch_add(1, Ordering::SeqCst);
        *lock(&self.memory_access)
    }
}

impl InventoryBackend for FakeBackend {
    fn load_saved_facts(
        &self,
    ) -> Result<Option<(i64, warframe_acquisition::MasteryFacts)>, BackendError> {
        Ok(lock(&self.saved_facts).clone())
    }
    fn load_saved_rivens(&self) -> Result<Option<crate::rivens::SavedRivens>, BackendError> {
        Ok(lock(&self.saved_rivens).clone())
    }

    fn save_rivens(
        &self,
        saved: crate::rivens::SavedRivens,
        _cancel: &CancelToken,
    ) -> Result<(), BackendError> {
        let mut current = lock(&self.saved_rivens);
        if current
            .as_ref()
            .is_none_or(|old| saved.revision > old.revision && (saved.complete || !old.complete))
        {
            *current = Some(saved);
        }
        Ok(())
    }
    fn load_saved(&self) -> Result<InventoryRead, BackendError> {
        Ok(self.saved.clone())
    }

    fn load_catalog(&self) -> Option<Arc<CatalogIndex>> {
        self.catalog.clone()
    }

    fn item_data(&self) -> Option<&dyn ItemData> {
        self.items
            .enabled
            .load(Ordering::SeqCst)
            .then_some(self as &dyn ItemData)
    }

    fn riven_data(&self) -> Option<&dyn RivenData> {
        self.rivens.as_deref()
    }

    fn acquire_inventory(&self, cancel: &CancelToken) -> Result<InventoryRead, BackendError> {
        assert!(
            !self.panic_inventory.load(Ordering::SeqCst),
            "fake inventory panic"
        );
        self.inventory_running.fetch_add(1, Ordering::SeqCst);
        let result = loop {
            if cancel.is_cancelled() {
                break Err(BackendError::Cancelled);
            }
            if !self.hold_inventory.load(Ordering::SeqCst) {
                break match lock(&self.game_failure).clone() {
                    Some(error) => Err(error),
                    None => Ok(lock(&self.game).clone()),
                };
            }
            thread::sleep(Duration::from_millis(1));
        };
        self.inventory_running.fetch_sub(1, Ordering::SeqCst);
        result
    }
}

impl FakeBackend {
    /// Counts a fetch of `kind` and waits while fetches are held.
    fn begin_fetch(&self, kind: ItemKind, cancel: &CancelToken) -> Result<(), BackendError> {
        self.items.fetches[kind as usize].fetch_add(1, Ordering::SeqCst);
        assert!(
            !self.items.panic_fetches.load(Ordering::SeqCst),
            "fake item fetch panic"
        );
        hold_while(cancel, 1, || self.items.hold_fetches.load(Ordering::SeqCst))
    }

    /// Counts a fetch of `kind`, then answers with the scripted result or `missing`.
    fn scripted_fetch<T: Clone>(
        &self,
        kind: ItemKind,
        cancel: &CancelToken,
        script: &Mutex<Option<Result<T, BackendError>>>,
        missing: &'static str,
    ) -> Result<T, BackendError> {
        self.begin_fetch(kind, cancel)?;
        lock(script)
            .clone()
            .unwrap_or_else(|| Err(BackendError::Unavailable(missing.into())))
    }
}

impl ItemData for FakeBackend {
    fn supports_recipes(&self) -> bool {
        self.items.recipes_enabled.load(Ordering::SeqCst)
    }

    fn cached_recipes(&self) -> Option<CraftCatalogRead> {
        lock(&self.items.cached_recipes).clone()
    }

    fn fetch_recipes(
        &self,
        _now: u64,
        cancel: &CancelToken,
    ) -> Result<CraftCatalogRead, BackendError> {
        self.scripted_fetch(
            ItemKind::Recipes,
            cancel,
            &self.items.recipes,
            "fake recipe fetch",
        )
    }

    fn now_unix(&self) -> u64 {
        match self.items.now.load(Ordering::SeqCst) {
            0 => platform::unix_now().unwrap_or(0),
            fixed => fixed,
        }
    }

    fn cached_catalog(&self) -> Option<CatalogRead> {
        lock(&self.items.cached_catalog).clone()
    }

    fn cached_relic_catalog(&self) -> Option<RelicCatalogRead> {
        lock(&self.items.cached_relics).clone()
    }

    fn cached_prices(&self) -> Option<PriceTable> {
        lock(&self.items.cached_prices).clone()
    }

    fn fetch_catalog(&self, _now: u64, cancel: &CancelToken) -> Result<CatalogRead, BackendError> {
        self.scripted_fetch(
            ItemKind::Catalog,
            cancel,
            &self.items.catalog,
            "fake catalogue fetch",
        )
    }

    fn fetch_relic_catalog(
        &self,
        _now: u64,
        cancel: &CancelToken,
    ) -> Result<RelicCatalogRead, BackendError> {
        self.scripted_fetch(
            ItemKind::Relics,
            cancel,
            &self.items.relics,
            "fake relic fetch",
        )
    }

    fn fetch_price_dump(
        &self,
        _now: u64,
        cancel: &CancelToken,
    ) -> Result<PriceTable, BackendError> {
        self.scripted_fetch(
            ItemKind::Prices,
            cancel,
            &self.items.dump,
            "fake dump fetch",
        )
    }

    fn save_prices(&self, table: &PriceTable) -> Result<(), BackendError> {
        if self.items.fail_price_saves.load(Ordering::SeqCst) {
            return Err(BackendError::Store("fake price save failure".into()));
        }
        self.items.price_saves.fetch_add(1, Ordering::SeqCst);
        *lock(&self.items.saved_prices) = Some(table.clone());
        Ok(())
    }

    fn lookup_price(&self, market_name: &str, cancel: &CancelToken) -> PriceLookup {
        assert!(
            !self.items.panic_lookup.load(Ordering::SeqCst),
            "fake price lookup panic"
        );
        lock(&self.items.asked).push(market_name.to_owned());
        let held = || lock(&self.items.hold_lookup).as_deref() == Some(market_name);
        if hold_while(cancel, 1, held).is_err() {
            return PriceLookup::Unavailable;
        }
        lock(&self.items.prices)
            .get(market_name)
            .copied()
            .unwrap_or(PriceLookup::Unavailable)
    }
}

impl MarketBackend for FakeBackend {
    fn secrets(&self) -> &dyn SecretStore {
        &self.secrets
    }

    fn secrets_note(&self) -> Option<String> {
        self.secrets.fallback_reason()
    }

    fn transport(&self) -> &dyn MarketTransport {
        &*self.transport
    }

    fn presence(&self) -> &dyn PresenceConnector {
        &*self.presence
    }
}

impl MonitorBackend for FakeBackend {
    /// Idles until cancelled; tests send observations through `Self::monitor_sinks`.
    fn run(&self, sink: ObservationSink, cancel: &CancelToken) {
        let running = self.monitors_running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most_monitors_running
            .fetch_max(running, Ordering::SeqCst);
        lock(&self.sinks).push(sink);
        while !cancel.is_cancelled() {
            thread::sleep(Duration::from_millis(1));
        }
        self.monitors_running.fetch_sub(1, Ordering::SeqCst);
    }
}
