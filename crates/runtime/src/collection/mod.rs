//! Collection rows, queries, prices and item data.
//!
//! Rows combine inventory, catalogue and price data. Queries cache matching rows until effective
//! filters, rows or prices change. Acquisition owns disk caches; refreshes coalesce per kind and
//! retain cached data on failure. Price refreshes publish progress and save partial results on
//! cancellation.

mod checklist;
pub mod fake_session;
mod item_data;
mod preview;
mod pricing;
pub mod query;
mod reads;
mod rows;
mod state;

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use local_store::SnapshotMeta;
use warframe_acquisition::{
    AcquisitionResult, CatalogIndex, CatalogLoadSource, MasteryFacts, PriceTable, RelicRewardIndex,
    RivenHoldings, StageHealth, mastery_rank,
};
use warframe_domain::InventoryEntry;
pub use warframe_domain::{Category, InventorySnapshot};

use crate::access::AccessPolicy;
use crate::core::{self, Ctx};
use crate::hub::SliceUpdate;
use crate::intent::{IntentError, IntentId, Outcome};
use crate::model::{AcquisitionStageHealth, BackendError, BackendHealth, HealthSlice, HealthState};
use crate::slices::{MasteryInputs, same_arc};
use crate::worker::{CancelToken, Capability};

pub use item_data::{
    CATALOG_MAX_AGE, Cached, CatalogObservation, CraftCatalogRead, DatasetAttempt,
    DatasetFreshness, Fetched, ItemData, ItemKind, PERSISTED_FAILURE, RELIC_CATALOG_MAX_AGE,
    RelicCatalogRead, Via, bulk_prices_are_stale, catalog_is_stale, next_catalog_attempt,
    relic_catalog_is_stale,
};
pub use pricing::PricingProgress;
pub use query::{
    CollectionQuery, CollectionTotals, MAX_PRICE_FLOOR, MIN_PRICE_STEPS, MasteryFilter, Ownership,
    PAGE_SIZE, Sort, clamp_page, page_count, page_numbers,
};
pub use rows::ARTWORK_BASE_URL;
pub use warframe_domain::artwork_url;

/// Ownership established from the current live inventory response.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ChecklistOwnership {
    #[default]
    Unknown,
    Owned,
    Unowned,
}

/// Mastery established from live XPInfo and catalogue metadata; unmastered requires complete XPInfo.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ChecklistMastery {
    #[default]
    Unknown,
    NotApplicable,
    Unmastered,
    Mastered,
}

/// A single presentation group for each catalogue checklist row.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ChecklistGroup {
    #[default]
    Unclassified,
    Warframes,
    Primary,
    Secondary,
    Melee,
    Archwing,
    OtherWeapons,
    Companions,
    PrimeParts,
    Relics,
    Resources,
    Blueprints,
    Vehicles,
    Mods,
    Arcanes,
}

impl ChecklistGroup {
    fn for_item(
        category: Option<Category>,
        equipment: Option<warframe_acquisition::EquipmentGroup>,
    ) -> Self {
        use warframe_acquisition::EquipmentGroup;
        if category == Some(Category::PrimePart) {
            return Self::PrimeParts;
        }
        match equipment {
            Some(EquipmentGroup::Primary) => Self::Primary,
            Some(EquipmentGroup::Secondary) => Self::Secondary,
            Some(EquipmentGroup::Melee) => Self::Melee,
            Some(EquipmentGroup::Archwing) => Self::Archwing,
            Some(EquipmentGroup::OtherWeapon) => Self::OtherWeapons,
            None => match category {
                Some(Category::Frame) => Self::Warframes,
                Some(Category::Weapon) => Self::OtherWeapons,
                Some(Category::Companion) => Self::Companions,
                Some(Category::PrimePart) => Self::PrimeParts,
                Some(Category::Relic) => Self::Relics,
                Some(Category::Resource) => Self::Resources,
                Some(Category::Blueprint) => Self::Blueprints,
                Some(Category::Vehicle) => Self::Vehicles,
                Some(Category::Mod) => Self::Mods,
                Some(Category::Arcane) => Self::Arcanes,
                None => Self::Unclassified,
            },
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CollectionRow {
    pub id: String,
    pub name: String,
    pub quantity: u32,
    pub mastered: bool,
    /// Evidence states for the catalogue checklist; legacy holdings do not use these.
    pub checklist_ownership: ChecklistOwnership,
    pub checklist_mastery: ChecklistMastery,
    /// Presentation group for checklist filtering and progress.
    pub checklist_group: ChecklistGroup,
    /// What one copy sells for, from the price table. `None` for a row the player does not hold
    /// (mastery is not ownership) and for one the table cannot price.
    pub platinum: Option<u32>,
    /// `None` for a row whose source did not classify it.
    pub category: Option<Category>,
    /// The rank every copy on this row carries; `None` for unranked things and the unranked stack.
    pub rank: Option<u32>,
    /// Rank quantities for a grouped checklist Arcane; empty for ordinary holdings.
    pub rank_counts: Vec<(u32, u32)>,
    /// The highest rank the card can reach, where known.
    pub max_rank: Option<u32>,
    /// The catalogue's image file name; see [`CollectionRow::image_url`].
    pub image_name: Option<String>,
    /// Copies installed in a build, when the read counted them. Never treated as zero.
    pub equipped: Option<u32>,
    /// Gear copies that are still as issued (no affinity, Forma, Reactor, feature, modular part or
    /// lens), the only ones that can be sold. `None` for stackable holdings, and for rows saved
    /// before the app counted.
    pub tradable_copies: Option<u32>,
    /// Baro Ki'Teer's price from the catalogue; present at quantity 0 too, because it describes
    /// the item rather than a sale.
    pub ducats: Option<u32>,
    /// The maxed quote for a part-ranked copy, present only with `platinum`.
    pub platinum_ceiling: Option<u32>,
    /// Whether `platinum` was checked against warframe.market rather than taken from the dump.
    pub live: bool,
    /// Whether warframe.market can be asked about this row at all, which is not the same as
    /// having a price: an unswept relic is priceable and unpriced.
    pub priceable: bool,
    /// How many of these the market completes in a month.
    pub monthly_trades: Option<u32>,
    /// warframe.market's name for the item, for a held row the price table resolves.
    pub market_name: Option<String>,
}

impl CollectionRow {
    /// The catalogue path behind `id`: a ranked row's id is `<path>#<rank>`.
    pub fn catalog_path(&self) -> &str {
        catalog_path(&self.id)
    }
}

pub(crate) fn catalog_path(id: &str) -> &str {
    id.split('#').next().unwrap_or(id)
}

/// The held rows and their freshness, which [`crate::market`] reconciles orders against.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Holdings<'a> {
    pub rows: &'a Arc<[CollectionRow]>,
    pub snapshot: Option<&'a SnapshotMeta>,
    pub verified: bool,
    pub facts: Option<&'a Arc<MasteryFacts>>,
    pub catalog: Option<&'a Arc<CatalogIndex>>,
}

impl From<&InventoryEntry> for CollectionRow {
    fn from(entry: &InventoryEntry) -> Self {
        Self {
            id: entry.item.id.as_str().to_owned(),
            name: entry.item.name.clone(),
            quantity: entry.quantity,
            mastered: entry.mastered,
            category: Some(entry.item.category),
            rank: entry.rank,
            max_rank: entry.max_rank,
            image_name: entry.item.image_name.clone(),
            equipped: entry.equipped,
            tradable_copies: entry.tradable_copies,
            ..Self::default()
        }
    }
}

/// How the catalogue behind a read was obtained.
#[derive(Clone, Debug)]
pub struct CatalogRead {
    /// The catalogue to derive mastery from; `None` keeps the one already held.
    pub index: Option<Arc<CatalogIndex>>,
    pub source: CatalogLoadSource,
    pub fetched_unix: u64,
    pub coverage: Option<String>,
}

/// A profile-specific backend. Its identity and stored data are kept out of debug output.
#[derive(Clone)]
pub struct ProfileBinding(pub Arc<dyn InventoryBackend>);

impl std::fmt::Debug for ProfileBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProfileBinding([redacted])")
    }
}

/// A collection as a backend reports it: the saved one at startup, or a read from the game.
#[derive(Clone, Debug, Default)]
pub struct InventoryRead {
    /// Account-specific storage accompanying a verified inventory acquisition.
    pub profile: Option<ProfileBinding>,
    pub rows: Vec<CollectionRow>,
    /// When and from what the snapshot was taken; `None` for a store that holds no snapshot.
    pub meta: Option<SnapshotMeta>,
    /// What this run's read reported beyond the rows; `None` for a saved collection.
    pub facts: Option<MasteryFacts>,
    /// The rivens this run's read found: in memory only, withdrawn with inventory access.
    pub rivens: Option<RivenHoldings>,
    /// The stages of a game read; empty for a saved collection.
    pub stages: Vec<StageHealth>,
    /// Absent when the read did not involve the catalogue.
    pub catalog: Option<CatalogRead>,
    /// A held validated catalogue was reused without a new source attempt.
    pub catalog_reused: bool,
    /// Local account evidence could not be persisted securely.
    pub account_save_failed: bool,
    /// Local audit identity tying restored facts to the exact restored rows.
    pub saved_audit_id: Option<i64>,
    /// Normalized collection awaiting persistence after the runtime accepts this read.
    pub pending_snapshot: Option<InventorySnapshot>,
}

impl From<Vec<CollectionRow>> for InventoryRead {
    fn from(rows: Vec<CollectionRow>) -> Self {
        Self {
            rows,
            ..Self::default()
        }
    }
}

impl InventoryRead {
    /// A successful acquisition: rows from the snapshot, facts and stages from the result.
    pub fn from_acquisition(
        result: &AcquisitionResult,
        meta: SnapshotMeta,
        catalog: Option<CatalogRead>,
    ) -> Self {
        Self {
            rows: result
                .snapshot()
                .entries()
                .iter()
                .map(CollectionRow::from)
                .collect(),
            meta: Some(meta),
            facts: Some(result.mastery_facts().clone()),
            rivens: Some(result.riven_holdings().clone()),
            stages: result.health().stages().to_vec(),
            catalog,
            catalog_reused: false,
            account_save_failed: false,
            saved_audit_id: None,
            pending_snapshot: Some(result.snapshot().clone()),
            profile: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RefreshState {
    #[default]
    Idle,
    Running,
    Failed,
}

/// Entry counts for the catalogue checklist, independent of the priced holdings totals.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ChecklistCounts {
    pub owned: usize,
    pub unowned: usize,
    pub unknown: usize,
    pub mastered: usize,
    pub mastery_known: usize,
    pub mastery_unknown: usize,
    pub mastery_not_applicable: usize,
}

/// Public catalogue and prices used to project overlay content.
#[derive(Clone, Debug, Default)]
pub struct OverlayData {
    pub catalog: Option<Arc<CatalogIndex>>,
    pub prices: Option<Arc<PriceTable>>,
}

impl PartialEq for OverlayData {
    fn eq(&self, other: &Self) -> bool {
        same_arc(self.catalog.as_ref(), other.catalog.as_ref())
            && same_arc(self.prices.as_ref(), other.prices.as_ref())
    }
}

/// A live relic inventory and whether an absent relic can be counted as zero.
#[derive(Clone, Debug, PartialEq)]
pub struct RelicHoldings {
    pub rows: Arc<[CollectionRow]>,
    pub absence_known: bool,
}

/// Unpaged holdings and facts from a verified live read; withdrawn when access ends.
#[derive(Clone, PartialEq)]
pub struct MasteryHelperHoldings {
    pub rows: Arc<[CollectionRow]>,
    pub facts: Arc<MasteryFacts>,
}

impl std::fmt::Debug for MasteryHelperHoldings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MasteryHelperHoldings")
            .field("rows", &self.rows.len())
            .field("xp_complete", &self.facts.xp_complete())
            .field("prime_parts_complete", &self.facts.prime_parts_complete())
            .finish()
    }
}

/// The collection as the current query sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CollectionSlice {
    /// The query as applied: the ducat sort retired when ducats are hidden, `page` the page shown.
    pub query: CollectionQuery,
    /// The page of matching rows in display order, at most [`PAGE_SIZE`].
    pub rows: Arc<[CollectionRow]>,
    /// Artwork for nearby matching pages, in speculative request order.
    pub nearby_art: Arc<[String]>,
    /// Every row, whatever the filters say.
    pub total_entries: usize,
    /// Rows matching the query's effective filters.
    pub matching: usize,
    /// Pages of matches; at least one.
    pub page_count: usize,
    /// Ownership bands and exchange value over priced holdings, irrespective of the query mode.
    pub totals: CollectionTotals,
    /// Counts across the whole checklist; ownership and mastery require verification.
    pub checklist_counts: ChecklistCounts,
    /// Checklist evidence grouped by the same tabs used by the Collection view.
    pub checklist_group_progress: Arc<BTreeMap<ChecklistGroup, ChecklistCounts>>,
    /// Whether the access mode reads the inventory. Without it ownership and spare filters do not
    /// apply and the UI hides them, and the quantities are a saved snapshot's.
    pub ownership_verified: bool,
    /// Checklist ownership is known only after a live read and with an item catalogue.
    pub checklist_verified: bool,
    /// Whether the last read counted installed copies; the unequipped filter needs it.
    pub has_equip_data: bool,
    pub inventory: RefreshState,
    /// A successful live read since access was confirmed in this session.
    pub live_read: bool,
    /// The actual item catalogue is being loaded or refreshed.
    pub item_catalog_loading: bool,
    /// Whether the item catalogue itself is present.
    pub item_catalog_available: bool,
    /// How the held catalogue was loaded.
    pub item_catalog_source: Option<Via>,
    /// The item catalogue's own last successful fetch timestamp, when known.
    pub item_catalog_fetched_unix: Option<u64>,
    /// Independent public item-data freshness.
    pub catalog_freshness: DatasetFreshness,
    pub relic_freshness: DatasetFreshness,
    pub prices_freshness: DatasetFreshness,
    pub recipes_freshness: DatasetFreshness,
    /// A live pricing pass in flight, if any.
    pub pricing: Option<PricingProgress>,
    /// Freshness of the rows; `None` until a snapshot has been saved or read.
    pub snapshot: Option<SnapshotMeta>,
    /// Whether the snapshot timestamp came from a live read in this session.
    pub snapshot_live: bool,
    /// The relic catalogue, once loaded: every relic and what it can drop.
    pub relic_catalog: Option<RelicCatalogRead>,
    pub craft_catalog: Option<CraftCatalogRead>,
    /// Relic holdings from a verified live inventory read, independent of the current page.
    pub relic_holdings: Option<RelicHoldings>,
    /// Last saved relic quantities for read-only display when live inventory is unavailable.
    pub saved_relic_holdings: Option<RelicHoldings>,
    /// Live evidence for the helper, independent of collection pagination.
    pub mastery_helper_holdings: Option<MasteryHelperHoldings>,
    /// Saved inventory and normalized facts for read-only presentation in Full mode.
    pub saved_mastery_helper_holdings: Option<MasteryHelperHoldings>,
    /// Public overlay inputs, independent of the current page and inventory.
    pub overlay_data: OverlayData,
}

impl CollectionSlice {
    /// Select the starts of nearby pages in display order without cloning their rows.
    /// `row_at` addresses the filtered, sorted matches, using zero-based indices.
    pub fn nearby_artwork<'a>(
        count: usize,
        page: usize,
        mut row_at: impl FnMut(usize) -> Option<&'a CollectionRow>,
    ) -> Arc<[String]> {
        let page = page.clamp(1, page_count(count));
        let mut urls = Vec::new();
        let mut seen = HashSet::new();
        for (distance, limit) in [(1_usize, 24_usize), (2, 4)] {
            let pages = [page.checked_add(distance), page.checked_sub(distance)];
            for offset in 0..limit {
                for target in pages.into_iter().flatten() {
                    if target == 0 || target > page_count(count) {
                        continue;
                    }
                    let index = (target - 1)
                        .saturating_mul(PAGE_SIZE)
                        .saturating_add(offset);
                    if index < count
                        && let Some(url) = row_at(index).and_then(CollectionRow::image_url)
                        && seen.insert(url.clone())
                    {
                        urls.push(url);
                    }
                }
            }
        }
        urls.into()
    }

    /// The 1-based position of the first row on this page among the matches, or 0 for none.
    pub fn first_result(&self) -> usize {
        if self.matching == 0 {
            0
        } else {
            (self.query.page - 1) * PAGE_SIZE + 1
        }
    }

    pub fn last_result(&self) -> usize {
        (self.query.page * PAGE_SIZE).min(self.matching)
    }
}

#[derive(Debug)]
pub enum CollectionIntent {
    RefreshInventory,
    /// Prices the named rows live: owned, unranked rows the price table resolves, one lookup per
    /// market name, paced by the backend.
    RefreshPrices {
        row_ids: Vec<String>,
    },
    /// Stops the running price pass after the lookup in flight; what it priced is kept.
    CancelPrices,
    /// Applies a query synchronously; always `Done`.
    SetQuery(CollectionQuery),
    /// Refetches the catalogue, the relic catalogue and the price dump whatever their age, joining
    /// any refresh already running.
    RefreshItemData,
    /// Replaces the collection in memory with the deterministic fake inventory ([`fake_session`]).
    LoadFakeSession,
}

#[derive(Debug)]
pub enum Event {
    SavedFactsLoaded {
        generation: u64,
        result: Box<Result<Option<(MasteryFacts, InventoryRead)>, BackendError>>,
    },
    SavedRivensLoaded {
        generation: u64,
        result: Result<Option<crate::rivens::SavedRivens>, BackendError>,
    },
    SavedRivensWritten(bool),
    SavedInventoryWritten(bool),
    InventoryRefreshed {
        /// `None` for a read the game's log started rather than an intent.
        intent: Option<IntentId>,
        generation: u64,
        result: Box<Result<InventoryRead, BackendError>>,
    },
    InventoryPanicked {
        intent: Option<IntentId>,
        generation: u64,
    },
    /// What the caches hold, read at startup.
    ItemDataCached(Cached),
    ItemDataFetched(Fetched),
    ItemDataPanicked(item_data::ItemKind, u64),
    PricePanicked {
        pass: u64,
    },
    PriceChecked {
        pass: u64,
        name: String,
        lookup: warframe_acquisition::PriceLookup,
    },
}

pub trait InventoryBackend: Send + Sync {
    /// Whether this backend separates account data into profiles.
    fn manages_profiles(&self) -> bool {
        false
    }
    /// Derive an opaque pairing key for the verified profile and market identity.
    fn market_pair_key(&self, _market_identity: &str) -> Option<[u8; 32]> {
        None
    }
    /// A locally assigned alias for the bound profile, if any.
    fn profile_id(&self) -> Option<u32> {
        None
    }
    /// Locally assigned aliases. Zero identifies the unscoped legacy store.
    fn profile_ids(&self) -> Result<Vec<u32>, BackendError> {
        Ok(Vec::new())
    }
    /// Latest persisted snapshot for read-only offline use; use legacy only if no managed snapshot exists.
    fn latest_saved_profile(&self, _cancel: &CancelToken) -> Result<Option<u32>, BackendError> {
        Ok(None)
    }
    /// Open an existing profile for read-only access.
    fn open_saved_profile(&self, _id: u32) -> Result<ProfileBinding, BackendError> {
        Err(BackendError::Refused("saved profiles are unavailable"))
    }
    /// The saved collection, read at startup.
    fn load_saved(&self) -> Result<InventoryRead, BackendError>;
    fn load_saved_facts(&self) -> Result<Option<(i64, MasteryFacts)>, BackendError> {
        Ok(None)
    }
    /// Read private history, if the verified profile store is available.
    fn load_data(&self) -> Result<crate::data::DataSlice, BackendError> {
        Ok(crate::data::DataSlice::default())
    }
    /// Save a trade under its id, or as a new manual entry when it has none. False when the
    /// history already had it.
    fn record_data_trade(&self, _trade: crate::data::Trade) -> Result<bool, BackendError> {
        Ok(false)
    }
    fn record_data_relic(&self, _opening: crate::data::RelicOpening) -> Result<bool, BackendError> {
        Ok(false)
    }
    /// Remove the manual trade with this id.
    fn remove_manual_trade(&self, _id: String) -> Result<bool, BackendError> {
        Ok(false)
    }
    /// Merge another PC's history into the saved one: all of it or, on any error, none of it.
    fn import_history(
        &self,
        _history: crate::data::History,
    ) -> Result<crate::data::ImportReport, BackendError> {
        Err(BackendError::Refused("this profile cannot import history"))
    }
    /// Read and preview a history file against the current profile.
    fn preview_history(
        &self,
        _path: std::path::PathBuf,
    ) -> Result<(crate::data::HistoryFile, crate::data::ImportReport), BackendError> {
        Err(BackendError::Refused("this profile cannot preview history"))
    }
    /// Export the current private history to a new local file.
    fn export_history(
        &self,
        _path: std::path::PathBuf,
        _partners: bool,
        _cancel: &crate::CancelToken,
    ) -> Result<(), BackendError> {
        Err(BackendError::Refused("this profile cannot export history"))
    }
    /// Read the normalized, last complete Riven observation.
    fn load_saved_rivens(&self) -> Result<Option<crate::rivens::SavedRivens>, BackendError> {
        Ok(None)
    }
    /// Save a complete normalized observation. Implementations serialize concurrent writes.
    fn save_rivens(
        &self,
        _snapshot: crate::rivens::SavedRivens,
        _cancel: &CancelToken,
    ) -> Result<(), BackendError> {
        Ok(())
    }
    /// Persist a runtime-accepted snapshot. A false result indicates the account extension was
    /// unavailable, while the existing collection was still saved.
    fn save_accepted_inventory(
        &self,
        _snapshot: InventorySnapshot,
        _meta: SnapshotMeta,
        _facts: Option<MasteryFacts>,
        _revision: u64,
    ) -> Result<bool, BackendError> {
        Ok(true)
    }
    /// The item catalogue held at startup, if one is saved. Mastery is unavailable without one. A
    /// backend with [`Self::item_data`] gets the catalogue from the cache off the core thread
    /// instead, and a read may also bring one ([`CatalogRead::index`]).
    fn load_catalog(&self) -> Option<Arc<CatalogIndex>> {
        None
    }
    /// Reads the inventory from the running game. Runs on a `ProcessMemory` worker; returns
    /// `BackendError::Cancelled` soon after `cancel` is set.
    fn acquire_inventory(&self, cancel: &CancelToken) -> Result<InventoryRead, BackendError>;
    /// Reports a catalogue attempt independently of the later inventory read.
    fn acquire_inventory_tracked(
        &self,
        cancel: &CancelToken,
        _report: &dyn Fn(CatalogObservation),
    ) -> Result<InventoryRead, BackendError> {
        self.acquire_inventory(cancel)
    }
    /// The network-backed item data and price lookups, or `None` for a backend that has none (no
    /// refresh is attempted and no health row is written). the live item-data adapter is the
    /// production implementation.
    fn item_data(&self) -> Option<&dyn ItemData> {
        None
    }
    /// The riven grading data (DE's export and the community sheet), or `None` for a backend that
    /// has none: nothing is fetched and no health row is written. the live riven-data adapter
    /// is the production implementation.
    fn riven_data(&self) -> Option<&dyn crate::rivens::RivenData> {
        None
    }
}

pub use state::CollectionState;

pub(crate) use item_data::{on_catalog_observation, refresh_stale};
use reads::apply_read;
pub(crate) use reads::{
    handle, on_event, on_game_process, on_inventory_synced, on_policy, on_profile, on_start,
    on_stock_changed, on_trade_completed, poll_trade_batch, publish_profile,
};

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::fake::FakeBackend;
    use crate::slices::SliceCache;

    const CATALOG: &[u8] = br#"[
      {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Braton","name":"Braton","type":"Rifle","category":"Primary","masterable":true}
    ]"#;

    fn big_state(count: usize) -> CollectionState {
        let rows = (0..count)
            .map(|i| CollectionRow {
                id: format!("/item/{i:05}"),
                name: format!("Item {:05}", (i * 7919) % count),
                quantity: (i % 7) as u32,
                category: Some(if i % 3 == 0 {
                    Category::Mod
                } else {
                    Category::Weapon
                }),
                ..CollectionRow::default()
            })
            .collect();
        let fake = FakeBackend::new()
            .with_saved_read(InventoryRead {
                rows,
                meta: Some(SnapshotMeta::fake("synced").expect("meta")),
                ..InventoryRead::default()
            })
            .with_catalog(Arc::new(
                CatalogIndex::from_wfcd_json(CATALOG).expect("catalog parses"),
            ));
        let (mut state, error) = CollectionState::load(&fake);
        assert_eq!(error, None);
        state.policy = Some(AccessPolicy::FULL);
        state.refresh_view();
        state
    }

    #[test]
    fn nearby_artwork_prioritizes_adjacent_page_heads_and_deduplicates() {
        let mut rows: Vec<_> = (0..PAGE_SIZE * 5)
            .map(|index| CollectionRow {
                image_name: Some(format!("{index}.png")),
                ..CollectionRow::default()
            })
            .collect();
        rows[PAGE_SIZE * 3].image_name = None;
        rows[PAGE_SIZE + 1].image_name = rows[PAGE_SIZE * 3 + 1].image_name.clone();
        let art = CollectionSlice::nearby_artwork(rows.len(), 3, |index| rows.get(index));
        let names: Vec<_> = art
            .iter()
            .map(|url| url.rsplit('/').next().unwrap())
            .collect();
        assert_eq!(&names[..4], &["48.png", "145.png", "146.png", "50.png"]);
        assert_eq!(names.len(), 54);
        assert_eq!(
            &names[46..],
            &[
                "192.png", "0.png", "193.png", "1.png", "194.png", "2.png", "195.png", "3.png"
            ]
        );

        let first = CollectionSlice::nearby_artwork(rows.len(), 1, |index| rows.get(index));
        assert_eq!(first.len(), 28);
        assert!(first[0].ends_with("48.png"));
        let last = CollectionSlice::nearby_artwork(rows.len(), usize::MAX, |index| rows.get(index));
        assert!(last[0].ends_with("145.png"));
        assert!(CollectionSlice::nearby_artwork(0, 1, |index| rows.get(index)).is_empty());
    }

    #[test]
    fn nearby_art_in_slice_uses_only_matching_ordered_catalogue_rows() {
        let rows: Arc<[CollectionRow]> = (0..PAGE_SIZE * 3)
            .map(|index| CollectionRow {
                image_name: Some(format!("{index}.png")),
                ..CollectionRow::default()
            })
            .collect();
        let mut state = CollectionState::default();
        state.query.catalogue = true;
        state.query.page = 1;
        state.checklist.rows = Arc::clone(&rows);
        // The matching index is reversed and omits every second source row.
        state.ordered = Some((0..rows.len() as u32).rev().step_by(2).collect());
        let slice = state.slice();
        assert_eq!(slice.matching, PAGE_SIZE * 3 / 2);
        assert_eq!(slice.nearby_art.len(), 24);
        assert!(slice.nearby_art[0].ends_with("47.png"));
        assert!(slice.nearby_art[1].ends_with("45.png"));
        state.query.catalogue = false;
        state.priced = rows;
        assert!(state.slice().nearby_art.is_empty());
    }

    #[test]
    fn nearby_art_tracks_catalogue_search_changes() {
        let mut state = big_state(200);
        let mut rows = state.raw.to_vec();
        for row in &mut rows {
            row.image_name = Some(format!("{}.png", row.name.replace(' ', "-")));
        }
        state.set_raw(rows);
        state.set_query(CollectionQuery {
            catalogue: true,
            search: "Item 000".into(),
            ..Default::default()
        });
        let filtered = state.slice();
        assert_eq!(filtered.matching, 100);
        assert!(filtered.nearby_art[0].ends_with("Item-00048.png"));
        assert!(
            filtered
                .nearby_art
                .iter()
                .all(|url| url.contains("Item-000"))
        );

        state.set_query(CollectionQuery {
            catalogue: true,
            search: "Item 0019".into(),
            ..Default::default()
        });
        let narrower = state.slice();
        assert_eq!(narrower.matching, 10);
        assert!(narrower.nearby_art.is_empty());
    }

    #[test]
    fn a_query_over_5000_rows_rebuilds_no_mastery() {
        let mut state = big_state(5000);
        state.live_read = true; // Benchmark a checklist backed by a completed fixture read.
        let mut cache = SliceCache::new(AccessPolicy::FULL);
        cache.mastery(&state.mastery_inputs());
        let built = cache.rebuilds();
        assert!(built.checklist > 0 && built.holdings > 0, "{built:?}");

        let sorts = [
            Sort::NameAsc,
            Sort::QuantityDesc,
            Sort::CategoryAsc,
            Sort::MasteryAsc,
            Sort::PlatinumDesc,
            Sort::DucatsDesc,
        ];
        let started = Instant::now();
        let mut queries = 0;
        let mut worst = Duration::ZERO;
        for sort in sorts {
            for search in ["", "item 004", "9"] {
                let query_started = Instant::now();
                state.set_query(CollectionQuery {
                    sort,
                    show_ducats: true,
                    search: search.into(),
                    ..CollectionQuery::default()
                });
                let slice = state.slice();
                worst = worst.max(query_started.elapsed());
                assert!(slice.rows.len() <= PAGE_SIZE);
                cache.mastery(&state.mastery_inputs());
                queries += 1;
            }
        }
        let each = started.elapsed() / queries;

        assert_eq!(cache.rebuilds(), built);
        println!(
            "SetQuery over 5000 rows: {each:?} on average, {worst:?} at worst (set_query + slice)"
        );
    }

    #[test]
    fn clearing_evidence_releases_cached_facts_outside_the_checklist() {
        let mut state = big_state(3);
        state.live_read = true;
        let facts = Arc::new(MasteryFacts::default());
        let weak = Arc::downgrade(&facts);
        state.checklist_live_facts = Some(facts);
        state.set_query(CollectionQuery {
            catalogue: true,
            ..Default::default()
        });
        assert!(state.checklist.seen_facts.is_some());
        state.set_query(CollectionQuery::default());
        state.live_read = false;
        state.policy = Some(AccessPolicy::COMPANION);
        state.clear_checklist_evidence();
        assert!(weak.upgrade().is_none());
        assert!(state.checklist.seen_facts.is_none());
        assert_eq!(state.checklist.counts.owned, 0);
        assert_eq!(state.checklist.counts.unowned, 0);
        assert_eq!(state.checklist.counts.unknown, state.checklist.rows.len());
    }

    #[test]
    fn turning_the_page_reuses_the_matches() {
        let mut state = big_state(5000);
        state.set_query(CollectionQuery {
            page: 2,
            ..CollectionQuery::default()
        });
        let matches = state.ordered.as_ref().map(Vec::as_ptr);

        state.set_query(CollectionQuery {
            page: 3,
            ..CollectionQuery::default()
        });

        assert_eq!(state.ordered.as_ref().map(Vec::as_ptr), matches);
        assert_eq!(state.query.page, 3);
    }
}
