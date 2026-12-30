//! Production inventory and item-data backends. Item data reads local caches and makes network
//! requests only when requested; inventory reads use the local store and game acquisition.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::time::SystemTime;

use local_store::{SnapshotInstant, SnapshotMeta, SqliteStore};
#[cfg(target_os = "linux")]
use warframe_acquisition::LinuxProc;
#[cfg(windows)]
use warframe_acquisition::WindowsProc;
use warframe_acquisition::{
    AcquisitionError, AcquisitionFailure, CatalogCache, CatalogCacheError, CatalogFetch,
    CatalogLoadSource, CatalogSource, CollectionPriceCache, CollectionPriceSource,
    InventoryAcquirer, InventoryAuthorization, InventoryHttpTransport, InventoryTransport,
    MarketPriceSource, MemoryReader, PriceFetch, PriceLookup, PriceTable, ProcessDiscovery,
    RelicCatalogCache, RelicCatalogSource, RelicsRunHttp, WarframeMarketHttp, WfcdCatalogHttp,
    latest_dump,
};

use crate::rivens::LiveRivenData;
use net::{MARKET_MIN_GAP, RequestPacer};
use runtime::CancelToken;
use runtime::collection::{
    CatalogRead, CollectionRow, InventoryBackend, InventoryRead, ItemData, RelicCatalogRead,
};
use runtime::rivens::RivenData;
use runtime::{BackendError, BackendIssue};
use runtime::{StoreCallError, StoreThread};

mod data;
mod history_transfer;
mod profiles;
mod public_catalog_load;
mod public_read;
use profiles::ManagedProfiles;
mod saved_facts;

use public_catalog_load::HeldCatalog;
use public_read::{CancellableCatalog, open_catalog, public_read};

mod cancellation;
use cancellation::{BoxedTransport, CancellableMemory, profile_lock};
mod catalog_sources;
use catalog_sources::item_attempt_name;
use catalog_sources::{
    CancellableDump, CancellableRelics, Unavailable, relic_cache_requires_upgrade,
};

pub struct LiveItemData {
    catalog: CatalogCache,
    catalog_lock: Mutex<Option<HeldCatalog>>,
    recipes: crate::crafting::RecipeSource,
    public_catalog: crate::public_catalog::PublicCatalogSource,
    recipes_enabled: bool,
    freshness_dir: PathBuf,
    relics: RelicCatalogCache,
    prices: CollectionPriceCache,
    catalog_source: Arc<dyn CatalogSource + Send + Sync>,
    relic_source: Arc<dyn RelicCatalogSource + Send + Sync>,
    dump_source: Arc<dyn CollectionPriceSource + Send + Sync>,
    market: Arc<dyn MarketPriceSource + Send + Sync>,
    pacer: RequestPacer,
    offline: bool,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl LiveItemData {
    /// `catalog_dir` holds the catalogue and relic catalogue generations; `prices_dir` the parsed
    /// price table.
    pub fn new(catalog_dir: impl Into<PathBuf>, prices_dir: impl Into<PathBuf>) -> Self {
        let catalog_dir = catalog_dir.into();
        Self::with_parts(
            catalog_dir.clone(),
            prices_dir.into(),
            WfcdCatalogHttp::new().map_or_else(
                |_| Arc::new(Unavailable) as Arc<dyn CatalogSource + Send + Sync>,
                |http| Arc::new(http),
            ),
            crate::public_relics::PublicRelics::new(catalog_dir).map_or_else(
                || Arc::new(Unavailable) as Arc<dyn RelicCatalogSource + Send + Sync>,
                |http| Arc::new(http),
            ),
            RelicsRunHttp::new().map_or_else(
                || Arc::new(Unavailable) as Arc<dyn CollectionPriceSource + Send + Sync>,
                |http| Arc::new(http),
            ),
            WarframeMarketHttp::new().map_or_else(
                || Arc::new(Unavailable) as Arc<dyn MarketPriceSource + Send + Sync>,
                |http| Arc::new(http),
            ),
        )
    }

    fn with_parts(
        catalog_dir: PathBuf,
        prices_dir: PathBuf,
        catalog_source: Arc<dyn CatalogSource + Send + Sync>,
        relic_source: Arc<dyn RelicCatalogSource + Send + Sync>,
        dump_source: Arc<dyn CollectionPriceSource + Send + Sync>,
        market: Arc<dyn MarketPriceSource + Send + Sync>,
    ) -> Self {
        Self {
            catalog: CatalogCache::new(catalog_dir.clone()),
            recipes: crate::crafting::RecipeSource::new(catalog_dir.clone()),
            public_catalog: crate::public_catalog::PublicCatalogSource::new(catalog_dir.clone()),
            recipes_enabled: true,
            catalog_lock: Mutex::new(None),
            freshness_dir: catalog_dir.clone(),
            relics: RelicCatalogCache::new(catalog_dir),
            prices: CollectionPriceCache::new(prices_dir),
            catalog_source,
            relic_source,
            dump_source,
            market,
            pacer: RequestPacer::new(),
            offline: false,
            clock: Arc::new(|| platform::unix_now().unwrap_or(0)),
        }
    }

    /// The caches with no way to the network: every fetch and lookup is unavailable at once. What
    /// is cached is still read; for a run that must stay offline (the CLI's `--offline`).
    pub fn offline(catalog_dir: impl Into<PathBuf>, prices_dir: impl Into<PathBuf>) -> Self {
        let mut data = Self::with_parts(
            catalog_dir.into(),
            prices_dir.into(),
            Arc::new(Unavailable),
            Arc::new(Unavailable),
            Arc::new(Unavailable),
            Arc::new(Unavailable),
        );
        data.offline = true;
        data
    }

    /// The same caches over other sources; for tests, which never touch the network.
    pub fn with_sources(
        mut self,
        catalog: impl CatalogSource + Send + Sync + 'static,
        relics: impl RelicCatalogSource + Send + Sync + 'static,
        dump: impl CollectionPriceSource + Send + Sync + 'static,
        market: impl MarketPriceSource + Send + Sync + 'static,
    ) -> Self {
        self.recipes_enabled = false;
        self.catalog_source = Arc::new(catalog);
        self.relic_source = Arc::new(relics);
        self.dump_source = Arc::new(dump);
        self.market = Arc::new(market);
        self
    }

    /// Overrides the clock used for attempt and completion timestamps.
    pub fn with_clock(mut self, clock: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// Shares the process-wide warframe.market request clock, so a lookup here and an
    /// authenticated request elsewhere draw from one three-per-second budget.
    pub fn with_pacer(mut self, pacer: RequestPacer) -> Self {
        self.pacer = pacer;
        self
    }
    fn fetch_catalog_inner(
        &self,
        now_unix: u64,
        cancel: &CancelToken,
        report: Option<&dyn Fn(runtime::collection::CatalogObservation)>,
        reuse: bool,
    ) -> Result<(CatalogRead, bool), BackendError> {
        use runtime::collection::{CatalogObservation, DatasetAttempt, ItemKind};
        let mut guard = loop {
            LiveInventory::check(cancel)?;
            match self.catalog_lock.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::Poisoned(error)) => break error.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    if !cancel.sleep(Duration::from_millis(25)) {
                        return Err(BackendError::Cancelled);
                    }
                }
            }
        };
        LiveInventory::check(cancel)?;
        let previous = self.cached_attempt(ItemKind::Catalog);
        if reuse && previous.is_some_and(|attempt| attempt.failed) {
            // Inventory must not bypass the runtime scheduler's longer backoff.
            if let Some(read) = self.cached_catalog_locked(&mut guard) {
                return Ok((read, true));
            }
            return Err(BackendError::Catalog(
                "no item catalogue is available; retry is pending".into(),
            ));
        }
        if reuse
            && let Some(read) = guard.as_ref().and_then(HeldCatalog::upgrade)
            && read.source == CatalogLoadSource::Network
            && !runtime::collection::catalog_is_stale(
                Some(read.fetched_unix),
                self.now_unix().max(now_unix),
            )
        {
            return Ok((read, true));
        }
        let now_unix = if report.is_some() {
            self.now_unix().max(now_unix)
        } else {
            now_unix
        };
        let now_unix = previous.map_or(now_unix, |previous| now_unix.max(previous.at_unix));
        let sequence = report
            .filter(|_| self.network_available())
            .map(|_| runtime::collection::next_catalog_attempt());
        if let (Some(sequence), Some(report)) = (sequence, report) {
            report(CatalogObservation::Started {
                at_unix: now_unix,
                sequence,
            });
        }
        let result = self.load_combined_catalog(now_unix, cancel);
        if cancel.is_cancelled() {
            if let (Some(sequence), Some(report)) = (sequence, report) {
                report(CatalogObservation::Cancelled { sequence });
            }
            return Err(BackendError::Cancelled);
        }
        if let Ok(read) = &result {
            let retain_held = guard
                .as_ref()
                .and_then(HeldCatalog::upgrade)
                .is_some_and(|held| {
                    held.fetched_unix > read.fetched_unix
                        || (held.fetched_unix == read.fetched_unix
                            && read.source == CatalogLoadSource::StaleCache)
                });
            if !retain_held {
                *guard = HeldCatalog::from_read(read);
            }
        }
        if self.network_available() {
            let failed = !result.as_ref().is_ok_and(|read| {
                read.source == CatalogLoadSource::Network && read.index.is_some()
            });
            let attempt = DatasetAttempt {
                at_unix: now_unix,
                failed,
            };
            self.save_attempt(ItemKind::Catalog, attempt);
            if let (Some(sequence), Some(report)) = (sequence, report) {
                report(CatalogObservation::Finished {
                    sequence,
                    attempt,
                    read: result.as_ref().ok().cloned(),
                    error: result.as_ref().err().map(ToString::to_string),
                });
            }
        }
        result.map(|read| (read, false))
    }
    fn cached_catalog_locked(&self, guard: &mut Option<HeldCatalog>) -> Option<CatalogRead> {
        if let Some(mut read) = guard.as_ref().and_then(HeldCatalog::upgrade) {
            read.source = CatalogLoadSource::StaleCache;
            return Some(read);
        }
        let cached = self.catalog.load_cached().ok();
        let mut fetched_unix = cached.as_ref().map_or(0, |load| load.fetched_unix());
        let has_catalog = cached.is_some();
        let mut index = cached.map_or_else(warframe_acquisition::CatalogIndex::default, |load| {
            load.into_index()
        });
        let public_fetched = self
            .recipes_enabled
            .then(|| self.public_catalog.apply_cached(&mut index))
            .flatten();
        if !has_catalog && public_fetched.is_none() {
            return None;
        }
        if self.recipes_enabled && (!self.offline || public_fetched.is_some()) {
            fetched_unix = public_fetched
                .as_ref()
                .filter(|read| self.offline || read.supplements_checked)
                .filter(|_| {
                    !has_catalog || self.now_unix().saturating_sub(fetched_unix) < 7 * 24 * 3600
                })
                .map_or(0, |read| read.fetched_unix);
        }
        let read = CatalogRead {
            index: Some(Arc::new(index)),
            source: CatalogLoadSource::StaleCache,
            fetched_unix,
            coverage: public_fetched.map(|read| read.coverage),
        };
        *guard = HeldCatalog::from_read(&read);
        Some(read)
    }
}

fn catalog_error(error: CatalogCacheError) -> BackendError {
    BackendError::Catalog(BackendIssue::with_source(error.to_string(), error))
}

impl ItemData for LiveItemData {
    fn supports_recipes(&self) -> bool {
        self.recipes_enabled
    }

    fn cached_recipes(&self) -> Option<runtime::collection::CraftCatalogRead> {
        self.recipes.cached()
    }

    fn fetch_recipes(
        &self,
        now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<runtime::collection::CraftCatalogRead, BackendError> {
        if self.offline {
            return Err(BackendError::Unavailable("this run is offline".into()));
        }
        self.recipes.fetch(now_unix, cancel)
    }

    fn now_unix(&self) -> u64 {
        (self.clock)()
    }

    fn network_available(&self) -> bool {
        !self.offline
    }

    fn cached_attempt(
        &self,
        kind: runtime::collection::ItemKind,
    ) -> Option<runtime::collection::DatasetAttempt> {
        crate::dataset_freshness::load(&self.freshness_dir, item_attempt_name(kind))
    }

    fn save_attempt(
        &self,
        kind: runtime::collection::ItemKind,
        attempt: runtime::collection::DatasetAttempt,
    ) {
        crate::dataset_freshness::save(&self.freshness_dir, item_attempt_name(kind), attempt);
    }

    fn cached_catalog(&self) -> Option<CatalogRead> {
        let mut guard = self
            .catalog_lock
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.cached_catalog_locked(&mut guard)
    }

    fn cached_relic_catalog(&self) -> Option<RelicCatalogRead> {
        let load = self.relics.load_cached().ok()?;
        let snapshot_date = load.snapshot_date().map(str::to_owned);
        let fetched_unix = load.fetched_unix();
        let requires_refresh = relic_cache_requires_upgrade(
            self.relic_source.snapshot_date(),
            snapshot_date.as_deref(),
        );
        Some(RelicCatalogRead {
            index: Arc::new(load.into_index()),
            source: CatalogLoadSource::StaleCache,
            fetched_unix,
            snapshot_date,
            requires_refresh,
        })
    }

    fn cached_prices(&self) -> Option<PriceTable> {
        self.prices.load_cached()
    }

    fn fetch_catalog(
        &self,
        now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<CatalogRead, BackendError> {
        self.fetch_catalog_inner(now_unix, cancel, None, false)
            .map(|(read, _)| read)
    }

    fn fetch_catalog_tracked(
        &self,
        now_unix: u64,
        cancel: &CancelToken,
        report: &dyn Fn(runtime::collection::CatalogObservation),
    ) -> Result<CatalogRead, BackendError> {
        self.fetch_catalog_inner(now_unix, cancel, Some(report), false)
            .map(|(read, _)| read)
    }

    fn fetch_relic_catalog(
        &self,
        _now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<RelicCatalogRead, BackendError> {
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let load = self.relics.load_with_clock(
            &CancellableRelics {
                source: Arc::clone(&self.relic_source),
                cancel,
            },
            &|| self.now_unix(),
        );
        LiveInventory::check(cancel)?;
        let load = load.map_err(catalog_error)?;
        let source = load.source();
        let fetched_unix = load.fetched_unix();
        let snapshot_date = load.snapshot_date().map(str::to_owned);
        let requires_refresh = relic_cache_requires_upgrade(
            self.relic_source.snapshot_date(),
            snapshot_date.as_deref(),
        );
        Ok(RelicCatalogRead {
            index: Arc::new(load.into_index()),
            source,
            fetched_unix,
            snapshot_date,
            requires_refresh,
        })
    }

    fn fetch_price_dump(
        &self,
        now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<PriceTable, BackendError> {
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let result = latest_dump(
            &CancellableDump {
                source: Arc::clone(&self.dump_source),
                cancel,
            },
            now_unix,
        );
        LiveInventory::check(cancel)?;
        result
            .map(|mut table| {
                table.set_fetched_unix(now_unix);
                table
            })
            .map_err(|_| {
                BackendError::Unavailable("No warframe.market price dump could be read".into())
            })
    }

    fn save_prices(&self, table: &PriceTable) -> Result<(), BackendError> {
        self.prices
            .store_table(table)
            .map_err(|_| BackendError::Store("the price table could not be saved".into()))
    }

    fn lookup_price(&self, market_name: &str, cancel: &CancelToken) -> PriceLookup {
        if cancel.is_cancelled() {
            return PriceLookup::Unavailable;
        }
        if !self
            .pacer
            .take_slot_with(MARKET_MIN_GAP, |duration| cancel.sleep(duration))
        {
            return PriceLookup::Unavailable;
        }
        let source = Arc::clone(&self.market);
        let name = market_name.to_owned();
        public_read(cancel, move || source.lowest_sell(&name)).unwrap_or(PriceLookup::Unavailable)
    }
}

/// Where inventory reads get their game process: discovery and memory in one object.
trait GameAccess: ProcessDiscovery + MemoryReader {}

impl<T: ProcessDiscovery + MemoryReader> GameAccess for T {}

/// Builds a fresh process accessor for each read, so nothing (open files, a ranked process) is
/// carried over from one read to the next.
#[cfg(test)]
type AccessFactory = Box<dyn Fn() -> Box<dyn GameAccess> + Send + Sync>;

#[cfg(test)]
type TransportFactory = Box<
    dyn Fn() -> Result<Box<dyn InventoryTransport + Send + Sync>, AcquisitionError> + Send + Sync,
>;

/// No game access on a system that has no backend: every read finds no game running.
#[cfg(not(any(target_os = "linux", windows)))]
struct NoGame;

#[cfg(not(any(target_os = "linux", windows)))]
impl ProcessDiscovery for NoGame {
    fn discover(&self) -> Result<Option<warframe_acquisition::GameProcess>, AcquisitionError> {
        Ok(None)
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
impl MemoryReader for NoGame {
    fn readable_regions(
        &self,
        _process: &warframe_acquisition::GameProcess,
    ) -> Result<Vec<warframe_acquisition::ReadableRegion>, AcquisitionError> {
        Err(AcquisitionError::ProcessDiscoveryFailed)
    }

    fn read_at(
        &self,
        _process: &warframe_acquisition::GameProcess,
        _address: u64,
        _buffer: &mut [u8],
    ) -> Result<usize, AcquisitionError> {
        Err(AcquisitionError::ProcessDiscoveryFailed)
    }
}

fn platform_access() -> Box<dyn GameAccess> {
    #[cfg(target_os = "linux")]
    {
        Box::new(LinuxProc::new())
    }
    #[cfg(windows)]
    {
        Box::new(WindowsProc::new())
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        Box::new(NoGame)
    }
}

fn platform_transport() -> Result<Box<dyn InventoryTransport + Send + Sync>, AcquisitionError> {
    InventoryHttpTransport::new()
        .map(|transport| Box::new(transport) as Box<dyn InventoryTransport + Send + Sync>)
}

const STORE_UNREADABLE: &str = "the saved collection could not be read";
const STORE_UNWRITABLE: &str = "the inventory could not be saved";
const STORE_CLOSED: &str = "the local store stopped";

fn store_call_error(error: StoreCallError) -> BackendError {
    let message = match error {
        StoreCallError::Closed => STORE_CLOSED,
        StoreCallError::Panicked => "a local store operation failed unexpectedly",
    };
    BackendError::Store(BackendIssue::with_source(message, error))
}

/// [`StoreThread`] owns saved snapshots. A worker reads [`LiveItemData`]'s catalogue cache,
/// so `load_catalog` returns `None`. Acquisition saves the snapshot before returning and checks
/// cancellation between stages. An in-flight request runs to completion or timeout.
pub struct LiveInventory {
    store: Arc<StoreThread<SqliteStore>>,
    account_database: Option<PathBuf>,
    items: Arc<LiveItemData>,
    rivens: Option<Arc<LiveRivenData>>,
    access: Arc<dyn Fn() -> Box<dyn GameAccess> + Send + Sync>,
    transport: Arc<
        dyn Fn() -> Result<Box<dyn InventoryTransport + Send + Sync>, AcquisitionError>
            + Send
            + Sync,
    >,
    storage_leases: Arc<Vec<std::fs::File>>,
    profiles: Option<Arc<ManagedProfiles>>,
    profile_id: Option<u32>,
    saved_copy: Option<ring::hmac::Key>,
}

impl LiveInventory {
    /// Opens the database at `database` (creating or migrating it) and serves `items`.
    pub fn open(database: &Path, items: LiveItemData) -> Result<Self, BackendError> {
        let store = SqliteStore::open(database).map_err(|error| {
            BackendError::Store(BackendIssue::with_source(
                "the local store could not be opened",
                error,
            ))
        })?;
        Self::with_store(store, items)
    }

    /// Serves `items` over an already open store, for the real game and network.
    pub fn with_store(store: SqliteStore, items: LiveItemData) -> Result<Self, BackendError> {
        let account_database = store.database_path().map(PathBuf::from);
        let store = StoreThread::spawn(store).map_err(|error| {
            BackendError::Store(BackendIssue::with_source(
                "the store thread could not start",
                error,
            ))
        })?;
        Ok(Self {
            store: Arc::new(store),
            account_database,
            items: Arc::new(items),
            rivens: None,
            access: Arc::new(platform_access),
            transport: Arc::new(platform_transport),
            storage_leases: Arc::new(Vec::new()),
            profiles: None,
            profile_id: None,
            saved_copy: None,
        })
    }

    /// Serves riven grading data (DE's export and the community sheet) as well.
    #[must_use]
    pub fn with_rivens(mut self, rivens: LiveRivenData) -> Self {
        self.rivens = Some(Arc::new(rivens));
        self
    }

    /// Reads the game's process information from `root` instead of `/proc`, so a test never looks
    /// at a real game. Linux only; elsewhere the root is ignored.
    #[must_use]
    pub fn with_proc_root(self, root: impl Into<PathBuf>) -> Self {
        #[cfg(target_os = "linux")]
        {
            let root = root.into();
            Self {
                access: Arc::new(move || Box::new(LinuxProc::at(root.clone()))),
                ..self
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = root;
            self
        }
    }

    /// Replaces the game access and the inventory transport; for tests, which never touch a
    /// running game or the network.
    #[cfg(test)]
    fn with_game(mut self, access: AccessFactory, transport: TransportFactory) -> Self {
        self.access = Arc::from(access);
        self.transport = Arc::from(transport);
        self
    }

    fn check(cancel: &CancelToken) -> Result<(), BackendError> {
        if cancel.is_cancelled() {
            Err(BackendError::Cancelled)
        } else {
            Ok(())
        }
    }
}

impl InventoryBackend for LiveInventory {
    fn manages_profiles(&self) -> bool {
        self.profiles.is_some()
    }
    fn market_pair_key(&self, market_identity: &str) -> Option<[u8; 32]> {
        self.derive_market_pair_key(market_identity)
    }
    fn profile_id(&self) -> Option<u32> {
        self.profile_id
    }
    fn profile_ids(&self) -> Result<Vec<u32>, BackendError> {
        self.managed_profile_ids()
    }
    fn latest_saved_profile(&self, cancel: &CancelToken) -> Result<Option<u32>, BackendError> {
        self.managed_latest_saved_profile(cancel)
    }
    fn open_saved_profile(
        &self,
        id: u32,
    ) -> Result<runtime::collection::ProfileBinding, BackendError> {
        self.managed_open_saved_profile(id)
    }
    fn load_saved_facts(
        &self,
    ) -> Result<Option<(i64, warframe_acquisition::MasteryFacts)>, BackendError> {
        if self.profiles.is_some() && self.profile_id.is_none() {
            return Ok(None);
        }
        if !self.account_storage_is_private() {
            return Err(BackendError::Store(
                "private account evidence is unavailable".into(),
            ));
        }
        let data = self
            .store
            .call(|store| store.load_collection_facts_with_extra())
            .map_err(store_call_error)?
            .map_err(|_| BackendError::Store("saved account evidence could not be read".into()))?;
        Ok(data.and_then(saved_facts::decode))
    }
    fn load_saved_rivens(&self) -> Result<Option<runtime::rivens::SavedRivens>, BackendError> {
        if self.profiles.is_some() && self.profile_id.is_none() {
            return Ok(None);
        }
        if !self.account_storage_is_private() {
            return Err(BackendError::Store("saved Rivens are unavailable".into()));
        }
        let bytes = self
            .store
            .call(|store| store.load_rivens())
            .map_err(store_call_error)?
            .map_err(|_| BackendError::Store("saved Rivens could not be read".into()))?;
        Ok(bytes
            .and_then(|bytes| serde_json::from_slice::<runtime::rivens::SavedRivens>(&bytes).ok())
            .filter(runtime::rivens::SavedRivens::is_valid))
    }

    fn save_rivens(
        &self,
        snapshot: runtime::rivens::SavedRivens,
        _cancel: &CancelToken,
    ) -> Result<(), BackendError> {
        data::save_rivens(self, snapshot)
    }
    fn load_data(&self) -> Result<runtime::data::DataSlice, BackendError> {
        if self.profiles.is_some() && self.profile_id.is_none() {
            return Ok(Default::default());
        }
        data::load_data(self)
    }
    fn record_data_trade(&self, trade: runtime::data::Trade) -> Result<bool, BackendError> {
        data::record_data_trade(self, trade)
    }
    fn record_data_relic(
        &self,
        opening: runtime::data::RelicOpening,
    ) -> Result<bool, BackendError> {
        data::record_data_relic(self, opening)
    }
    fn remove_manual_trade(&self, id: String) -> Result<bool, BackendError> {
        data::remove_manual_trade(self, id)
    }
    fn import_history(
        &self,
        history: runtime::data::History,
    ) -> Result<runtime::data::ImportReport, BackendError> {
        data::import_history(self, history)
    }
    fn preview_history(
        &self,
        path: PathBuf,
    ) -> Result<(runtime::data::HistoryFile, runtime::data::ImportReport), BackendError> {
        data::preview_history(self, path)
    }
    fn export_history(
        &self,
        path: PathBuf,
        partners: bool,
        cancel: &CancelToken,
    ) -> Result<(), BackendError> {
        let slice = data::load_data(self)?;
        history_transfer::export(&slice, &path, partners, cancel)
    }
    fn load_saved(&self) -> Result<InventoryRead, BackendError> {
        let (collection, meta, saved_audit_id) = self
            .store
            .call(|store| store.load_collection_with_audit())
            .map_err(store_call_error)?
            .map_err(|error| {
                BackendError::Store(BackendIssue::with_source(STORE_UNREADABLE, error))
            })?;
        Ok(InventoryRead {
            rows: collection.entries().map(CollectionRow::from).collect(),
            meta,
            saved_audit_id,
            ..InventoryRead::default()
        })
    }

    fn acquire_inventory(&self, cancel: &CancelToken) -> Result<InventoryRead, BackendError> {
        let mut read = self.acquire_inventory_tracked(cancel, &|_| {})?;
        Self::check(cancel)?;
        if self.manages_profiles() {
            return Ok(read);
        }
        if let (Some(snapshot), Some(meta)) = (read.pending_snapshot.take(), read.meta.clone()) {
            let revision = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .ok()
                .and_then(|duration| u64::try_from(duration.as_nanos()).ok())
                .unwrap_or_default();
            let target: &dyn InventoryBackend = read
                .profile
                .as_ref()
                .map_or(self as &dyn InventoryBackend, |binding| binding.0.as_ref());
            read.account_save_failed =
                !target.save_accepted_inventory(snapshot, meta, read.facts.clone(), revision)?;
        }
        Ok(read)
    }

    fn save_accepted_inventory(
        &self,
        snapshot: runtime::collection::InventorySnapshot,
        meta: SnapshotMeta,
        facts: Option<warframe_acquisition::MasteryFacts>,
        revision: u64,
    ) -> Result<bool, BackendError> {
        if self.profiles.is_some() && self.profile_id.is_none() {
            return Err(BackendError::Refused("account profile is unavailable"));
        }
        data::save_accepted_inventory(self, snapshot, meta, facts, revision)
    }

    fn acquire_inventory_tracked(
        &self,
        cancel: &CancelToken,
        report: &dyn Fn(runtime::collection::CatalogObservation),
    ) -> Result<InventoryRead, BackendError> {
        if self.items.offline {
            return Err(BackendError::Unavailable("this run is offline".into()));
        }
        Self::check(cancel)?;
        let observed_at = SnapshotInstant::from_system_time(SystemTime::now())
            .map_err(|_| BackendError::Unavailable("the system clock is not plausible".into()))?;
        let now = u64::try_from(observed_at.unix_seconds()).unwrap_or_default();

        let (catalog, reused) = self
            .items
            .fetch_catalog_inner(now, cancel, Some(report), true)?;
        let Some(index) = catalog.index.clone() else {
            return Err(BackendError::Catalog(
                "no item catalogue is available".into(),
            ));
        };
        Self::check(cancel)?;

        let transport = (self.transport)().map_err(AcquisitionFailure::from_error)?;
        let game = (self.access)();
        let memory = CancellableMemory {
            game: &*game,
            cancel,
        };
        let acquirer =
            InventoryAcquirer::new(&*game, memory, BoxedTransport(transport, cancel.clone()));
        let (result, profile) = if let Some(managed) = &self.profiles {
            let mut guard = profile_lock(&managed.manager, cancel)?;
            Self::check(cancel)?;
            if guard.is_none() {
                *guard = Some(
                    crate::account_profiles::ProfileManager::open_with_lease(&managed.root, None)
                        .map_err(|e| BackendError::Store(e.to_string().into()))?,
                );
            }
            let acquired = guard.as_mut().unwrap().acquire(&acquirer, &index);
            Self::check(cancel)?;
            let (result, id, path) = acquired.map_err(|error| match error {
                crate::account_profiles::ProfileError::Acquisition(failure) => {
                    BackendError::from(failure)
                }
                other => BackendError::Store(other.to_string().into()),
            })?;
            Self::check(cancel)?;
            (result, Some(self.bound(id, &path, None)?))
        } else {
            let acquired = acquirer.acquire(&index);
            Self::check(cancel)?;
            (acquired.map_err(BackendError::from)?, None)
        };
        Self::check(cancel)?;

        let meta = SnapshotMeta::new(observed_at, "unknown".into(), "warframe-memory".into())
            .map_err(|error| {
                BackendError::Store(BackendIssue::with_source(STORE_UNWRITABLE, error))
            })?;
        let mut read = InventoryRead::from_acquisition(&result, meta, Some(catalog));
        read.catalog_reused = reused;
        read.profile = profile;
        Ok(read)
    }

    fn item_data(&self) -> Option<&dyn ItemData> {
        Some(self.items.as_ref())
    }

    fn riven_data(&self) -> Option<&dyn RivenData> {
        self.rivens
            .as_ref()
            .map(|rivens| rivens.as_ref() as &dyn RivenData)
    }
}
#[cfg(test)]
mod tests {
    mod accounts;
    mod reuse;
    use std::io::{self, Read};
    use std::sync::mpsc;
    use std::thread;

    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const CATALOG: &[u8] = br#"[{"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Braton","name":"Braton","type":"Rifle","category":"Primary","masterable":true}]"#;
    const RELICS: &[u8] = br#"[{"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionAxiA1Bronze","rewards":[{"item":{"name":"Lex Prime Barrel"}}]}]"#;

    /// Answers once per entry in `scripted`, then reports unavailable; counts every request.
    struct Scripted {
        catalog: Mutex<Vec<Result<Vec<u8>, CatalogFetch>>>,
        requests: Arc<AtomicUsize>,
    }

    impl CatalogSource for Scripted {
        fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
            self.requests.fetch_add(1, Ordering::SeqCst);
            self.catalog
                .lock()
                .unwrap()
                .pop()
                .unwrap_or(Err(CatalogFetch::Unavailable))
        }
    }

    struct Relics(Result<Vec<u8>, CatalogFetch>);

    impl RelicCatalogSource for Relics {
        fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
            self.0.clone()
        }
    }

    #[test]
    fn cancellable_relic_cache_uses_stream_and_stops_after_cancel() {
        struct StreamOnly;
        impl RelicCatalogSource for StreamOnly {
            fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
                panic!("buffered fetch used")
            }
            fn open(&self) -> Result<Box<dyn Read + Send>, CatalogFetch> {
                Ok(Box::new(std::io::Cursor::new(RELICS)))
            }
        }
        let cancel = CancelToken::new();
        let source = CancellableRelics {
            source: Arc::new(StreamOnly),
            cancel: &cancel,
        };
        let dir = tempfile::tempdir().unwrap();
        let loaded = RelicCatalogCache::new(dir.path())
            .load(&source, 42)
            .unwrap();
        assert_eq!(loaded.index().tables().len(), 1);
        let mut body = source.open().unwrap();
        cancel.cancel();
        assert!(body.read(&mut [0; 8]).is_err());
        assert!(source.open().is_err());
    }

    struct Dumps(Vec<(String, Vec<u8>)>);

    impl CollectionPriceSource for Dumps {
        fn fetch(&self, date: &str) -> Result<Vec<u8>, PriceFetch> {
            self.0
                .iter()
                .find(|(d, _)| d == date)
                .map(|(_, bytes)| bytes.clone())
                .ok_or(PriceFetch::Missing)
        }
    }

    struct Market(PriceLookup);

    impl MarketPriceSource for Market {
        fn lowest_sell(&self, _name: &str) -> PriceLookup {
            self.0
        }
    }

    fn live(
        dir: &std::path::Path,
        catalog: Vec<Result<Vec<u8>, CatalogFetch>>,
        requests: &Arc<AtomicUsize>,
    ) -> LiveItemData {
        LiveItemData::new(dir.join("catalog"), dir).with_sources(
            Scripted {
                catalog: Mutex::new(catalog),
                requests: Arc::clone(requests),
            },
            Relics(Ok(RELICS.to_vec())),
            Dumps(Vec::new()),
            Market(PriceLookup::Priced(7)),
        )
    }

    #[test]
    fn nothing_is_cached_in_an_empty_directory() {
        let dir = tempfile::tempdir().unwrap();
        let data = live(dir.path(), Vec::new(), &Arc::default());
        assert!(data.cached_catalog().is_none());
        assert!(data.cached_relic_catalog().is_none());
        assert!(data.cached_prices().is_none());
    }

    #[test]
    fn a_fetched_catalogue_is_saved_and_read_back_with_its_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let requests = Arc::default();
        let data = live(dir.path(), vec![Ok(CATALOG.to_vec())], &requests).with_clock(|| 1_009);

        let fetched = data.fetch_catalog(1_000, &CancelToken::new()).unwrap();
        assert_eq!(fetched.source, CatalogLoadSource::Network);
        assert_eq!(fetched.fetched_unix, 1_009);

        let cached = data.cached_catalog().expect("saved by the fetch");
        assert_eq!(cached.fetched_unix, 1_009);
        assert!(
            cached
                .index
                .unwrap()
                .resolve("/Lotus/Weapons/Tenno/Rifle/Braton")
                .is_some()
        );
    }

    #[test]
    fn a_failed_fetch_falls_back_to_the_saved_catalogue_and_without_one_reports_a_catalog_error() {
        let dir = tempfile::tempdir().unwrap();
        let requests = Arc::default();
        let data = live(
            dir.path(),
            vec![Err(CatalogFetch::Unavailable), Ok(CATALOG.to_vec())],
            &requests,
        )
        .with_clock(|| 1_000);
        let cancel = CancelToken::new();

        let first = data.fetch_catalog(1_000, &cancel).unwrap();
        assert_eq!(first.source, CatalogLoadSource::Network);
        let second = data.fetch_catalog(2_000, &cancel).unwrap();
        assert_eq!(second.source, CatalogLoadSource::StaleCache);
        assert_eq!(
            second.fetched_unix, 1_000,
            "the saved copy keeps its own stamp"
        );

        let empty = tempfile::tempdir().unwrap();
        let bare = live(empty.path(), Vec::new(), &Arc::default());
        assert!(matches!(
            bare.fetch_catalog(1, &cancel),
            Err(BackendError::Catalog(_))
        ));
    }

    #[test]
    fn a_fetch_made_after_cancellation_never_reaches_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let requests: Arc<AtomicUsize> = Arc::default();
        let data = live(dir.path(), vec![Ok(CATALOG.to_vec())], &requests);
        let cancel = CancelToken::new();
        cancel.cancel();

        assert_eq!(
            data.fetch_catalog(1, &cancel).unwrap_err(),
            BackendError::Cancelled
        );
        assert_eq!(
            data.lookup_price("Serration", &cancel),
            PriceLookup::Unavailable
        );
        assert_eq!(requests.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn official_relic_cache_migrates_legacy_revisions_without_affecting_custom_sources() {
        for revision in [None, Some("2026-07-24"), Some("2026-11-01")] {
            assert!(relic_cache_requires_upgrade(
                Some("DE Public Export"),
                revision
            ));
            assert!(!relic_cache_requires_upgrade(None, revision));
            assert!(!relic_cache_requires_upgrade(Some("custom"), revision));
        }
        assert!(!relic_cache_requires_upgrade(
            Some("DE Public Export"),
            Some("ExportRelicArcane_en.json!revision · drop tables checked")
        ));
    }

    #[test]
    fn the_relic_catalogue_is_saved_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let data = live(dir.path(), Vec::new(), &Arc::default()).with_clock(|| 9);
        let fetched = data.fetch_relic_catalog(5, &CancelToken::new()).unwrap();
        assert_eq!(fetched.fetched_unix, 9);
        assert_eq!(data.cached_relic_catalog().unwrap().fetched_unix, 9);
    }

    #[test]
    fn the_newest_dump_walks_back_from_today_and_a_table_survives_a_save() {
        let dir = tempfile::tempdir().unwrap();
        let now = 1_785_000_000;
        let date = warframe_acquisition::civil_date(now - 86_400);
        let dump = br#"{"Serration": [{"order_type":"sell","median":50.0,"volume":12}]}"#;
        let data = LiveItemData::new(dir.path().join("catalog"), dir.path()).with_sources(
            Unavailable,
            Unavailable,
            Dumps(vec![(date.clone(), dump.to_vec())]),
            Unavailable,
        );

        let table = data.fetch_price_dump(now, &CancelToken::new()).unwrap();
        assert_eq!(table.dump_date(), date);
        data.save_prices(&table).unwrap();
        assert_eq!(data.cached_prices().unwrap().dump_date(), date);

        let none = LiveItemData::new(dir.path().join("x"), dir.path().join("y")).with_sources(
            Unavailable,
            Unavailable,
            Dumps(Vec::new()),
            Unavailable,
        );
        assert!(matches!(
            none.fetch_price_dump(now, &CancelToken::new()),
            Err(BackendError::Unavailable(_))
        ));
    }

    #[test]
    fn a_lookup_asks_the_market_source_once_paced() {
        let dir = tempfile::tempdir().unwrap();
        let data = live(dir.path(), Vec::new(), &Arc::default());
        assert_eq!(
            data.lookup_price("Serration", &CancelToken::new()),
            PriceLookup::Priced(7)
        );
    }

    #[test]
    fn an_offline_item_data_reads_caches_and_reaches_for_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let cached =
            live(dir.path(), vec![Ok(CATALOG.to_vec())], &Arc::default()).with_clock(|| 1_000);
        cached.fetch_catalog(1_000, &CancelToken::new()).unwrap();

        let offline = LiveItemData::offline(dir.path().join("catalog"), dir.path());
        assert_eq!(offline.cached_catalog().unwrap().fetched_unix, 1_000);
        // Fresh enough, the saved catalogue answers; a stale one has no network to fall to.
        assert!(offline.fetch_price_dump(1, &CancelToken::new()).is_err());
        assert_eq!(
            offline.lookup_price("Serration", &CancelToken::new()),
            PriceLookup::Unavailable
        );
        let bare = LiveItemData::offline(dir.path().join("x"), dir.path().join("y"));
        assert!(matches!(
            bare.fetch_catalog(1, &CancelToken::new()),
            Err(BackendError::Catalog(_))
        ));
        assert!(matches!(
            bare.fetch_relic_catalog(1, &CancelToken::new()),
            Err(BackendError::Catalog(_))
        ));
    }

    // ---- LiveInventory ----

    #[test]
    fn offline_inventory_denies_acquisition_and_loads_saved_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SqliteStore::in_memory().unwrap();
        let meta = SnapshotMeta::fake("saved").unwrap();
        store
            .replace_collection(
                &runtime::collection::InventorySnapshot::coherent(vec![]).unwrap(),
                &meta,
            )
            .unwrap();
        let items = LiveItemData::offline(dir.path().join("catalog"), dir.path().join("prices"));
        let backend = LiveInventory::with_store(store, items).unwrap().with_game(
            Box::new(|| panic!("offline process factory invoked")),
            Box::new(|| panic!("offline transport factory invoked")),
        );

        let saved = backend.load_saved().unwrap();
        assert_eq!(saved.meta, Some(meta));
        assert!(matches!(
            backend.acquire_inventory(&CancelToken::new()),
            Err(BackendError::Unavailable(message)) if message.to_string().contains("offline")
        ));
        assert!(matches!(
            backend.acquire_inventory_tracked(&CancelToken::new(), &|_| panic!("offline catalog accessed")),
            Err(BackendError::Unavailable(message)) if message.to_string().contains("offline")
        ));
    }

    use std::sync::atomic::AtomicBool;
    use std::time::{SystemTime, UNIX_EPOCH};

    use warframe_acquisition::{GameProcess, ReadableRegion, RegionScanPriority, StageState};

    use runtime::collection::InventoryRead;

    const AUTHORIZATION: &[u8] =
        include_bytes!("../../warframe-acquisition/tests/fixtures/authorization-url-encoded.bin");
    const INVENTORY: &[u8] = br#"{"LastInventorySync":1,"Suits":[{"ItemType":"/Lotus/Powersuits/Test/Test"}],"LongGuns":[],"Pistols":[],"Melee":[],"Sentinels":[],"MiscItems":[],"Recipes":[],"PendingRecipes":[],"XPInfo":[],"SpaceSuits":[],"SpaceMelee":[],"SpaceGuns":[],"SentinelWeapons":[],"KubrowPets":[],"OperatorAmps":[],"MechSuits":[]}"#;
    const TEST_CATALOG: &[u8] = br#"[{"uniqueName":"/Lotus/Powersuits/Test/Test","name":"Test Frame","type":"Warframe","category":"Warframes","masterable":true}]"#;

    /// A game process with the authorization in its memory, or none at all.
    struct Game {
        process: Option<GameProcess>,
        memory: Vec<u8>,
    }

    impl ProcessDiscovery for Game {
        fn discover(&self) -> Result<Option<GameProcess>, AcquisitionError> {
            Ok(self.process)
        }
    }

    impl MemoryReader for Game {
        fn readable_regions(
            &self,
            _: &GameProcess,
        ) -> Result<Vec<ReadableRegion>, AcquisitionError> {
            Ok(vec![ReadableRegion::classified(
                0x1000,
                self.memory.len(),
                RegionScanPriority::WritableAnonymous,
            )])
        }

        fn read_at(
            &self,
            _: &GameProcess,
            address: u64,
            output: &mut [u8],
        ) -> Result<usize, AcquisitionError> {
            let start = usize::try_from(address - 0x1000).unwrap();
            let count = output.len().min(self.memory.len().saturating_sub(start));
            output[..count].copy_from_slice(&self.memory[start..start + count]);
            Ok(count)
        }
    }

    /// What the fake game and transport did, shared with the factories the backend holds.
    #[derive(Default)]
    struct Spy {
        games_built: AtomicUsize,
        transports_built: AtomicUsize,
        fetches: AtomicUsize,
        /// Cancels this token when the transport is asked for the inventory.
        cancel_on_fetch: std::sync::Mutex<Option<CancelToken>>,
        fail_transport: AtomicBool,
    }

    struct Transport(Arc<Spy>, Result<Vec<u8>, AcquisitionError>);

    impl InventoryTransport for Transport {
        fn fetch(&self, _: &InventoryAuthorization) -> Result<Vec<u8>, AcquisitionError> {
            self.0.fetches.fetch_add(1, Ordering::SeqCst);
            if let Some(token) = self.0.cancel_on_fetch.lock().unwrap().as_ref() {
                token.cancel();
            }
            self.1.clone()
        }
    }

    fn running_game() -> Game {
        let fixture = AUTHORIZATION;
        Game {
            process: Some(GameProcess::new(7)),
            memory: [fixture, fixture, fixture].concat(),
        }
    }

    fn inventory_backend(
        dir: &Path,
        spy: &Arc<Spy>,
        game: fn() -> Game,
        body: Result<Vec<u8>, AcquisitionError>,
        catalog: Vec<Result<Vec<u8>, CatalogFetch>>,
    ) -> LiveInventory {
        let items = LiveItemData::new(dir.join("catalog"), dir.join("prices")).with_sources(
            Scripted {
                catalog: Mutex::new(catalog),
                requests: Arc::default(),
            },
            Relics(Ok(RELICS.to_vec())),
            Dumps(Vec::new()),
            Market(PriceLookup::Unavailable),
        );
        let store = SqliteStore::in_memory().unwrap();
        let (games, transports) = (Arc::clone(spy), Arc::clone(spy));
        LiveInventory::with_store(store, items).unwrap().with_game(
            Box::new(move || {
                games.games_built.fetch_add(1, Ordering::SeqCst);
                Box::new(game())
            }),
            Box::new(move || {
                transports.transports_built.fetch_add(1, Ordering::SeqCst);
                if transports.fail_transport.load(Ordering::SeqCst) {
                    return Err(AcquisitionError::InventoryRequestFailed);
                }
                Ok(Box::new(Transport(Arc::clone(&transports), body.clone())))
            }),
        )
    }

    fn working(dir: &Path, spy: &Arc<Spy>) -> LiveInventory {
        inventory_backend(
            dir,
            spy,
            running_game,
            Ok(INVENTORY.to_vec()),
            vec![Ok(TEST_CATALOG.to_vec())],
        )
    }

    fn no_game() -> Game {
        Game {
            process: None,
            memory: Vec::new(),
        }
    }

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    #[test]
    fn an_empty_store_has_nothing_saved_and_the_catalogue_comes_from_item_data() {
        let dir = tempfile::tempdir().unwrap();
        let backend = working(dir.path(), &Arc::default());

        let saved = backend.load_saved().unwrap();

        assert!(saved.rows.is_empty());
        assert!(saved.meta.is_none());
        assert!(backend.load_catalog().is_none());
        assert!(backend.item_data().is_some());
    }

    #[test]
    fn a_read_saves_the_snapshot_and_the_next_start_loads_it() {
        let dir = tempfile::tempdir().unwrap();
        let spy = Arc::<Spy>::default();
        let backend = working(dir.path(), &spy);
        let before = now();

        let read = backend.acquire_inventory(&CancelToken::new()).unwrap();

        assert_eq!(read.rows.len(), 1);
        assert_eq!(read.rows[0].name, "Test Frame");
        let meta = read.meta.as_ref().unwrap();
        assert_eq!(meta.source(), "warframe-memory");
        assert!(!meta.is_fake());
        assert!(u64::try_from(meta.observed_at().unix_seconds()).unwrap() >= before);
        let catalog = read.catalog.as_ref().unwrap();
        assert_eq!(catalog.source, CatalogLoadSource::Network);
        assert!(read.facts.is_some());
        assert!(!read.stages.is_empty());
        assert!(
            read.stages
                .iter()
                .all(|stage| stage.state() == StageState::Ready)
        );
        assert_eq!(spy.fetches.load(Ordering::SeqCst), 1);

        let saved = backend.load_saved().unwrap();
        assert_eq!(saved.rows, read.rows);
        assert_eq!(saved.meta.as_ref(), read.meta.as_ref());
        let (audit_id, saved_facts) = backend.load_saved_facts().unwrap().unwrap();
        assert_eq!(Some(audit_id), saved.saved_audit_id);
        let observed = read.facts.as_ref().unwrap();
        assert_eq!(saved_facts.encode_snapshot(), observed.encode_snapshot());
        assert_eq!(
            saved_facts.encode_modular_equipment(),
            observed.encode_modular_equipment()
        );
        assert_eq!(backend.load_data().unwrap().balances.len(), 1);
    }

    #[test]
    fn invalid_extended_facts_fall_back_to_the_compatible_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SqliteStore::in_memory().unwrap();
        let facts = warframe_acquisition::MasteryFacts::from_parts(
            [("/Lotus/Weapons/Tenno/Rifle/Braton".to_owned(), 42)].into(),
            Default::default(),
        );
        let legacy = facts.encode_legacy_snapshot().unwrap();
        store
            .replace_collection_with_extra_facts_ordered(
                &runtime::collection::InventorySnapshot::coherent(vec![]).unwrap(),
                &SnapshotMeta::fake("saved").unwrap(),
                Some((&legacy, Some(b"invalid"), None)),
                1,
            )
            .unwrap();
        let items = LiveItemData::offline(dir.path().join("catalog"), dir.path().join("prices"));
        let backend = LiveInventory::with_store(store, items).unwrap();
        assert_eq!(backend.load_saved_facts().unwrap().unwrap().1, facts);
    }

    #[test]
    fn legacy_snapshot_seeds_only_observed_resource_balances() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SqliteStore::in_memory().unwrap();
        let (snapshot, _) = warframe_acquisition::InventoryJsonDecoder::default().decode_with_facts(br#"{"LastInventorySync":{},"MiscItems":[{"ItemType":"/Lotus/Types/Items/MiscItems/PrimeBucks","ItemCount":12}]}"#).unwrap();
        let meta = SnapshotMeta::fake("build").unwrap();
        store.replace_collection(&snapshot, &meta).unwrap();
        let backend = LiveInventory::with_store(
            store,
            LiveItemData::offline(dir.path().join("c"), dir.path().join("p")),
        )
        .unwrap();
        let data = backend.load_data().unwrap();
        assert_eq!(data.balances.len(), 1);
        assert_eq!(
            data.balances[0].at,
            meta.observed_at().unix_seconds() as u64
        );
        assert_eq!(
            (
                data.balances[0].ducats,
                data.balances[0].aya,
                data.balances[0].vitus
            ),
            (Some(12), None, None)
        );
        assert!(data.balances[0].estimated);
    }

    #[cfg(windows)]
    #[test]
    fn windows_inventory_facts_survive_reopening_the_profile_database() {
        let paths = platform::paths::Paths::resolve_with(None).unwrap();
        let dir = tempfile::tempdir_in(paths.data.parent().unwrap()).unwrap();
        let database = dir.path().join("voidview.sqlite3");
        let mut inventory = working(dir.path(), &Arc::default());
        inventory.store =
            Arc::new(StoreThread::spawn(SqliteStore::open(&database).unwrap()).unwrap());
        inventory.account_database = Some(database.clone());
        let read = inventory.acquire_inventory(&CancelToken::new()).unwrap();
        assert!(!read.account_save_failed);
        let facts = read.facts.unwrap();
        drop(inventory);

        let items = LiveItemData::offline(dir.path().join("c"), dir.path().join("p"));
        let reopened = LiveInventory::open(&database, items).unwrap();
        let saved = reopened.load_saved().unwrap();
        let (audit_id, saved_facts) = reopened.load_saved_facts().unwrap().unwrap();
        assert_eq!(saved.rows, read.rows);
        assert_eq!(saved.saved_audit_id, Some(audit_id));
        assert_eq!(saved_facts.encode_snapshot(), facts.encode_snapshot());
        assert_eq!(
            saved_facts.encode_modular_equipment(),
            facts.encode_modular_equipment()
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_unprivate_account_directory_preserves_legacy_collection_without_writing_facts() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut backend = working(dir.path(), &Arc::default());
        backend.account_database = Some(dir.path().join("account.sqlite3"));
        let read = backend.acquire_inventory(&CancelToken::new()).unwrap();
        assert!(read.account_save_failed);
        assert!(read.facts.is_some());
        assert_eq!(backend.load_saved().unwrap().rows, read.rows);
        assert!(backend.load_saved_facts().is_err());
        assert!(backend.load_saved_rivens().is_err());
    }

    #[test]
    fn a_second_read_replaces_the_saved_collection() {
        let dir = tempfile::tempdir().unwrap();
        let backend = working(dir.path(), &Arc::default());
        backend.acquire_inventory(&CancelToken::new()).unwrap();
        // The catalogue is cached after the first read, so a second one needs no network.
        let again = backend.acquire_inventory(&CancelToken::new()).unwrap();

        assert_eq!(again.rows.len(), 1);
        assert_eq!(backend.load_saved().unwrap().rows, again.rows);
    }

    #[test]
    fn no_game_reports_the_discovery_stage_as_idle_and_saves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let spy = Arc::<Spy>::default();
        let backend = inventory_backend(
            dir.path(),
            &spy,
            no_game,
            Ok(INVENTORY.to_vec()),
            vec![Ok(TEST_CATALOG.to_vec())],
        );

        let error = backend.acquire_inventory(&CancelToken::new()).unwrap_err();

        let BackendError::Acquisition(report) = error else {
            panic!("expected an acquisition failure, got {error:?}");
        };
        assert_eq!(report.state, runtime::HealthState::Idle);
        assert_eq!(report.stages[0].stage, "game_discovery");
        assert_eq!(spy.fetches.load(Ordering::SeqCst), 0);
        assert!(backend.load_saved().unwrap().rows.is_empty());
    }

    #[test]
    fn a_failed_request_is_an_acquisition_failure_with_its_stage_and_saves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let backend = inventory_backend(
            dir.path(),
            &Arc::default(),
            running_game,
            Err(AcquisitionError::InventoryRequestFailed),
            vec![Ok(TEST_CATALOG.to_vec())],
        );

        let error = backend.acquire_inventory(&CancelToken::new()).unwrap_err();

        let BackendError::Acquisition(report) = error else {
            panic!("expected an acquisition failure, got {error:?}");
        };
        assert_eq!(report.stages[0].stage, "endpoint_fetch");
        assert!(backend.load_saved().unwrap().rows.is_empty());
    }

    #[test]
    fn catalogue_outcome_is_reported_before_a_failed_inventory_read() {
        use runtime::collection::CatalogObservation;
        let dir = tempfile::tempdir().unwrap();
        let spy = Arc::new(Spy::default());
        spy.fail_transport.store(true, Ordering::SeqCst);
        let backend = working(dir.path(), &spy);
        let observations = Mutex::new(Vec::new());
        let result = backend.acquire_inventory_tracked(&CancelToken::new(), &|event| {
            observations.lock().unwrap().push(event);
        });
        assert!(result.is_err());
        let observations = observations.lock().unwrap();
        assert!(
            matches!(&observations[..], [CatalogObservation::Started { .. },
            CatalogObservation::Finished { attempt, read: Some(read), .. }]
            if !attempt.failed && read.source == CatalogLoadSource::Network)
        );
        let attempt = backend
            .items
            .cached_attempt(runtime::collection::ItemKind::Catalog)
            .unwrap();
        assert!(!attempt.failed);
        assert!(backend.items.cached_catalog().unwrap().fetched_unix >= attempt.at_unix);
    }

    #[test]
    fn a_transport_that_cannot_be_built_is_an_acquisition_failure() {
        let dir = tempfile::tempdir().unwrap();
        let spy = Arc::<Spy>::default();
        spy.fail_transport.store(true, Ordering::SeqCst);
        let backend = working(dir.path(), &spy);

        let error = backend.acquire_inventory(&CancelToken::new()).unwrap_err();

        assert!(matches!(error, BackendError::Acquisition(_)), "{error:?}");
        assert_eq!(spy.games_built.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn no_catalogue_is_a_catalog_error_before_the_game_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        let spy = Arc::<Spy>::default();
        let backend = inventory_backend(
            dir.path(),
            &spy,
            running_game,
            Ok(INVENTORY.to_vec()),
            Vec::new(),
        );

        let error = backend.acquire_inventory(&CancelToken::new()).unwrap_err();

        assert!(matches!(error, BackendError::Catalog(_)), "{error:?}");
        assert_eq!(spy.games_built.load(Ordering::SeqCst), 0);
        assert_eq!(spy.transports_built.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_read_cancelled_before_it_starts_touches_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let spy = Arc::<Spy>::default();
        let backend = working(dir.path(), &spy);
        let cancel = CancelToken::new();
        cancel.cancel();

        assert_eq!(
            backend.acquire_inventory(&cancel).unwrap_err(),
            BackendError::Cancelled
        );
        assert_eq!(spy.games_built.load(Ordering::SeqCst), 0);
        assert_eq!(spy.transports_built.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn cancelled_scan_stops_before_the_next_chunk_and_request() {
        struct InterruptedGame {
            cancel: CancelToken,
            reads: Arc<AtomicUsize>,
        }
        impl ProcessDiscovery for InterruptedGame {
            fn discover(&self) -> Result<Option<GameProcess>, AcquisitionError> {
                Ok(Some(GameProcess::new(7)))
            }
        }
        impl MemoryReader for InterruptedGame {
            fn readable_regions(
                &self,
                _: &GameProcess,
            ) -> Result<Vec<ReadableRegion>, AcquisitionError> {
                Ok(vec![ReadableRegion::classified(
                    0x1000,
                    3 * 1024 * 1024,
                    RegionScanPriority::WritableAnonymous,
                )])
            }
            fn read_at(
                &self,
                _: &GameProcess,
                _: u64,
                output: &mut [u8],
            ) -> Result<usize, AcquisitionError> {
                self.reads.fetch_add(1, Ordering::SeqCst);
                self.cancel.cancel();
                output.fill(0);
                Ok(output.len())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let spy = Arc::<Spy>::default();
        let cancel = CancelToken::new();
        let token = cancel.clone();
        let reads = Arc::new(AtomicUsize::new(0));
        let game_reads = Arc::clone(&reads);
        let transport_spy = Arc::clone(&spy);
        let backend = working(dir.path(), &spy).with_game(
            Box::new(move || {
                Box::new(InterruptedGame {
                    cancel: token.clone(),
                    reads: Arc::clone(&game_reads),
                })
            }),
            Box::new(move || {
                Ok(Box::new(Transport(
                    Arc::clone(&transport_spy),
                    Ok(INVENTORY.to_vec()),
                )))
            }),
        );
        assert_eq!(
            backend.acquire_inventory(&cancel).unwrap_err(),
            BackendError::Cancelled
        );
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert_eq!(spy.fetches.load(Ordering::SeqCst), 0);
        assert!(backend.load_saved().unwrap().rows.is_empty());
    }

    #[test]
    fn cancelled_read_waiting_for_profile_lock_does_not_delay_the_next_read() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let spy = Arc::<Spy>::default();
        let mut backend = working(dir.path(), &spy);
        backend.profiles = Some(Arc::new(ManagedProfiles {
            root: dir.path().to_owned(),
            manager: Mutex::new(None),
        }));
        let backend = Arc::new(backend);
        let profiles = Arc::clone(backend.profiles.as_ref().unwrap());
        let guard = profiles.manager.lock().unwrap();
        let cancel = CancelToken::new();
        let worker_cancel = cancel.clone();
        let worker = Arc::clone(&backend);
        let (sender, receiver) = mpsc::channel();
        let thread = thread::spawn(move || {
            sender
                .send(worker.acquire_inventory(&worker_cancel))
                .unwrap();
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while spy.games_built.load(Ordering::SeqCst) == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "worker did not reach profile lock"
            );
            thread::sleep(Duration::from_millis(5));
        }
        cancel.cancel();
        assert_eq!(
            receiver
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap_err(),
            BackendError::Cancelled
        );
        assert_eq!(spy.fetches.load(Ordering::SeqCst), 0);
        drop(guard);
        thread.join().unwrap();
        let next = backend.acquire_inventory(&CancelToken::new()).unwrap();
        assert_eq!(next.rows.len(), 1);
        assert_eq!(spy.fetches.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_read_cancelled_while_the_request_runs_is_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let spy = Arc::<Spy>::default();
        let backend = working(dir.path(), &spy);
        let cancel = CancelToken::new();
        *spy.cancel_on_fetch.lock().unwrap() = Some(cancel.clone());

        assert_eq!(
            backend.acquire_inventory(&cancel).unwrap_err(),
            BackendError::Cancelled
        );
        assert_eq!(spy.fetches.load(Ordering::SeqCst), 1);
        assert!(backend.load_saved().unwrap().rows.is_empty());
    }

    #[test]
    fn open_creates_the_database_and_a_garbage_file_is_a_store_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voidview.sqlite");
        let items = || LiveItemData::new(dir.path().join("c"), dir.path().join("p"));

        let backend = LiveInventory::open(&path, items()).unwrap();
        assert!(backend.load_saved().unwrap().rows.is_empty());
        drop(backend);
        assert!(path.exists());

        std::fs::write(&path, b"this is not a database").unwrap();
        assert!(matches!(
            LiveInventory::open(&path, items()),
            Err(BackendError::Store(_))
        ));
    }

    #[test]
    fn saved_reads_are_the_runtimes_input_type() {
        // The backend's saved read carries no facts and no stages: nothing was read this run.
        let dir = tempfile::tempdir().unwrap();
        let backend = working(dir.path(), &Arc::default());
        backend.acquire_inventory(&CancelToken::new()).unwrap();
        let saved: InventoryRead = backend.load_saved().unwrap();
        assert!(saved.facts.is_none());
        assert!(saved.stages.is_empty());
        assert!(saved.catalog.is_none());
    }
    /// Keeps startup from launching unrelated item-data refresh workers in these transport tests.
    struct OnlyInventory(Arc<LiveInventory>);
    impl InventoryBackend for OnlyInventory {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            self.0.load_saved()
        }
        fn acquire_inventory(&self, cancel: &CancelToken) -> Result<InventoryRead, BackendError> {
            self.0.acquire_inventory(cancel)
        }
        fn acquire_inventory_tracked(
            &self,
            cancel: &CancelToken,
            report: &dyn Fn(runtime::collection::CatalogObservation),
        ) -> Result<InventoryRead, BackendError> {
            self.0.acquire_inventory_tracked(cancel, report)
        }
    }

    fn finish(
        runtime: &runtime::Runtime,
        subscription: &runtime::Subscription,
        wakes: &mpsc::Receiver<()>,
        id: runtime::IntentId,
    ) -> runtime::Outcome {
        let until = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            for (seen, outcome) in subscription.changes().outcomes {
                if seen == id && outcome.is_final() {
                    return outcome;
                }
            }
            let left = until.saturating_duration_since(std::time::Instant::now());
            assert!(!left.is_zero(), "intent timed out");
            wakes.recv_timeout(left).expect("intent wake");
            let _ = runtime;
        }
    }

    #[test]
    fn runtime_keeps_catalogue_freshness_when_the_inventory_fails() {
        let dir = tempfile::tempdir().unwrap();
        let spy = Arc::new(Spy::default());
        spy.fail_transport.store(true, Ordering::SeqCst);
        let backend = Arc::new(working(dir.path(), &spy));
        let fake = Arc::new(runtime::fake::FakeBackend::new().with_setup(
            runtime::access::PersistedSetup {
                mode: runtime::access::AccessMode::Full,
                preferences: runtime::access::Preferences::default(),
            },
        ));
        let mut backends = fake.backends();
        backends.inventory = Arc::new(OnlyInventory(backend));
        let runtime = runtime::Runtime::start(backends).unwrap();
        let (wake, wakes) = mpsc::channel();
        let subscription = runtime.subscribe(move || {
            let _ = wake.send(());
        });
        let id = runtime.dispatch(runtime::collection::CollectionIntent::RefreshInventory);
        assert!(matches!(
            finish(&runtime, &subscription, &wakes, id),
            runtime::Outcome::Failed(_)
        ));
        let freshness = runtime
            .snapshot()
            .slices
            .collection
            .catalog_freshness
            .clone();
        assert!(freshness.available);
        assert!(!freshness.failed);
        assert!(freshness.attempt_unix.is_some());
        assert!(freshness.success_unix >= freshness.attempt_unix);
        runtime.shutdown();
    }

    mod freshness;

    #[test]
    fn downgrade_abandons_only_the_blocked_public_catalogue_body() {
        struct BlockCatalog {
            entered: mpsc::SyncSender<()>,
            release: Arc<Mutex<mpsc::Receiver<()>>>,
        }
        impl CatalogSource for BlockCatalog {
            fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
                panic!("catalogue should stream");
            }

            fn open(&self) -> Result<Box<dyn Read + Send>, CatalogFetch> {
                let entered = self.entered.clone();
                let release = Arc::clone(&self.release);
                Ok(Box::new(BlockBody { entered, release }))
            }
        }
        struct BlockBody {
            entered: mpsc::SyncSender<()>,
            release: Arc<Mutex<mpsc::Receiver<()>>>,
        }
        impl Read for BlockBody {
            fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
                let _ = self.entered.send(());
                let _ = self
                    .release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(60));
                let mut body = TEST_CATALOG;
                body.read(output)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let (entered, waiting) = mpsc::sync_channel(0);
        let (release, blocked) = mpsc::channel();
        let items = LiveItemData::new(dir.path().join("catalog"), dir.path().join("prices"))
            .with_sources(
                BlockCatalog {
                    entered,
                    release: Arc::new(Mutex::new(blocked)),
                },
                Unavailable,
                Unavailable,
                Unavailable,
            );
        let builds = Arc::new(AtomicUsize::new(0));
        let game_builds = Arc::clone(&builds);
        let backend = Arc::new(
            LiveInventory::with_store(SqliteStore::in_memory().unwrap(), items)
                .unwrap()
                .with_game(
                    Box::new(move || {
                        game_builds.fetch_add(1, Ordering::SeqCst);
                        Box::new(running_game())
                    }),
                    Box::new(|| Ok(Box::new(UnavailableInventory))),
                ),
        );
        let fake = Arc::new(runtime::fake::FakeBackend::new().with_setup(
            runtime::access::PersistedSetup {
                mode: runtime::access::AccessMode::Full,
                preferences: runtime::access::Preferences::default(),
            },
        ));
        let mut backends = fake.backends();
        backends.inventory = Arc::new(OnlyInventory(Arc::clone(&backend)));
        let runtime = runtime::Runtime::start(backends).unwrap();
        let (wake, wakes) = mpsc::channel();
        let subscription = runtime.subscribe(move || {
            let _ = wake.send(());
        });
        runtime.dispatch(runtime::collection::CollectionIntent::RefreshInventory);
        waiting.recv_timeout(Duration::from_secs(30)).unwrap();
        let id = runtime.dispatch(runtime::access::AccessIntent::SetAccessMode(
            runtime::access::AccessMode::Companion,
        ));
        assert_eq!(
            finish(&runtime, &subscription, &wakes, id),
            runtime::Outcome::Done
        );
        release.send(()).unwrap();
        assert_eq!(builds.load(Ordering::SeqCst), 0);
        assert!(backend.load_saved().unwrap().rows.is_empty());
        assert!(!dir.path().join("catalog/catalog-generation.json").exists());
        assert_eq!(runtime.snapshot().slices.collection.total_entries, 0);
    }

    #[test]
    fn downgrade_cancels_inventory_waiting_for_the_public_catalogue_worker() {
        struct BlockCatalog {
            entered: mpsc::SyncSender<()>,
            release: Mutex<mpsc::Receiver<()>>,
        }
        impl CatalogSource for BlockCatalog {
            fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
                let _ = self.entered.send(());
                let _ = self
                    .release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(60));
                Ok(TEST_CATALOG.to_vec())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let (entered, waiting) = mpsc::sync_channel(0);
        let (release, blocked) = mpsc::channel();
        let items = LiveItemData::new(dir.path().join("catalog"), dir.path().join("prices"))
            .with_sources(
                BlockCatalog {
                    entered,
                    release: Mutex::new(blocked),
                },
                Unavailable,
                Unavailable,
                Unavailable,
            );
        let backend = LiveInventory::with_store(SqliteStore::in_memory().unwrap(), items)
            .unwrap()
            .with_game(
                Box::new(|| Box::new(running_game())),
                Box::new(|| Ok(Box::new(UnavailableInventory))),
            );
        let fake = Arc::new(runtime::fake::FakeBackend::new().with_setup(
            runtime::access::PersistedSetup {
                mode: runtime::access::AccessMode::Full,
                preferences: runtime::access::Preferences::default(),
            },
        ));
        let mut backends = fake.backends();
        backends.inventory = Arc::new(backend);
        let runtime = runtime::Runtime::start(backends).unwrap();
        let (wake, wakes) = mpsc::channel();
        let subscription = runtime.subscribe(move || {
            let _ = wake.send(());
        });
        waiting.recv_timeout(Duration::from_secs(30)).unwrap();
        runtime.dispatch(runtime::collection::CollectionIntent::RefreshInventory);
        runtime.flush().unwrap();
        let id = runtime.dispatch(runtime::access::AccessIntent::SetAccessMode(
            runtime::access::AccessMode::Companion,
        ));
        assert_eq!(
            finish(&runtime, &subscription, &wakes, id),
            runtime::Outcome::Done
        );
        release.send(()).unwrap();
        runtime.shutdown();
    }

    struct UnavailableInventory;
    impl InventoryTransport for UnavailableInventory {
        fn fetch(&self, _: &InventoryAuthorization) -> Result<Vec<u8>, AcquisitionError> {
            Err(AcquisitionError::InventoryRequestFailed)
        }
    }

    #[test]
    fn downgrade_disconnects_stalled_inventory_headers_and_body_before_completion() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        struct Catalog;
        impl CatalogSource for Catalog {
            fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
                Ok(TEST_CATALOG.to_vec())
            }
        }
        struct MarkedTransport {
            http: InventoryHttpTransport,
            returned: Arc<AtomicBool>,
        }
        impl InventoryTransport for MarkedTransport {
            fn fetch(
                &self,
                authorization: &InventoryAuthorization,
            ) -> Result<Vec<u8>, AcquisitionError> {
                self.http.fetch(authorization)
            }
            fn fetch_cancellable(
                &self,
                authorization: &InventoryAuthorization,
                cancel: &dyn warframe_acquisition::InventoryCancellation,
            ) -> Result<Vec<u8>, AcquisitionError> {
                let result = self.http.fetch_cancellable(authorization, cancel);
                self.returned.store(true, Ordering::SeqCst);
                result
            }
        }
        struct CountGame {
            inner: Game,
            reads: Arc<AtomicUsize>,
        }
        impl ProcessDiscovery for CountGame {
            fn discover(&self) -> Result<Option<GameProcess>, AcquisitionError> {
                self.inner.discover()
            }
        }
        impl MemoryReader for CountGame {
            fn readable_regions(
                &self,
                process: &GameProcess,
            ) -> Result<Vec<ReadableRegion>, AcquisitionError> {
                self.inner.readable_regions(process)
            }
            fn read_at(
                &self,
                process: &GameProcess,
                address: u64,
                output: &mut [u8],
            ) -> Result<usize, AcquisitionError> {
                self.reads.fetch_add(1, Ordering::SeqCst);
                self.inner.read_at(process, address, output)
            }
        }
        for body_gate in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let (ready, waiting) = mpsc::sync_channel(0);
            let disconnected = Arc::new(AtomicBool::new(false));
            let closed = Arc::clone(&disconnected);
            let server = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                let mut chunk = [0; 2048];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = stream.read(&mut chunk).unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&chunk[..n]);
                }
                if body_gate {
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial")
                        .unwrap();
                }
                ready.send(()).unwrap();
                match stream.read(&mut chunk) {
                    Ok(0) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
                    other => panic!("expected client disconnect, got {other:?}"),
                }
                closed.store(true, Ordering::SeqCst);
            });
            let dir = tempfile::tempdir().unwrap();
            let items = LiveItemData::new(dir.path().join("catalog"), dir.path().join("prices"))
                .with_sources(Catalog, Unavailable, Unavailable, Unavailable);
            let reads = Arc::new(AtomicUsize::new(0));
            let access_reads = Arc::clone(&reads);
            let returned = Arc::new(AtomicBool::new(false));
            let transport_returned = Arc::clone(&returned);
            let url = format!("http://{address}/inventory");
            let backend = Arc::new(
                LiveInventory::with_store(SqliteStore::in_memory().unwrap(), items)
                    .unwrap()
                    .with_game(
                        Box::new(move || {
                            Box::new(CountGame {
                                inner: running_game(),
                                reads: Arc::clone(&access_reads),
                            })
                        }),
                        Box::new(move || {
                            InventoryHttpTransport::for_loopback_test(&url).map(|http| {
                                Box::new(MarkedTransport {
                                    http,
                                    returned: Arc::clone(&transport_returned),
                                })
                                    as Box<dyn InventoryTransport + Send + Sync>
                            })
                        }),
                    ),
            );
            let fake = Arc::new(runtime::fake::FakeBackend::new().with_setup(
                runtime::access::PersistedSetup {
                    mode: runtime::access::AccessMode::Full,
                    preferences: runtime::access::Preferences::default(),
                },
            ));
            let mut backends = fake.backends();
            backends.inventory = Arc::new(OnlyInventory(Arc::clone(&backend)));
            let runtime = runtime::Runtime::start(backends).unwrap();
            let (wake, wakes) = mpsc::channel();
            let subscription = runtime.subscribe(move || {
                let _ = wake.send(());
            });
            runtime.dispatch(runtime::collection::CollectionIntent::RefreshInventory);
            waiting.recv_timeout(Duration::from_secs(30)).unwrap();
            let read_count = reads.load(Ordering::SeqCst);
            let id = runtime.dispatch(runtime::access::AccessIntent::SetAccessMode(
                runtime::access::AccessMode::Companion,
            ));
            assert_eq!(
                finish(&runtime, &subscription, &wakes, id),
                runtime::Outcome::Done
            );
            assert!(
                returned.load(Ordering::SeqCst),
                "transport must return before the downgrade completes"
            );
            server.join().unwrap();
            assert!(disconnected.load(Ordering::SeqCst));
            assert_eq!(reads.load(Ordering::SeqCst), read_count);
            assert!(backend.load_saved().unwrap().rows.is_empty());
            assert_eq!(runtime.snapshot().slices.collection.total_entries, 0);
        }
    }
}
