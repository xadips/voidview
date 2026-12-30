//! Collection state and cached derived views.
use super::{
    AccessPolicy, Arc, BackendError, BackendHealth, CatalogIndex, CollectionQuery, CollectionRow,
    CollectionSlice, CollectionTotals, Ctx, HealthState, Holdings, InventoryBackend, InventoryRead,
    MasteryFacts, MasteryFilter, MasteryInputs, OverlayData, Ownership, PAGE_SIZE, RefreshState,
    RelicRewardIndex, RivenHoldings, SliceUpdate, SnapshotMeta, checklist, clamp_page, item_data,
    page_count, pricing, query, rows,
};

#[derive(Debug, Default)]
pub struct CollectionState {
    /// The entries as the backend reported them.
    pub(super) raw: Arc<[CollectionRow]>,
    /// `raw` described by the catalogue; mastery and the market read this layer.
    pub(super) rows: Arc<[CollectionRow]>,
    /// `rows` with prices; queries read this layer.
    pub(super) priced: Arc<[CollectionRow]>,
    pub(super) keys: query::RowIndex,
    /// Cached union for checklist queries.
    pub(super) checklist: checklist::ChecklistCache,
    pub(super) has_equip: bool,
    pub(super) totals: CollectionTotals,
    /// Which price floor `totals` was counted at.
    pub(super) totals_floor: u32,
    pub(super) query: CollectionQuery,
    /// The filters in force when `ordered` was computed.
    pub(super) filters: Option<query::Effective>,
    /// Matching row indices into `priced` in display order; `None` when stale.
    pub(super) ordered: Option<Vec<u32>>,
    /// `None` until the core announces it at startup; read as the most restrictive.
    pub(super) policy: Option<AccessPolicy>,
    pub(super) inventory: RefreshState,
    /// Whether the reader fault belongs to the current acquisition session.
    pub(super) session_reader_fault: bool,
    pub(super) snapshot: Option<SnapshotMeta>,
    pub(super) snapshot_live: bool,
    pub(super) display_saved: bool,
    pub(super) profile_preview: bool,
    pub(super) pending_preview_query: Option<CollectionQuery>,
    /// A saved or live inventory has been read, for the existing mastery slice.
    pub(super) read: bool,
    /// A successful live read since the last access downgrade.
    pub(super) live_read: bool,
    /// Invalidates reads started before the game or monitor disappeared.
    pub(super) inventory_generation: u64,
    pub(super) reading_generation: Option<u64>,
    pub(super) sync_after_stale_read: bool,
    pub(super) settle: Option<Arc<super::reads::Settle>>,
    pub(super) trade_batch: super::reads::TradeBatch,
    pub(super) batch_read: bool,
    pub(super) catalog: Option<Arc<CatalogIndex>>,
    pub(super) facts: Option<Arc<MasteryFacts>>,
    pub(super) checklist_live_facts: Option<Arc<MasteryFacts>>,
    pub(super) saved_facts: Option<Arc<MasteryFacts>>,
    pub(super) saved_facts_requested: bool,
    pub(super) saved_audit_id: Option<i64>,
    /// What the last read found, like `facts` kept only while inventory access lasts.
    pub(super) rivens: Option<Arc<RivenHoldings>>,
    pub(super) saved_rivens: Option<Arc<crate::rivens::SavedRivens>>,
    pub(super) saved_rivens_requested: bool,
    pub(super) saved_rivens_generation: u64,
    pub(super) saved_rivens_revision: u64,
    pub(super) saved_collection_revision: u64,
    pub(super) fake_session: bool,
    pub(super) items: item_data::ItemDataState,
    pub(super) pass: Option<pricing::PricePass>,
    pub(super) published: Option<Arc<CollectionSlice>>,
}

impl CollectionState {
    pub(crate) fn load(backend: &dyn InventoryBackend) -> (Self, Option<BackendError>) {
        let catalog = backend.load_catalog();
        let (saved, error) = match backend.load_saved() {
            Ok(saved) => (saved, None),
            Err(error) => (InventoryRead::default(), Some(error)),
        };
        let mut state = Self {
            read: saved.meta.is_some(),
            snapshot: saved.meta,
            saved_audit_id: saved.saved_audit_id,
            ..Self::default()
        };
        if let Some(index) = catalog {
            state.install_catalog(index, None, item_data::Via::Cache, None);
        }
        state.set_raw(saved.rows);
        state.refresh_view();
        (state, error)
    }

    pub(crate) fn inventory_running(&self) -> bool {
        self.inventory == RefreshState::Running
    }

    pub(crate) fn abort_profile_reads(&mut self) {
        self.invalidate_inventory_reads();
        self.reading_generation = None;
        self.sync_after_stale_read = false;
        self.settle = None;
        self.trade_batch.reset();
        self.batch_read = false;
        self.inventory = RefreshState::Idle;
    }

    pub(crate) fn resume_profile_read(&mut self) -> u64 {
        self.inventory = RefreshState::Running;
        self.reading_generation = Some(self.inventory_generation);
        self.inventory_generation
    }

    /// Rebind while preserving the generation of the acquisition currently being accepted.
    pub(crate) fn rebind(&mut self, saved: InventoryRead) {
        let mut next = Self {
            read: saved.meta.is_some(),
            snapshot: saved.meta,
            saved_audit_id: saved.saved_audit_id,
            ..Self::default()
        };
        next.saved_rivens_generation = self.saved_rivens_generation.wrapping_add(1);
        next.inventory_generation = self.inventory_generation;
        next.reading_generation = self.reading_generation;
        next.inventory = self.inventory;
        next.policy = self.policy;
        next.query = self.query.clone();
        next.catalog = self.catalog.take();
        next.items = std::mem::take(&mut self.items);
        next.set_raw(saved.rows);
        next.describe();
        next.refresh_view();
        *self = next;
    }

    pub(crate) fn slice(&self) -> CollectionSlice {
        let ordered = self.ordered.as_deref().unwrap_or_default();
        let rows = if self.query.catalogue {
            &self.checklist.rows
        } else {
            &self.priced
        };
        let start = (self.query.page - 1) * PAGE_SIZE;
        let page = ordered
            .get(start..)
            .unwrap_or_default()
            .iter()
            .take(PAGE_SIZE)
            .map(|&i| rows[i as usize].clone())
            .collect();
        CollectionSlice {
            query: self.query.clone(),
            rows: page,
            nearby_art: if self.query.catalogue {
                CollectionSlice::nearby_artwork(ordered.len(), self.query.page, |index| {
                    ordered.get(index).and_then(|&row| rows.get(row as usize))
                })
            } else {
                Arc::default()
            },
            total_entries: rows.len(),
            matching: ordered.len(),
            page_count: page_count(ordered.len()),
            totals: self.totals,
            checklist_counts: self.checklist.counts,
            checklist_group_progress: Arc::clone(&self.checklist.group_progress),
            ownership_verified: self.verified(),
            checklist_verified: self.checklist_verified(),
            has_equip_data: self.has_equip,
            inventory: self.inventory,
            live_read: self.live_read,
            item_catalog_loading: self.items.catalog_loading(),
            item_catalog_available: self.catalog.is_some(),
            item_catalog_source: self.items.catalog_via(),
            item_catalog_fetched_unix: self.items.catalog_stamp(),
            catalog_freshness: self
                .items
                .freshness(item_data::ItemKind::Catalog, self.catalog.is_some()),
            relic_freshness: self.items.freshness(item_data::ItemKind::Relics, false),
            prices_freshness: self.items.freshness(item_data::ItemKind::Prices, false),
            recipes_freshness: self.items.freshness(item_data::ItemKind::Recipes, false),
            pricing: self.pass.as_ref().map(pricing::PricePass::progress),
            snapshot: self.snapshot.clone(),
            snapshot_live: self.snapshot_live
                && self.live_read
                && !self.display_saved
                && self.inventory != RefreshState::Failed,
            relic_catalog: self.items.relics.clone(),
            craft_catalog: self.items.recipes.clone(),
            relic_holdings: self
                .live_inventory_verified()
                .then(|| self.relic_holdings(self.checklist_live_facts.as_ref())),
            saved_relic_holdings: (self.verified()
                && self.snapshot.is_some()
                && (!self.live_read
                    || self.display_saved
                    || self.inventory == RefreshState::Failed))
                .then(|| self.relic_holdings(self.saved_facts.as_ref())),
            mastery_helper_holdings: self
                .live_inventory_verified()
                .then(|| self.mastery_helper_holdings(self.checklist_live_facts.as_ref()))
                .flatten(),
            saved_mastery_helper_holdings: self
                .saved_display_at()
                .and_then(|_| self.mastery_helper_holdings(self.saved_facts.as_ref())),
            overlay_data: OverlayData {
                catalog: self.catalog.clone(),
                prices: self.items.prices.clone(),
            },
        }
    }

    /// The relics held, and whether one absent from `facts` can be counted as zero.
    fn relic_holdings(&self, facts: Option<&Arc<MasteryFacts>>) -> super::RelicHoldings {
        super::RelicHoldings {
            rows: self
                .rows
                .iter()
                .filter(|row| row.category == Some(super::Category::Relic))
                .cloned()
                .collect(),
            absence_known: facts.is_some_and(|facts| {
                facts.checklist_absence_known(
                    "/Lotus/Types/Game/Projections/",
                    Some(super::Category::Relic),
                    false,
                )
            }),
        }
    }

    fn mastery_helper_holdings(
        &self,
        facts: Option<&Arc<MasteryFacts>>,
    ) -> Option<super::MasteryHelperHoldings> {
        facts.map(|facts| super::MasteryHelperHoldings {
            rows: Arc::clone(&self.rows),
            facts: Arc::clone(facts),
        })
    }

    /// The slice to publish at startup, recorded so the first change is compared against it.
    pub(crate) fn initial_slice(&mut self) -> Arc<CollectionSlice> {
        let slice = Arc::new(self.slice());
        self.published = Some(Arc::clone(&slice));
        slice
    }

    /// What mastery is derived from.
    pub(crate) fn mastery_inputs(&self) -> MasteryInputs<'_> {
        MasteryInputs {
            rows: &self.rows,
            catalog: self.catalog.as_ref(),
            facts: if self.saved_display_at().is_some() {
                self.saved_facts.as_ref()
            } else {
                self.facts.as_ref()
            },
            facts_saved: self.saved_display_at().is_some(),
            inventory_read: self.read,
        }
    }

    /// The rivens the last read found; `None` without inventory access.
    pub(crate) fn rivens(&self) -> Option<&Arc<RivenHoldings>> {
        if (self.display_saved || self.inventory == RefreshState::Failed)
            && self.saved_rivens.is_some()
        {
            None
        } else {
            self.rivens.as_ref()
        }
    }

    pub(crate) fn saved_rivens(&self) -> Option<&Arc<crate::rivens::SavedRivens>> {
        if self.rivens.is_none() || self.display_saved || self.inventory == RefreshState::Failed {
            self.saved_rivens.as_ref()
        } else {
            None
        }
    }

    /// The relic catalogue (which relics drop what), `None` until item data has loaded it.
    pub(crate) fn relic_index(&self) -> Option<Arc<RelicRewardIndex>> {
        self.items
            .relics
            .as_ref()
            .map(|read| Arc::clone(&read.index))
    }

    /// Whether the most recent relic catalogue load failed.
    pub(crate) fn relic_index_failed(&self) -> bool {
        self.items.relics_failed()
    }

    /// What market reconciliation compares orders against.
    pub(crate) fn holdings(&self) -> Holdings<'_> {
        Holdings {
            rows: &self.rows,
            snapshot: self.snapshot.as_ref(),
            verified: self.live_inventory_verified(),
            facts: if self.saved_display_at().is_some() {
                self.saved_facts.as_ref()
            } else {
                self.checklist_live_facts.as_ref()
            },
            catalog: self.catalog.as_ref(),
        }
    }

    pub(super) fn verified_snapshot_at(&self) -> Option<u64> {
        self.verified()
            .then_some(self.snapshot.as_ref())
            .flatten()
            .and_then(|meta| u64::try_from(meta.observed_at().unix_seconds()).ok())
    }

    pub(crate) fn selling_inputs(&self) -> crate::selling::Inputs<'_> {
        // During an acquisition the currently displayed rows describe the previous snapshot.
        // Keep them available as a preview, including on a retry after a failed read.
        let refreshing_snapshot = (self.inventory == RefreshState::Running)
            .then(|| self.verified_snapshot_at())
            .flatten();
        crate::selling::Inputs {
            rows: &self.priced,
            catalog: self.catalog.as_ref(),
            crafts: self.items.recipes.as_ref().map(|read| &read.index),
            prices: self.items.prices.as_ref(),
            verified: self.live_inventory_verified() && refreshing_snapshot.is_none(),
            saved_at: refreshing_snapshot.or_else(|| self.saved_display_at()),
        }
    }

    pub(super) fn saved_display_at(&self) -> Option<u64> {
        (!self.live_read || self.display_saved || self.inventory == RefreshState::Failed)
            .then(|| self.verified_snapshot_at())
            .flatten()
    }

    pub(crate) fn inventory_generation_is_current(&self, generation: u64) -> bool {
        self.inventory_generation == generation
    }

    pub(crate) fn invalidate_inventory_reads(&mut self) {
        self.inventory_generation = self.inventory_generation.wrapping_add(1);
        self.sync_after_stale_read = false;
    }

    /// A sale makes the last inventory a display-only snapshot; do not start a read.
    pub(crate) fn on_sale(&mut self, ctx: &mut Ctx<'_>) {
        if self.absorb_pending_stock_change(ctx) {
            return;
        }
        let queued = self.batch_read && self.inventory_running();
        self.mark_trade_stale(queued, ctx);
    }

    pub(super) fn absorb_pending_stock_change(&mut self, ctx: &mut Ctx<'_>) -> bool {
        if self.reading_generation != Some(self.inventory_generation)
            || !self
                .settle
                .as_ref()
                .is_some_and(|settle| settle.defer_if_waiting(super::reads::STOCK_SETTLE))
        {
            return false;
        }
        self.display_saved = true;
        self.publish(ctx);
        true
    }

    pub(super) fn mark_trade_stale(&mut self, queue_read: bool, ctx: &mut Ctx<'_>) {
        self.invalidate_for_sale(queue_read);
        self.publish(ctx);
    }

    fn invalidate_for_sale(&mut self, queue_read: bool) {
        let queued = self.sync_after_stale_read || queue_read;
        self.invalidate_inventory_reads();
        self.sync_after_stale_read = queued;
        self.display_saved = true;
    }

    pub(crate) fn on_game_lost(&mut self, ctx: &mut Ctx<'_>) {
        self.trade_batch.reset();
        self.batch_read = false;
        let session_fault = std::mem::take(&mut self.session_reader_fault);
        ctx.update_health(|health| {
            health.acquisition_stages.clear();
            if health.game_reader.state == HealthState::Ready
                || (session_fault && health.game_reader.state != HealthState::Off)
            {
                health.game_reader = BackendHealth::new(HealthState::Idle, "Waiting for Warframe")
                    .with_last_success(health.game_reader.last_success);
            }
        });
        self.display_saved = true;
        self.publish(ctx);
    }

    pub(super) fn verified(&self) -> bool {
        self.policy.is_some_and(|policy| policy.acquire_inventory)
    }

    pub(super) fn live_inventory_verified(&self) -> bool {
        self.verified()
            && self.live_read
            && !self.display_saved
            && self.inventory != RefreshState::Failed
    }

    pub(super) fn checklist_verified(&self) -> bool {
        self.live_inventory_verified() && self.catalog.is_some()
    }

    pub(super) fn checklist_data_available(&self) -> bool {
        self.checklist_verified()
            || self.saved_display_at().is_some()
            || (self.verified() && self.live_read && !self.display_saved && self.snapshot.is_none())
    }

    /// Takes the entries as the backend reported them and describes them by the catalogue.
    pub(super) fn set_raw(&mut self, raw: Vec<CollectionRow>) {
        self.raw = raw.into();
        self.describe();
    }

    /// Re-describes the entries after the catalogue changed. The rows keep their `Arc` when
    /// nothing about them changed, which is what lets mastery skip a rebuild.
    pub(super) fn describe(&mut self) {
        let described = rows::enrich(
            &self.raw,
            self.catalog.as_deref(),
            self.items.ducats.as_deref(),
        );
        if *self.rows != *described {
            self.rows = described.into();
            self.keys = query::RowIndex::new(&self.rows);
        }
        self.price();
    }

    /// Re-prices the rows after the table changed.
    pub(super) fn price(&mut self) {
        let priced = rows::price(&self.rows, self.items.prices.as_deref());
        if *self.priced != *priced {
            self.has_equip = query::has_equip_data(&priced);
            self.priced = priced.into();
            self.totals_floor = u32::MAX;
            self.ordered = None;
        }
    }

    /// Brings the page, the matches and the totals up to date with the query, the policy and the
    /// rows. An effective filter that changed since the last time sends the page back to the first.
    pub(super) fn refresh_view(&mut self) {
        if self.query.catalogue {
            self.rebuild_checklist();
        }
        let verified = if self.query.catalogue {
            self.checklist_data_available()
        } else {
            self.verified()
        };
        if !verified {
            self.query.ownership = Ownership::All;
            self.query.mastery = MasteryFilter::All;
            self.query.spare_only = false;
            self.query.unequipped_only = false;
        }
        let filters = query::Effective::new(&self.query, verified, self.has_equip);
        if self.filters.as_ref() != Some(&filters) {
            if self.filters.is_some() {
                self.query.page = 1;
            }
            self.filters = Some(filters);
            self.ordered = None;
        }
        if self.ordered.is_none() {
            let filters = self.filters.as_ref().expect("set above");
            let (rows, keys) = if self.query.catalogue {
                (&self.checklist.rows, &self.checklist.keys)
            } else {
                (&self.priced, &self.keys)
            };
            self.ordered = Some(query::select(rows, keys, filters));
        }
        if self.totals_floor != self.query.price_floor {
            self.totals = query::totals(&self.priced, self.query.price_floor);
            self.totals_floor = self.query.price_floor;
        }
        let matching = self.ordered.as_ref().map_or(0, Vec::len);
        self.query.page = clamp_page(self.query.page, matching);
    }

    pub(super) fn set_query(&mut self, query: CollectionQuery) {
        self.query = query.normalized();
        self.refresh_view();
    }

    /// Publishes the slice unless it equals the one already published.
    pub(super) fn publish(&mut self, ctx: &mut Ctx<'_>) {
        self.refresh_view();
        self.publish_refreshed(ctx);
    }

    pub(super) fn publish_refreshed(&mut self, ctx: &mut Ctx<'_>) {
        let slice = self.slice();
        if self.published.as_deref() == Some(&slice) {
            return;
        }
        let slice = Arc::new(slice);
        self.published = Some(Arc::clone(&slice));
        ctx.publish(SliceUpdate::Collection(slice));
    }
}

#[cfg(test)]
mod profile_rebind_tests {
    use super::*;

    #[test]
    fn sale_preserves_queued_refresh_while_invalidating_stock() {
        let mut state = CollectionState::default();
        state.invalidate_for_sale(false);
        assert!(!state.sync_after_stale_read);
        assert!(state.display_saved);
        state.invalidate_for_sale(true);
        assert!(state.sync_after_stale_read);
        state.invalidate_for_sale(false);
        assert!(state.sync_after_stale_read);
    }

    #[test]
    fn rebind_invalidates_previous_profile_saved_callbacks() {
        let mut state = CollectionState {
            saved_rivens_generation: 42,
            live_read: true,
            snapshot_live: true,
            ..CollectionState::default()
        };
        state.rebind(InventoryRead::default());
        assert_eq!(state.saved_rivens_generation, 43);
        assert!(!state.live_read);
        assert!(!state.snapshot_live);
    }
}
