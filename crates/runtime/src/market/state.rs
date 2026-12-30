//! Market state, credential generations and derived account views.
use super::{
    Account, Arc, AtomicBool, AtomicU64, BackendHealth, CancelToken, Capability, CollectionRow,
    Ctx, Event, Finished, HashMap, HashSet, HealthState, Holdings, IntentId, LinkState,
    ListableRow, MarketBackend, MarketError, MarketItems, MarketOrder, MarketSlice, OrderKind,
    OrderRow, OrderStatus, Ordering, Outcome, PanicDetails, PanicScope, Presence, PresenceLink,
    PresenceView, ReconciledOrder, RefCell, Shared, SnapshotInstant, Ticket, Work, core, degraded,
    listable_rows, order_row, reconcile_orders,
};

use super::reconcile::zero_ownership_known;
use crate::slices::same_arc;

#[derive(Default)]
pub(super) struct PresenceState {
    pub(super) link: Option<Arc<dyn PresenceLink>>,
    pub(super) link_id: u64,
    pub(super) committed: Option<Presence>,
    pub(super) wanted: Option<Presence>,
    pub(super) auto: bool,
}

pub(super) struct ConnectGate {
    pub(super) epoch: u64,
    pub(super) ready: CancelToken,
    pub(super) allowed: Arc<AtomicBool>,
}

fn restore_server_timestamps(projected: &mut [OrderRow], raw: Option<&[MarketOrder]>) {
    let Some(raw) = raw else { return };
    debug_assert_eq!(projected.len(), raw.len());
    for (row, order) in projected.iter_mut().zip(raw.iter()) {
        debug_assert_eq!(row.order_id, order.id);
        row.updated_at = order.updated_at.map(SnapshotInstant::unix_seconds);
    }
}

/// What the reconciliation was last computed from. Held `Arc`s keep their allocations alive, so a
/// pointer match cannot be a different value at a reused address.
pub(super) struct Inputs {
    pub(super) link: LinkState,
    pub(super) verified: bool,
    pub(super) rows: Option<Arc<[CollectionRow]>>,
    pub(super) observed: Option<SnapshotInstant>,
    pub(super) facts: Option<Arc<warframe_acquisition::MasteryFacts>>,
    pub(super) catalog: Option<Arc<warframe_acquisition::CatalogIndex>>,
    pub(super) orders: Option<Arc<[MarketOrder]>>,
    pub(super) items: Option<Arc<MarketItems>>,
    pub(super) sets: Arc<crate::selling::SetDetails>,
}

impl Inputs {
    pub(super) fn same(&self, other: &Self) -> bool {
        fn arcs<T: ?Sized>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
            same_arc(a.as_ref(), b.as_ref())
        }
        self.link == other.link
            && self.verified == other.verified
            && self.observed == other.observed
            && arcs(&self.rows, &other.rows)
            && arcs(&self.facts, &other.facts)
            && arcs(&self.catalog, &other.catalog)
            && arcs(&self.orders, &other.orders)
            && arcs(&self.items, &other.items)
            && (Arc::ptr_eq(&self.sets, &other.sets) || self.sets == other.sets)
    }
}

pub struct MarketState {
    pub(super) shared: Arc<Shared>,
    /// The account whose credential the core has confirmed; reservations are not approvals.
    pub(super) account_generation: Option<u64>,
    pub(super) identity: Option<crate::Secret>,
    pub(super) identity_recovery_attempted: bool,
    pub(super) identity_revision: u64,
    pub(super) link: LinkState,
    pub(super) signed_out: bool,
    pub(super) clear_failed: bool,
    /// Generation of a sign-out whose store clear is still in flight; cleared once `SignedOut`
    /// arrives or a newer credential advances the generation.
    pub(super) clearing: Option<u64>,
    /// The orders as the last read found them.
    pub(super) orders: Option<Arc<[MarketOrder]>>,
    pub(super) fetched_at: Option<u64>,
    pub(super) next_seq: u64,
    /// Reads stamped below this are older than what is held.
    pub(super) min_seq: u64,
    /// Orders with a write in flight.
    pub(super) writing: HashMap<String, IntentId>,
    pub(super) profile_writes: CancelToken,
    /// Per in-flight write: whether it only changes listing terms of an order the inventory
    /// snapshot already covered.
    pub(super) writing_stock: HashMap<IntentId, bool>,
    pub(super) writing_batch: HashMap<IntentId, Vec<String>>,
    pub(super) writing_sales: HashSet<IntentId>,
    pub(super) sale_stock_lost: bool,
    /// An edit needed a newer inventory snapshot since the core last asked.
    stock_changed: bool,
    /// Order `(id -> updated_at unix seconds)` written by Voidview itself with a non-sale edit,
    /// so our own listing updates do not invalidate a live inventory snapshot.
    pub(super) local_order_updates: HashMap<String, i64>,
    pub(super) presence: PresenceState,
    pub(super) retiring: Vec<Arc<dyn PresenceLink>>,
    pub(super) connecting: HashSet<u64>,
    pub(super) connect_gates: Vec<ConnectGate>,
    pub(super) retirement_count: usize,
    pub(super) retirement_failed: bool,
    pub(super) deferred_outcomes: Vec<(IntentId, Outcome)>,
    pub(super) retirement_waiters: HashSet<IntentId>,
    pub(super) retirement_revision: u64,
    pub(super) game_running: bool,
    pub(super) inputs: Option<Inputs>,
    pub(super) reconciled: Arc<[ReconciledOrder]>,
    pub(super) rows: Arc<[OrderRow]>,
    pub(super) listable: Arc<[String]>,
    pub(super) listable_details: Arc<[ListableRow]>,
    pub(super) listable_sets: Arc<[super::ListableSet]>,
    pub(super) set_commitments: Arc<[(String, Option<u64>)]>,
    /// The composer's item list and the table it was built from, rebuilt only when a new table
    /// arrives.
    pub(super) item_options: Arc<[super::MarketItemOption]>,
    pub(super) browse_only: Arc<[super::MarketItemOption]>,
    options_source: Option<Arc<MarketItems>>,
    /// The slice last handed to the hub, so an unchanged one is not published again.
    pub(super) published: RefCell<Option<MarketSlice>>,
}

impl Default for MarketState {
    fn default() -> Self {
        Self {
            shared: Arc::default(),
            account_generation: Some(0),
            identity: None,
            identity_recovery_attempted: false,
            identity_revision: 0,
            link: LinkState::Unlinked,
            signed_out: false,
            clear_failed: false,
            clearing: None,
            orders: None,
            fetched_at: None,
            next_seq: 0,
            min_seq: 0,
            writing: HashMap::new(),
            profile_writes: CancelToken::new(),
            writing_stock: HashMap::new(),
            writing_batch: HashMap::new(),
            writing_sales: HashSet::new(),
            sale_stock_lost: false,
            stock_changed: false,
            local_order_updates: HashMap::new(),
            presence: PresenceState::default(),
            retiring: Vec::new(),
            connecting: HashSet::new(),
            connect_gates: Vec::new(),
            retirement_count: 0,
            retirement_failed: false,
            deferred_outcomes: Vec::new(),
            retirement_waiters: HashSet::new(),
            retirement_revision: 0,
            game_running: false,
            inputs: None,
            reconciled: Arc::default(),
            rows: Arc::default(),
            listable: Arc::default(),
            listable_details: Arc::default(),
            listable_sets: Arc::default(),
            set_commitments: Arc::default(),
            item_options: Arc::default(),
            browse_only: Arc::default(),
            options_source: None,
            published: RefCell::new(None),
        }
    }
}

/// What the interface says about a failure. Every one is shown to a player, so none names a
/// credential value or an address. The sign-in route being gone points at the path that still
/// works: a player told their password failed will change a password that was never the problem.
pub const fn failure_message(error: MarketError) -> &'static str {
    match error {
        MarketError::Unreachable => "warframe.market could not be reached",
        MarketError::RateLimited => "warframe.market is limiting requests; try again shortly",
        MarketError::Unauthorized => "The linked account needs signing in again",
        MarketError::Forbidden => "warframe.market refused this request",
        MarketError::Rejected => "warframe.market did not accept those details",
        MarketError::SigninUnavailable => {
            "Signing in from the app is unavailable; link with a pasted token instead"
        }
        MarketError::Malformed => "warframe.market sent a response this version cannot read",
        MarketError::CredentialUnavailable => "The credential could not be saved on this machine",
    }
}

fn project_set_owned(
    projected: &mut [OrderRow],
    items: &MarketItems,
    holdings: Holdings<'_>,
    can_display_inventory: bool,
    evidence: bool,
    sets: &crate::selling::SetDetails,
    display_rows: &[CollectionRow],
) {
    if can_display_inventory && holdings.snapshot.is_some() {
        for row in projected {
            if !super::intents::set_listing_matches(row, items) {
                continue;
            }
            let Some(Ok(set)) = sets.get(&row.item_id) else {
                continue;
            };
            if !super::intents::set_order_matches(row, set, items, None) {
                continue;
            }
            if let Some((owned, _)) = super::intents::set_stock(
                &row.item_id,
                set,
                display_rows,
                &[],
                items,
                sets,
                holdings.snapshot.map(|s| s.observed_at().unix_seconds()),
            ) {
                row.display_owned = Some(owned);
                row.owned_saved = !evidence;
            }
        }
    }
}

fn project_add_lot(
    projected: &mut [OrderRow],
    rows: &[CollectionRow],
    items: &MarketItems,
    sets: &crate::selling::SetDetails,
    snapshot: Option<&local_store::SnapshotMeta>,
    evidence: bool,
) {
    let available: Vec<bool> = projected
        .iter()
        .map(|row| {
            super::intents::can_add_lot(
                row,
                projected,
                rows,
                items,
                sets,
                snapshot.map(|s| s.observed_at().unix_seconds()),
            )
        })
        .collect();
    for (row, can_add) in projected.iter_mut().zip(available) {
        row.can_add_lot = evidence && can_add;
    }
}

impl MarketState {
    pub(crate) fn retirement_revision(&self) -> u64 {
        self.retirement_revision
    }

    pub(crate) fn wait_for_retirement(
        &mut self,
        intent: Option<IntentId>,
        previous: u64,
        explicit: bool,
        is_write: bool,
    ) {
        let pending =
            self.retirement_pending() || self.retirement_failed || !self.retiring.is_empty();
        if let Some(intent) = intent
            && !is_write
            && pending
            && (explicit || previous != self.retirement_revision)
        {
            self.retirement_waiters.insert(intent);
        }
    }

    pub(super) fn retirement_pending(&self) -> bool {
        self.retirement_count > 0
            || self
                .connecting
                .iter()
                .any(|epoch| *epoch != self.shared.presence_epoch())
    }

    pub(super) fn release_connect_gates(&mut self) {
        let epoch = self.shared.presence_epoch();
        let blocked = self.retirement_pending();
        let failed = self.retirement_failed;
        self.connect_gates.retain(|gate| {
            if gate.epoch == epoch && blocked {
                return true;
            }
            gate.allowed
                .store(gate.epoch == epoch && !failed, Ordering::SeqCst);
            gate.ready.cancel();
            false
        });
    }

    pub(crate) fn account_identity(&self) -> Option<&str> {
        (self.link == LinkState::Linked
            && self.account_generation == Some(self.shared.generation()))
        .then(|| self.identity.as_ref().map(|identity| identity.expose()))
        .flatten()
    }

    pub(crate) fn apply_missing_credential(&mut self) {
        if let Some(generation) = self.account_generation
            && let Some(next) = self.shared.missing_epoch(generation)
        {
            self.clear_account();
            self.account_generation = Some(next);
            self.identity_recovery_attempted = false;
        }
    }

    pub(crate) fn known_order_ids(&self, trade_at: u64) -> Option<Arc<[String]>> {
        if !self.fetched_at.is_some_and(|at| at > 0 && at < trade_at) {
            return None;
        }
        self.orders
            .as_ref()
            .map(|orders| orders.iter().map(|order| order.id.clone()).collect())
    }

    pub(crate) fn credential_generation(&self) -> u64 {
        self.shared.generation()
    }

    pub(crate) fn credential_generation_matches(&self, generation: u64) -> bool {
        generation == self.shared.generation()
            && self
                .account_generation
                .is_none_or(|current| current == generation)
    }

    pub(crate) fn identity_stamp(&self) -> (Option<u64>, u64) {
        (self.account_generation, self.identity_revision)
    }

    /// Stop ownership-dependent writes that have not yet passed request admission.
    pub(crate) fn retire_profile_writes(&mut self) {
        self.profile_writes.cancel();
        self.profile_writes = CancelToken::new();
    }

    pub(crate) fn shutdown_write_results(&self) -> Vec<(IntentId, Outcome)> {
        self.shared.shutdown_write_results()
    }

    pub(crate) fn slice(&self, backend: &dyn MarketBackend) -> MarketSlice {
        let slice = self.build(backend);
        *self.published.borrow_mut() = Some(slice.clone());
        slice
    }

    pub(super) fn build(&self, backend: &dyn MarketBackend) -> MarketSlice {
        let mut listed_platinum = 0u32;
        let mut flagged = 0;
        for entry in self.reconciled.iter() {
            let order = &entry.order;
            if order.visible && order.kind == OrderKind::Sell {
                // `platinum` prices one trade rather than one unit.
                let value = order
                    .platinum
                    .saturating_mul(order.quantity / order.per_trade.max(1));
                listed_platinum = listed_platinum.saturating_add(value);
            }
            if matches!(
                entry.status,
                OrderStatus::Missing | OrderStatus::Overshoot { .. }
            ) {
                flagged += 1;
            }
        }
        MarketSlice {
            account_generation: self
                .account_generation
                .unwrap_or_else(|| self.shared.generation()),
            link: self.link,
            clear_failed: self.clear_failed,
            backing: Some(backend.secrets().backing()),
            backing_note: backend.secrets_note(),
            orders: Arc::clone(&self.rows),
            fetched_at: self.fetched_at,
            listed_platinum,
            flagged,
            listable: Arc::clone(&self.listable),
            listable_details: Arc::clone(&self.listable_details),
            listable_sets: Arc::clone(&self.listable_sets),
            set_commitments: Arc::clone(&self.set_commitments),
            item_options: Arc::clone(&self.item_options),
            browse_only: Arc::clone(&self.browse_only),
            presence: PresenceView {
                status: self.presence.committed,
                wanted: self.presence.wanted,
                auto: self.presence.auto,
            },
        }
    }

    pub(crate) fn work(&self, backend: &Arc<dyn MarketBackend>) -> Work {
        self.work_at(backend, self.shared.generation())
    }

    pub(crate) fn cached_public_items(&self) -> Option<Arc<MarketItems>> {
        self.shared.items()
    }

    pub(super) fn work_at(&self, backend: &Arc<dyn MarketBackend>, generation: u64) -> Work {
        Work {
            backend: Arc::clone(backend),
            shared: Arc::clone(&self.shared),
            generation,
            cancel: CancelToken::new(),
            secondary_cancel: None,
            panic_generation: Arc::new(AtomicU64::new(generation)),
            panic_linked: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(super) fn ticket(&mut self, generation: u64) -> Ticket {
        let ticket = Ticket {
            generation,
            seq: self.next_seq,
        };
        self.next_seq += 1;
        ticket
    }

    pub(super) fn spawn(
        &self,
        backend: &Arc<dyn MarketBackend>,
        ctx: &mut Ctx<'_>,
        name: &'static str,
        intent: IntentId,
        panic: PanicDetails,
        job: impl FnOnce(Work) -> Finished + Send + 'static,
    ) -> Outcome {
        let work = match panic.generation {
            Some(generation) => self.work_at(backend, generation),
            None => self.work(backend),
        };
        let scope = if name == "market-presence-connect" {
            PanicScope::Presence {
                epoch: self.shared.presence_epoch(),
                link_id: None,
                generation: Some(work.generation),
            }
        } else {
            PanicScope::Credential(Arc::clone(&work.panic_generation))
        };
        let on_panic = core::Event::Market(Event(Finished::Panicked {
            intent: Some(intent),
            name,
            scope,
            initial_generation: work.generation,
            linked: Arc::clone(&work.panic_linked),
            order: panic.order,
            read_seq: panic.read_seq,
        }));
        match ctx.spawn(
            name,
            Capability::Network,
            Some(intent),
            on_panic,
            move |cancel| core::Event::Market(Event(job(work.with_cancel(cancel)))),
        ) {
            Ok(()) => Outcome::Accepted,
            Err(error) => Outcome::Failed(error),
        }
    }

    /// Forgets everything the old credential's account held.
    pub(super) fn clear_account(&mut self) {
        self.retire_profile_writes();
        self.release_presence();
        self.link = LinkState::Unlinked;
        self.identity = None;
        self.orders = None;
        self.fetched_at = None;
        self.writing.clear();
        self.writing_stock.clear();
        self.writing_batch.clear();
        self.local_order_updates.clear();
    }

    pub(super) fn invalidate_unconfirmed_credential(&mut self) {
        self.account_generation = None;
        self.signed_out = false;
        self.clearing = None;
        self.clear_account();
        self.link = LinkState::NeedsRelink;
    }

    pub(super) fn release_write(&mut self, order: Option<String>, intent: IntentId) {
        if let Some(order) = order
            && self.writing.get(&order) == Some(&intent)
        {
            self.writing.remove(&order);
            self.writing_stock.remove(&intent);
            self.writing_batch.remove(&intent);
        }
    }

    /// Whether the verified inventory snapshot already covers this order. An edit may carry that
    /// coverage forward but never create it: a sale or an outside change stays unverified.
    pub(super) fn order_covered(&self, order_id: &str) -> bool {
        let observed = self
            .inputs
            .as_ref()
            .filter(|inputs| inputs.verified)
            .and_then(|inputs| inputs.observed)
            .map(SnapshotInstant::unix_seconds);
        let updated = self
            .reconciled
            .iter()
            .find(|entry| entry.order.id == order_id)
            .and_then(|entry| entry.order.updated_at)
            .map(SnapshotInstant::unix_seconds);
        observed
            .zip(updated)
            .is_some_and(|(observed, updated)| observed > updated)
    }

    /// The order a create added: the only one absent from the previous list. More than one new
    /// order means something else changed too, so none is trusted.
    pub(super) fn created_order(&self, account: &Account) -> Option<String> {
        let Account::Orders { orders, .. } = account else {
            return None;
        };
        let previous = self.orders.as_deref()?;
        let mut added = orders
            .iter()
            .filter(|order| previous.iter().all(|known| known.id != order.id));
        let created = added.next()?;
        added.next().is_none().then(|| created.id.clone())
    }

    pub(super) fn mark_stock_changed(&mut self) {
        self.stock_changed = true;
    }

    pub(crate) fn take_sale_stock_lost(&mut self) -> bool {
        std::mem::take(&mut self.sale_stock_lost)
    }

    pub(crate) fn take_stock_changed(&mut self) -> bool {
        std::mem::take(&mut self.stock_changed)
    }

    fn adjusted_orders(
        &mut self,
        orders: Option<&[MarketOrder]>,
        snapshot: Option<&local_store::SnapshotMeta>,
    ) -> Option<Vec<MarketOrder>> {
        let snap = snapshot?;
        let observed = snap.observed_at().unix_seconds();
        self.local_order_updates.retain(|_, ts| *ts >= observed);
        let orders = orders.filter(|_| !self.local_order_updates.is_empty())?;
        let covered = SnapshotInstant::from_unix_seconds(observed.saturating_sub(1)).ok()?;
        Some(
            orders
                .iter()
                .map(|order| {
                    let mut order = order.clone();
                    if order.updated_at.is_some_and(|updated| {
                        updated >= snap.observed_at()
                            && self.local_order_updates.get(&order.id)
                                == Some(&updated.unix_seconds())
                    }) {
                        order.updated_at = Some(covered);
                    }
                    order
                })
                .collect(),
        )
    }

    pub(super) fn is_clearing(&self) -> bool {
        self.clearing == Some(self.shared.generation())
    }

    pub(super) fn set_account(&mut self, account: Account, ctx: &mut Ctx<'_>) {
        match account {
            Account::Unlinked => {
                self.clear_account();
                ctx.update_health(|health| {
                    health.market = BackendHealth::new(HealthState::Idle, NO_ACCOUNT);
                });
            }
            Account::NeedsRelink => {
                self.clear_account();
                self.link = LinkState::NeedsRelink;
                ctx.update_health(|health| {
                    health.market =
                        degraded(failure_message(MarketError::Unauthorized), &health.market);
                });
            }
            Account::Orders {
                orders,
                fetched_at,
                kept,
                identity,
                retry_identity,
            } => {
                if retry_identity && self.identity.is_none() {
                    self.identity_recovery_attempted = false;
                }
                if identity.is_some() && self.identity != identity {
                    self.identity = identity;
                    self.identity_revision = self.identity_revision.wrapping_add(1);
                }
                self.link = LinkState::Linked;
                self.orders = Some(orders.into());
                self.fetched_at = Some(fetched_at);
                ctx.update_health(|health| {
                    health.market = if kept {
                        BackendHealth::new(HealthState::Ready, "Orders synchronized")
                            .with_last_success(Some(fetched_at))
                    } else {
                        // The read worked; the renewed token did not reach the store, and the
                        // next sign-in problem would be a surprise.
                        degraded(
                            failure_message(MarketError::CredentialUnavailable),
                            &health.market,
                        )
                        .with_last_success(Some(fetched_at))
                    };
                });
            }
        }
    }

    /// A failed read keeps the orders already held: the list is still the truth as of when it was
    /// fetched, and its age is on the screen.
    pub(super) fn record_failure(error: MarketError, ctx: &mut Ctx<'_>) {
        ctx.update_health(|health| {
            health.market = degraded(failure_message(error), &health.market);
        });
    }

    pub(super) fn reconcile(
        &mut self,
        holdings: Holdings<'_>,
        can_display_inventory: bool,
        evidence: bool,
        sets: &Arc<crate::selling::SetDetails>,
    ) {
        let items = self.shared.items();
        self.refresh_item_options(items.as_ref());
        let inputs = Inputs {
            link: self.link,
            verified: evidence,
            rows: can_display_inventory.then(|| Arc::clone(holdings.rows)),
            observed: holdings
                .snapshot
                .filter(|_| can_display_inventory)
                .map(local_store::SnapshotMeta::observed_at),
            facts: can_display_inventory
                .then(|| holdings.facts.cloned())
                .flatten(),
            catalog: can_display_inventory
                .then(|| holdings.catalog.cloned())
                .flatten(),
            orders: self.orders.clone(),
            items,
            sets: Arc::clone(sets),
        };
        if self.inputs.as_ref().is_some_and(|p| p.same(&inputs)) {
            return;
        }
        let rows: &[CollectionRow] = if evidence { holdings.rows } else { &[] };
        let snapshot = holdings.snapshot.filter(|_| evidence);
        let adjusted_orders = self.adjusted_orders(inputs.orders.as_deref(), snapshot);
        let effective_orders = adjusted_orders.as_deref().or(inputs.orders.as_deref());
        let display_rows: &[CollectionRow] =
            if evidence || can_display_inventory && holdings.snapshot.is_some() {
                holdings.rows
            } else {
                &[]
            };
        self.reconciled = match (effective_orders, &inputs.items) {
            (Some(orders), Some(items)) => reconcile_orders(orders, items, rows, snapshot).into(),
            _ => Arc::default(),
        };
        self.rows = inputs.items.as_ref().map_or_else(Arc::default, |items| {
            let mut projected: Vec<OrderRow> = self
                .reconciled
                .iter()
                .map(|entry| order_row(entry, items))
                .collect();
            for row in &mut projected {
                let mut exact = display_rows.iter().filter(|held| {
                    items.holding_listing(&held.id).is_some_and(|listing| {
                        listing.item_id == row.item_id
                            && listing.rank == row.rank
                            && listing.subtype == row.subtype.as_deref()
                    })
                });
                let held = exact.next();
                if exact.next().is_none() {
                    if let Some(held) = held {
                        row.row_id = Some(held.id.clone());
                        row.category = held.category;
                        row.image_name = held.image_name.clone();
                        if row.comparison_supported
                            && holdings.snapshot.is_some()
                            && (!held.id.starts_with("/Lotus/Upgrades/Mods/Randomized/Raw")
                                || held.tradable_copies.is_some())
                        {
                            row.display_owned = Some(held.market_quantity());
                            row.owned_saved = !evidence;
                            if evidence
                                && snapshot.zip(row.updated_at).is_some_and(
                                    |(snapshot, updated)| {
                                        snapshot.observed_at().unix_seconds() > updated
                                    },
                                )
                            {
                                row.owned = Some(held.market_quantity());
                            }
                        }
                    } else if evidence && row.status == OrderStatus::Missing && row.row_id.is_some()
                    {
                        row.owned = Some(0);
                        row.display_owned = Some(0);
                    } else if zero_ownership_known(row, items, holdings, can_display_inventory) {
                        row.display_owned = Some(0);
                        row.owned_saved = !evidence;
                    }
                }
            }
            project_set_owned(
                &mut projected,
                items,
                holdings,
                can_display_inventory,
                evidence,
                sets,
                display_rows,
            );
            project_add_lot(&mut projected, rows, items, sets, snapshot, evidence);
            restore_server_timestamps(
                &mut projected,
                adjusted_orders.as_ref().and(inputs.orders.as_deref()),
            );
            projected.into()
        });
        self.listable = match (&inputs.items, self.link) {
            (Some(items), LinkState::Linked) if evidence => listable_rows(items, rows).into(),
            _ => Arc::default(),
        };
        let authorized: HashSet<&str> = self.listable.iter().map(String::as_str).collect();
        self.listable_details = rows
            .iter()
            .filter(|row| authorized.contains(row.id.as_str()))
            .map(|row| ListableRow {
                row_id: row.id.clone(),
                name: row.name.clone(),
                rank: row.rank,
                quantity: row.market_quantity(),
            })
            .collect();
        self.reconcile_sets(&inputs, rows, snapshot, sets, evidence);
        self.inputs = Some(inputs);
    }
    /// Projects the item table once per table: the composer searches this list on every keystroke,
    /// so it is neither rebuilt per frame nor per order refresh.
    fn refresh_item_options(&mut self, items: Option<&Arc<MarketItems>>) {
        let unchanged = match (&self.options_source, items) {
            (None, None) => true,
            (Some(built), Some(items)) => Arc::ptr_eq(built, items),
            _ => false,
        };
        if unchanged {
            return;
        }
        self.options_source = items.map(Arc::clone);
        let mut actionable = Vec::new();
        let mut browse_only = Vec::new();
        if let Some(items) = items {
            for (id, shape) in items.shapes() {
                let subtypes: Vec<_> = shape
                    .subtypes
                    .iter()
                    .filter(|subtype| items.actionable_subtype(id, subtype))
                    .cloned()
                    .collect();
                let supported =
                    !shape.star_counted && (shape.subtypes.is_empty() || !subtypes.is_empty());
                let option = super::MarketItemOption {
                    item_id: id.to_owned(),
                    name: shape.name.to_owned(),
                    slug: shape.slug.map(str::to_owned),
                    max_rank: shape.max_rank,
                    default_rank: super::MarketItemOption::default_rank(
                        shape.max_rank,
                        items.catalog_path(id),
                    ),
                    subtypes: if supported {
                        subtypes.into()
                    } else {
                        shape.subtypes.to_vec().into()
                    },
                    per_trade: shape.bulk_tradable.then_some(1),
                    is_set: shape.is_set,
                };
                if supported {
                    actionable.push(option);
                } else {
                    browse_only.push(option);
                }
            }
        }
        let sort = |rows: &mut Vec<super::MarketItemOption>| {
            rows.sort_by(|a, b| {
                a.name
                    .to_lowercase()
                    .cmp(&b.name.to_lowercase())
                    .then_with(|| a.item_id.cmp(&b.item_id))
            })
        };
        sort(&mut actionable);
        sort(&mut browse_only);
        self.item_options = actionable.into();
        self.browse_only = browse_only.into();
    }

    fn reconcile_sets(
        &mut self,
        inputs: &Inputs,
        rows: &[CollectionRow],
        snapshot: Option<&local_store::SnapshotMeta>,
        sets: &HashMap<String, Result<warframe_market::MarketSet, MarketError>>,
        evidence: bool,
    ) {
        self.listable_sets = match (&inputs.items, self.link, evidence) {
            (Some(items), LinkState::Linked, true) if self.orders.is_some() => sets
                .iter()
                .filter_map(|(id, set)| {
                    let set = set.as_ref().ok()?;
                    let path = items.catalog_path(id)?;
                    if items.set_listing(path)?.item_id != id {
                        return None;
                    }
                    let (quantity, components) = super::intents::set_stock(
                        id,
                        set,
                        rows,
                        &self.rows,
                        items,
                        sets,
                        snapshot.map(|s| s.observed_at().unix_seconds()),
                    )?;
                    (quantity > 0).then(|| super::ListableSet {
                        row_id: format!("{path}#set"),
                        quantity,
                        components,
                    })
                })
                .collect::<Vec<_>>()
                .into(),
            _ => Arc::default(),
        };
        self.set_commitments = match (&inputs.items, self.link, evidence, &self.orders) {
            (Some(items), LinkState::Linked, true, Some(_)) => rows
                .iter()
                .map(|row| {
                    (
                        row.id.clone(),
                        super::intents::set_commitment(
                            row,
                            rows,
                            &self.rows,
                            items,
                            sets,
                            snapshot.map(|s| s.observed_at().unix_seconds()),
                        ),
                    )
                })
                .collect::<Vec<_>>()
                .into(),
            _ => Arc::default(),
        };
    }
}

pub(super) const NO_ACCOUNT: &str = "No warframe.market account linked";

#[cfg(test)]
mod input_generation_tests {
    use super::*;

    #[test]
    fn known_order_ids_require_a_strictly_earlier_positive_fetch() {
        let mut state = MarketState {
            orders: Some(Arc::default()),
            ..Default::default()
        };
        for fetched in [None, Some(0), Some(100), Some(101)] {
            state.fetched_at = fetched;
            assert!(state.known_order_ids(100).is_none());
        }
        state.fetched_at = Some(99);
        assert!(state.known_order_ids(100).unwrap().is_empty());
        state.orders = None;
        assert!(state.known_order_ids(100).is_none());
    }

    #[test]
    fn charged_mods_default_to_full_charges_only_for_rank_three() {
        let data = br#"{"data":[
          {"id":"requiem","slug":"khra","gameRef":"/Lotus/Upgrades/Mods/Immortal/ImmortalEightMod","maxRank":3,"i18n":{"en":{"name":"Khra"}}},
          {"id":"oull","slug":"oull","gameRef":"/Lotus/Upgrades/Mods/Immortal/ImmortalWildcardMod","maxRank":3,"i18n":{"en":{"name":"Oull"}}},
          {"id":"antivirus","slug":"worm_away","gameRef":"/Lotus/Upgrades/Mods/Immortal/AntivirusTwoMod","maxRank":3,"i18n":{"en":{"name":"Worm Away"}}},
          {"id":"potency","slug":"quick_correct","gameRef":"/Lotus/Upgrades/Mods/DataSpike/Potency/GainAntivirusSmallOnSingleUseMod","maxRank":3,"i18n":{"en":{"name":"Quick Correct"}}},
          {"id":"ordinary","slug":"ordinary","gameRef":"/Lotus/Upgrades/Mods/Other/Mod","maxRank":3,"i18n":{"en":{"name":"Ordinary"}}},
          {"id":"other_rank","slug":"other_rank","gameRef":"/Lotus/Upgrades/Mods/Immortal/Other","maxRank":5,"i18n":{"en":{"name":"Other Rank"}}},
          {"id":"unranked","slug":"unranked","gameRef":"/Lotus/Upgrades/Mods/Immortal/Unranked","i18n":{"en":{"name":"Unranked"}}}
        ]}"#;
        let items = Arc::new(MarketItems::from_response(data).unwrap());
        let mut state = MarketState::default();
        state.refresh_item_options(Some(&items));
        for (id, expected) in [
            ("requiem", 3),
            ("oull", 3),
            ("antivirus", 3),
            ("potency", 3),
            ("ordinary", 0),
            ("other_rank", 0),
            ("unranked", 0),
        ] {
            assert_eq!(
                state
                    .item_options
                    .iter()
                    .find(|row| row.item_id == id)
                    .unwrap()
                    .default_rank,
                expected,
                "{id}"
            );
        }
    }

    #[test]
    fn ambassador_composer_filters_crafted_and_rejects_buy_intents() {
        let data = br#"{"data":[
          {"id":"set","slug":"ambassador_set","gameRef":"/Lotus/Weapons/Corpus/LongGuns/CrpArSniper/CrpArSniperRifle","tags":["set"],"subtypes":["blueprint","crafted"],"i18n":{"en":{"name":"Ambassador Set"}}},
          {"id":"barrel","slug":"ambassador_barrel","gameRef":"/Lotus/Types/Recipes/Weapons/WeaponParts/CrpArSniperBarrel","subtypes":["blueprint","crafted"],"i18n":{"en":{"name":"Barrel"}}},
          {"id":"receiver","slug":"ambassador_receiver","gameRef":"/Lotus/Types/Recipes/Weapons/WeaponParts/CrpArSniperReceiver","subtypes":["blueprint","crafted"],"i18n":{"en":{"name":"Receiver"}}},
          {"id":"stock","slug":"ambassador_stock","gameRef":"/Lotus/Types/Recipes/Weapons/WeaponParts/CrpArSniperStock","subtypes":["crafted"],"i18n":{"en":{"name":"Stock"}}},
          {"id":"other","slug":"other_barrel","gameRef":"/Lotus/Other","subtypes":["blueprint","crafted"],"i18n":{"en":{"name":"Other"}}}
        ]}"#;
        let items = Arc::new(MarketItems::from_response(data).unwrap());
        let mut state = MarketState::default();
        state.refresh_item_options(Some(&items));
        for id in ["set", "barrel", "receiver"] {
            let option = state
                .item_options
                .iter()
                .find(|option| option.item_id == id)
                .unwrap();
            assert_eq!(option.subtypes.as_ref(), ["blueprint"]);
            assert!(
                super::super::authorize::authorize_manual_order(
                    &items,
                    id,
                    None,
                    Some("blueprint"),
                    None,
                    1
                )
                .is_ok()
            );
            assert_eq!(
                super::super::authorize::authorize_manual_order(
                    &items,
                    id,
                    None,
                    Some("crafted"),
                    None,
                    1
                ),
                Err(super::super::authorize::BAD_SUBTYPE)
            );
            assert_eq!(items.shape(id).unwrap().subtypes.len(), 2);
        }
        assert!(
            !state
                .item_options
                .iter()
                .any(|option| option.item_id == "stock")
        );
        assert_eq!(
            state
                .browse_only
                .iter()
                .find(|row| row.item_id == "stock")
                .unwrap()
                .subtypes
                .as_ref(),
            ["crafted"]
        );
        assert_eq!(
            super::super::authorize::authorize_manual_order(&items, "stock", None, None, None, 1),
            Err(super::super::authorize::BAD_SUBTYPE)
        );
        assert_eq!(
            super::super::authorize::authorize_manual_order(
                &items,
                "stock",
                None,
                Some("crafted"),
                None,
                1
            ),
            Err(super::super::authorize::BAD_SUBTYPE)
        );
        assert!(
            super::super::authorize::authorize_manual_order(
                &items,
                "other",
                None,
                Some("crafted"),
                None,
                1
            )
            .is_ok()
        );
        assert_eq!(
            state
                .item_options
                .iter()
                .find(|option| option.item_id == "other")
                .unwrap()
                .subtypes
                .len(),
            2
        );
    }

    #[test]
    fn set_changes_invalidate_shared_reconciliation_inputs() {
        let mut sets = Arc::new(HashMap::new());
        let inputs = |sets: &Arc<crate::selling::SetDetails>| Inputs {
            link: LinkState::Unlinked,
            verified: false,
            rows: None,
            observed: None,
            facts: None,
            catalog: None,
            orders: None,
            items: None,
            sets: Arc::clone(sets),
        };
        let before = inputs(&sets);
        assert!(before.same(&inputs(&sets)));
        Arc::make_mut(&mut sets).insert("set".into(), Err(MarketError::Unreachable));
        assert!(!before.same(&inputs(&sets)));
        let equal_generation = Arc::new((*sets).clone());
        assert!(inputs(&sets).same(&inputs(&equal_generation)));
    }
}
