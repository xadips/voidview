//! Read-only selling candidates from current inventory evidence and public market identities.
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use warframe_acquisition::{CatalogIndex, CraftCatalog, PriceTable};
use warframe_domain::Category;
use warframe_market::{MarketError, MarketItems, MarketSet};

use crate::collection::CollectionRow;
use crate::core::{self, Ctx};
use crate::hub::SliceUpdate;
use crate::intent::{IntentError, IntentId, Outcome};
use crate::market::{MarketBackend, MarketState};
use crate::slices::same_arc;
use crate::worker::{CancelToken, Capability};

mod duplicates;
mod estimates;
mod history;
pub use history::{HistoryPoint, MarketHistory};
mod names;
mod nonprime_sets;
pub use estimates::DailyEstimates;
use estimates::estimate;
pub(crate) type SetDetails = HashMap<String, Result<MarketSet, MarketError>>;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Listings {
    #[default]
    NotRequested,
    Loading,
    Available,
    Unavailable,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Equipped {
    #[default]
    Any,
    Equipped,
    Unequipped,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SetEvidence {
    #[default]
    None,
    Complete(u32),
    Incomplete,
    Insufficient,
    Pending,
    Unavailable,
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SellingQuery {
    pub search: String,
    pub duplicates_only: bool,
    pub highest_platinum: bool,
    pub rank: Option<u32>,
    pub min_platinum: u32,
    pub equipped: Equipped,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SetComponent {
    pub item_id: String,
    pub subtype: Option<String>,
    pub units_per_set: u32,
    pub owned: u32,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SellingRow {
    pub item: CollectionRow,
    pub listing_id: String,
    pub listing_rank: Option<u32>,
    pub listing_subtype: Option<String>,
    pub listing_per_trade: Option<u32>,
    pub listing_slug: Option<String>,
    pub set: SetEvidence,
    pub set_components: Arc<[SetComponent]>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SellingSlice {
    pub inventory_verified: bool,
    /// Timestamp of saved holdings when rows are a read-only preview.
    pub inventory_saved_at: Option<u64>,
    pub listings: Listings,
    pub has_listings: bool,
    pub set_progress: Option<SetProgress>,
    pub query: SellingQuery,
    pub rows: Arc<[SellingRow]>,
    pub mastery_quotes: Arc<[crate::mastery_prices::PartQuote]>,
    pub public_books: Arc<[crate::mastery_prices::PublicBook]>,
    pub history: Option<Arc<MarketHistory>>,
    /// The daily statistics behind each row's `platinum`, for items that have no row.
    pub estimates: DailyEstimates,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SetProgress {
    pub catalogue_available: bool,
    pub checked: usize,
    pub total: usize,
    pub failed: usize,
    pub paused: bool,
}
#[derive(Debug)]
pub enum SellingIntent {
    EnsureListings,
    RefreshListings,
    RetrySetDetails,
    SetQuery(SellingQuery),
    /// Exactly the currently visible or expanded mastery recipe parts and separate set.
    SetMasteryQuotes(Vec<crate::mastery_prices::QuoteKey>),
    SetPublicBooks(Vec<crate::mastery_prices::BookKey>),
    RefreshPublicBook(crate::mastery_prices::BookKey),
    SetHistory(Option<crate::mastery_prices::BookKey>),
    RefreshHistory(crate::mastery_prices::BookKey),
}
#[derive(Debug)]
pub enum Event {
    MasteryPrices(crate::mastery_prices::Event),
    History(history::Event),
    Listings(Result<Arc<MarketItems>, MarketError>),
    ListingsPanicked,
    SetDetailsPanicked {
        items: Arc<MarketItems>,
    },
    SetDetails {
        items: Arc<MarketItems>,
        results: Vec<(String, Result<MarketSet, MarketError>)>,
        paused: bool,
    },
}

pub(crate) struct Inputs<'a> {
    pub rows: &'a Arc<[CollectionRow]>,
    pub catalog: Option<&'a Arc<CatalogIndex>>,
    pub crafts: Option<&'a Arc<CraftCatalog>>,
    pub prices: Option<&'a Arc<PriceTable>>,
    pub verified: bool,
    pub saved_at: Option<u64>,
}
#[derive(Clone)]
pub(crate) struct ProfilePreview {
    pub(crate) rows: Arc<[CollectionRow]>,
    pub(crate) at: u64,
}

#[derive(Default)]
pub(crate) struct SellingState {
    mastery_prices: crate::mastery_prices::State,
    history: history::State,
    query: SellingQuery,
    status: Listings,
    items: Option<Arc<MarketItems>>,
    waiting: Vec<IntentId>,
    published: Option<SellingSlice>,
    profile_preview: Option<ProfilePreview>,
    seen: Option<Seen>,
    evidence_lost: bool,
    set_details: Arc<SetDetails>,
    set_candidates: Vec<(String, String)>,
    set_fetching: bool,
    set_paused: bool,
    set_cancel: Option<CancelToken>,
    public_seen: Option<PublicSeen>,
    panic_health: PanicHealth,
}

#[derive(Default)]
struct PanicHealth {
    previous: Option<crate::BackendHealth>,
    applied: Option<crate::BackendHealth>,
    listings: bool,
    details: bool,
}

impl PanicHealth {
    fn update(&mut self, ctx: &mut Ctx<'_>, listings: bool, failed: bool) {
        if listings {
            self.listings = failed;
        } else {
            self.details = failed;
        }
        ctx.update_health(|health| {
            if failed && self.applied.as_ref() != Some(&health.market) {
                self.previous = Some(health.market.clone());
            } else if !failed && self.applied.as_ref() != Some(&health.market) {
                self.applied = None;
                self.previous = None;
                return;
            }
            let next = if self.listings {
                Some(crate::BackendHealth::new(
                    crate::HealthState::Failed,
                    "The selling listings worker failed unexpectedly",
                ))
            } else if self.details {
                Some(crate::BackendHealth::new(
                    crate::HealthState::Degraded,
                    "The selling details worker failed unexpectedly",
                ))
            } else {
                None
            };
            if let Some(next) = next {
                health.market = next.clone();
                self.applied = Some(next);
            } else {
                if let Some(previous) = self.previous.take() {
                    health.market = previous;
                }
                self.applied = None;
            }
        });
    }
}

struct PublicSeen {
    catalog: Option<Arc<CatalogIndex>>,
    items: Option<Arc<MarketItems>>,
}

struct Seen {
    rows: Arc<[CollectionRow]>,
    catalog: Option<Arc<CatalogIndex>>,
    crafts: Option<Arc<CraftCatalog>>,
    prices: Option<Arc<PriceTable>>,
    items: Option<Arc<MarketItems>>,
    verified: bool,
    saved_at: Option<u64>,
    status: Listings,
    query: SellingQuery,
}

impl SellingState {
    pub(crate) fn existing_profile_preview(&self) -> Option<ProfilePreview> {
        self.profile_preview.clone()
    }

    pub(crate) fn set_profile_preview(&mut self, preview: Option<ProfilePreview>) {
        self.profile_preview = preview;
        self.seen = None;
    }

    /// Retain the public catalogue while discarding profile-scoped state and workers.
    pub(crate) fn retain_public(&self) -> Self {
        Self {
            items: self.items.clone(),
            status: if self.items.is_some() {
                Listings::Available
            } else {
                Listings::NotRequested
            },
            ..Self::default()
        }
    }

    pub(crate) fn inventory_verified(&self, collection_verified: bool) -> bool {
        collection_verified && !self.evidence_lost
    }

    pub(crate) fn initial_slice(&mut self) -> Arc<SellingSlice> {
        let slice = SellingSlice::default();
        self.published = Some(slice.clone());
        Arc::new(slice)
    }

    pub(crate) fn take_waiting(&mut self) -> Vec<IntentId> {
        std::mem::take(&mut self.waiting)
    }
}

pub(crate) fn handle(
    state: &mut SellingState,
    market: &MarketState,
    backend: &Arc<dyn MarketBackend>,
    id: IntentId,
    intent: SellingIntent,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    match intent {
        SellingIntent::SetHistory(key) => {
            state.history.select(key);
            state.seen = None;
            Outcome::Done
        }
        SellingIntent::RefreshHistory(key) => {
            state.history.refresh(&key);
            state.seen = None;
            Outcome::Done
        }
        SellingIntent::SetPublicBooks(keys) => {
            state.mastery_prices.set_books(keys);
            state.seen = None;
            Outcome::Done
        }
        SellingIntent::RefreshPublicBook(key) => {
            state.mastery_prices.refresh_book(&key);
            state.seen = None;
            Outcome::Done
        }
        SellingIntent::SetMasteryQuotes(keys) => {
            state.mastery_prices.set_visible(keys);
            state.seen = None;
            Outcome::Done
        }
        SellingIntent::SetQuery(query) => {
            state.query = query;
            Outcome::Done
        }
        SellingIntent::RetrySetDetails => {
            Arc::make_mut(&mut state.set_details).retain(|_, result| result.is_ok());
            state.set_paused = false;
            state.seen = None;
            Outcome::Done
        }
        SellingIntent::EnsureListings | SellingIntent::RefreshListings => {
            if state.status == Listings::Loading {
                state.waiting.push(id);
                return Outcome::Accepted;
            }
            let refresh = matches!(intent, SellingIntent::RefreshListings);
            if !refresh && (state.items.is_some() || state.status == Listings::Unavailable) {
                return Outcome::Done;
            }
            let work = market.work(backend);
            match ctx.spawn(
                "selling-public-items",
                Capability::Network,
                Some(id),
                core::Event::Selling(Event::ListingsPanicked),
                move |cancel| {
                    let work = work.with_cancel(cancel);
                    let result = if refresh {
                        work.refresh_items()
                    } else {
                        work.items()
                    };
                    core::Event::Selling(Event::Listings(result))
                },
            ) {
                Ok(()) => {
                    state.status = Listings::Loading;
                    state.waiting.push(id);
                    Outcome::Accepted
                }
                Err(e) => Outcome::Failed(e),
            }
        }
    }
}
pub(crate) fn on_event(state: &mut SellingState, event: Event, ctx: &mut Ctx<'_>) {
    match event {
        Event::History(event) => {
            state.history.event(event);
            state.seen = None;
        }
        Event::MasteryPrices(event) => {
            state.mastery_prices.on_event(event);
            state.seen = None;
        }
        Event::ListingsPanicked => {
            state.status = Listings::Unavailable;
            for id in state.waiting.drain(..) {
                ctx.complete(id, Outcome::Failed(IntentError::WorkerPanicked));
            }
            state.panic_health.update(ctx, true, true);
        }
        Event::SetDetailsPanicked { items } => {
            state.set_fetching = false;
            state.set_cancel = None;
            if state
                .items
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &items))
            {
                state.set_paused = true;
                state.seen = None;
                state.panic_health.update(ctx, false, true);
            }
        }
        Event::Listings(result) => {
            let outcome = match result {
                Ok(items) => {
                    if let Some(cancel) = &state.set_cancel {
                        cancel.cancel();
                    }
                    state.items = Some(items);
                    state.status = Listings::Available;
                    state.set_details = Arc::default();
                    state.set_paused = false;
                    state.seen = None;
                    state.panic_health.update(ctx, true, false);
                    state.panic_health.update(ctx, false, false);
                    Outcome::Done
                }
                Err(error) => {
                    state.status = Listings::Unavailable;
                    Outcome::Failed(IntentError::Backend(crate::BackendError::Market(error)))
                }
            };
            for id in state.waiting.drain(..) {
                ctx.complete(id, outcome.clone());
            }
        }
        Event::SetDetails {
            items,
            results,
            paused,
        } => {
            state.set_fetching = false;
            state.set_cancel = None;
            if state
                .items
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &items))
            {
                let recovered = !paused
                    && !results.is_empty()
                    && results.iter().all(|(_, result)| result.is_ok());
                Arc::make_mut(&mut state.set_details).extend(results);
                state.set_paused = paused;
                state.seen = None;
                if recovered {
                    state.panic_health.update(ctx, false, false);
                }
            }
        }
    }
}

/// Requests public details for tracked candidates in a single cancellable, bounded worker.
pub(crate) fn start_set_fetch(
    state: &mut SellingState,
    market: &MarketState,
    backend: &Arc<dyn MarketBackend>,
    ctx: &mut Ctx<'_>,
) {
    if state.set_fetching || state.set_paused || state.status != Listings::Available {
        return;
    }
    let Some(items) = state.items.clone() else {
        return;
    };
    // Candidates are sorted by public slug during discovery. Keep that order so
    // request timing and interrupted batches do not reveal inventory holdings.
    let candidates: Vec<_> = state
        .set_candidates
        .iter()
        .filter(|(id, _)| !state.set_details.contains_key(id))
        .take(16)
        .cloned()
        .collect();
    if candidates.is_empty() {
        return;
    }
    let work = market.work(backend);
    let local_cancel = CancelToken::new();
    let worker_cancel = local_cancel.clone();
    let started = ctx.spawn(
        "selling-set-details",
        Capability::Network,
        None,
        core::Event::Selling(Event::SetDetailsPanicked {
            items: Arc::clone(&items),
        }),
        move |cancel| {
            let work = work.with_cancel(cancel);
            let mut results = Vec::new();
            let mut paused = false;
            for (id, slug) in candidates {
                if cancel.is_cancelled() || worker_cancel.is_cancelled() {
                    break;
                }
                let result = work.public_set(&items, &id, &slug);
                paused = matches!(
                    result,
                    Err(MarketError::Unreachable | MarketError::RateLimited)
                );
                results.push((id, result));
                if paused {
                    break;
                }
            }
            core::Event::Selling(Event::SetDetails {
                items,
                results,
                paused,
            })
        },
    );
    if started.is_ok() {
        state.set_fetching = true;
        state.set_cancel = Some(local_cancel);
    } else {
        state.set_paused = true;
    }
}

fn price_name(items: &MarketItems, listing: &warframe_market::Listing<'_>) -> Option<String> {
    let name = items.name(listing.item_id)?;
    match listing.subtype {
        Some("exceptional") => Some(format!("{name} (Exceptional)")),
        Some("flawless") => Some(format!("{name} (Flawless)")),
        Some("radiant") => Some(format!("{name} (Radiant)")),
        _ => Some(name.to_owned()),
    }
}
fn priced(
    row: &CollectionRow,
    items: &MarketItems,
    listing: &warframe_market::Listing<'_>,
    prices: Option<&Arc<PriceTable>>,
) -> CollectionRow {
    let mut row = row.clone();
    let name = price_name(items, listing);
    row.platinum = prices.and_then(|table| estimate(items, table, listing));
    row.platinum_ceiling = None;
    row.market_name = name;
    row.live = false;
    row
}

fn selling_row(
    row: &CollectionRow,
    items: &MarketItems,
    listing: &warframe_market::Listing<'_>,
    prices: Option<&Arc<PriceTable>>,
    set: SetEvidence,
    set_components: Arc<[SetComponent]>,
) -> SellingRow {
    SellingRow {
        item: priced(row, items, listing, prices),
        listing_id: listing.item_id.to_owned(),
        listing_rank: listing.rank,
        listing_subtype: listing.subtype.map(str::to_owned),
        listing_per_trade: listing.per_trade,
        listing_slug: items.public_slug(listing.item_id).map(str::to_owned),
        set,
        set_components,
    }
}

fn set_rows(
    inputs: &Inputs<'_>,
    items: &MarketItems,
    listings: &[Option<warframe_market::Listing<'_>>],
    details: &HashMap<String, Result<MarketSet, MarketError>>,
    paused: bool,
) -> Vec<SellingRow> {
    let Some(catalog) = inputs.catalog else {
        return Vec::new();
    };
    let full_read = inputs.verified || inputs.saved_at.is_some();
    let mut parents = BTreeMap::new();
    let mut counts: HashMap<&str, u32> = HashMap::new();
    for (row, listing) in inputs.rows.iter().zip(listings) {
        let Some(listing) = listing else { continue };
        if listing.rank.is_none() && listing.subtype.is_none() {
            let count = counts.entry(listing.item_id).or_default();
            *count = count.saturating_add(row.quantity);
        }
        if row.quantity > 0
            && let Some((recipe, slot)) = catalog.part_parent(row.catalog_path())
            && slot.tradable
        {
            parents.insert(recipe.parent.as_str(), recipe);
        }
    }
    parents
        .into_values()
        .filter_map(|recipe| {
            let listing = items.set_listing(&recipe.parent)?;
            let mut copies = u32::MAX;
            let mut missing = false;
            let mut insufficient = false;
            let bundle = details
                .get(listing.item_id)
                .and_then(|result| result.as_ref().ok());
            let mut required = BTreeMap::<&str, u32>::new();
            for member in bundle.into_iter().flat_map(|bundle| &bundle.members) {
                let quantity = required.entry(&member.item_id).or_default();
                *quantity = quantity.saturating_add(member.quantity);
            }
            let mut components = Vec::new();
            for (item_id, units_per_set) in required {
                match counts.get(item_id).copied() {
                    Some(owned) => {
                        copies = copies.min(owned / units_per_set);
                        insufficient |= owned < units_per_set;
                        components.push(SetComponent {
                            item_id: item_id.to_owned(),
                            subtype: None,
                            units_per_set,
                            owned,
                        });
                    }
                    // A full inventory read lists every owned item, so a known part of this
                    // set that it omits is owned zero times: a verified shortfall.
                    None if full_read
                        && items
                            .catalog_path(item_id)
                            .and_then(|path| catalog.part_parent(path))
                            .is_some_and(|(parent, slot)| {
                                slot.tradable && parent.parent == recipe.parent
                            }) =>
                    {
                        copies = 0;
                        insufficient = true;
                        components.push(SetComponent {
                            item_id: item_id.to_owned(),
                            subtype: None,
                            units_per_set,
                            owned: 0,
                        });
                    }
                    None => missing = true,
                }
            }
            let evidence = if details.get(listing.item_id).is_some_and(Result::is_err)
                || (bundle.is_none() && (paused || items.set_slug(listing.item_id).is_none()))
            {
                SetEvidence::Unavailable
            } else if bundle.is_none() {
                SetEvidence::Pending
            } else if insufficient {
                SetEvidence::Incomplete
            } else if missing {
                SetEvidence::Insufficient
            } else {
                SetEvidence::Complete(copies)
            };
            let base = CollectionRow {
                id: format!("{}#set", recipe.parent),
                name: items
                    .name(listing.item_id)
                    .unwrap_or(&recipe.parent_name)
                    .to_owned(),
                image_name: catalog
                    .resolve(&recipe.parent)
                    .and_then(|item| item.image_name())
                    .map(str::to_owned),
                quantity: if let SetEvidence::Complete(n) = evidence {
                    n
                } else {
                    0
                },
                ..CollectionRow::default()
            };
            Some(selling_row(
                &base,
                items,
                &listing,
                inputs.prices,
                evidence,
                components.into(),
            ))
        })
        .collect()
}

pub(crate) fn on_game_lost(state: &mut SellingState) {
    state.evidence_lost = true;
}
pub(crate) fn on_inventory_result(state: &mut SellingState, success: bool) {
    state.evidence_lost = !success;
}

pub(crate) fn on_derived(
    state: &mut SellingState,
    inputs: Inputs<'_>,
    pending: &mut Vec<SliceUpdate>,
) {
    let preview = state.profile_preview.clone();
    let mut inputs = Inputs {
        rows: preview
            .as_ref()
            .map_or(inputs.rows, |preview| &preview.rows),
        catalog: inputs.catalog,
        crafts: inputs.crafts,
        prices: inputs.prices,
        verified: preview.is_none() && inputs.verified,
        saved_at: preview
            .as_ref()
            .map(|preview| preview.at)
            .or(inputs.saved_at),
    };
    if state.mastery_prices.set_catalog(inputs.catalog) {
        state.seen = None;
    }
    inputs.verified = state.inventory_verified(inputs.verified);
    if state.public_seen.as_ref().is_none_or(|seen| {
        !same_arc(seen.catalog.as_ref(), inputs.catalog)
            || !same_arc(seen.items.as_ref(), state.items.as_ref())
    }) {
        state.public_seen = Some(PublicSeen {
            catalog: inputs.catalog.cloned(),
            items: state.items.clone(),
        });
        state.set_candidates = match (inputs.catalog, &state.items) {
            (Some(catalog), Some(items)) => nonprime_sets::candidates(catalog, items),
            _ => Vec::new(),
        };
    }
    if state.seen.as_ref().is_some_and(|seen| {
        Arc::ptr_eq(&seen.rows, inputs.rows)
            && same_arc(seen.catalog.as_ref(), inputs.catalog)
            && same_arc(seen.crafts.as_ref(), inputs.crafts)
            && same_arc(seen.prices.as_ref(), inputs.prices)
            && same_arc(seen.items.as_ref(), state.items.as_ref())
            && seen.verified == inputs.verified
            && seen.saved_at == inputs.saved_at
            && seen.status == state.status
            && seen.query == state.query
    }) {
        return;
    }
    state.seen = Some(Seen {
        rows: Arc::clone(inputs.rows),
        catalog: inputs.catalog.cloned(),
        crafts: inputs.crafts.cloned(),
        prices: inputs.prices.cloned(),
        items: state.items.clone(),
        verified: inputs.verified,
        saved_at: inputs.saved_at,
        status: state.status,
        query: state.query.clone(),
    });
    let rows = selling_rows(state, &inputs);
    let slice = SellingSlice {
        inventory_verified: inputs.verified,
        inventory_saved_at: inputs.saved_at,
        listings: state.status,
        has_listings: state.items.is_some(),
        set_progress: state.items.as_ref().map(|_| SetProgress {
            catalogue_available: inputs.catalog.is_some(),
            checked: state
                .set_candidates
                .iter()
                .filter(|(id, _)| state.set_details.contains_key(id))
                .count(),
            total: state.set_candidates.len(),
            failed: state
                .set_candidates
                .iter()
                .filter(|(id, _)| state.set_details.get(id).is_some_and(Result::is_err))
                .count(),
            paused: state.set_paused,
        }),
        query: state.query.clone(),
        rows: rows.into(),
        mastery_quotes: state.mastery_prices.rows(),
        public_books: state.mastery_prices.books(),
        history: state.history.view(),
        estimates: DailyEstimates {
            prices: inputs.prices.cloned(),
        },
    };
    if state.published.as_ref() != Some(&slice) {
        state.published = Some(slice.clone());
        pending.push(SliceUpdate::Selling(Arc::new(slice)));
    }
}

pub(crate) fn start_mastery_quotes(
    state: &mut SellingState,
    market: &MarketState,
    backend: &Arc<dyn MarketBackend>,
    ctx: &mut Ctx<'_>,
) -> bool {
    let changed = state.mastery_prices.start(market, backend, ctx)
        | state.history.start(market, backend, ctx);
    if changed {
        state.seen = None;
    }
    changed
}

pub(crate) fn history_retired(state: &mut SellingState) {
    state.history.retired();
    state.seen = None;
}

pub(crate) fn mastery_quotes_retired(state: &mut SellingState) {
    state.mastery_prices.retired();
    state.seen = None;
}

fn selling_rows(state: &SellingState, inputs: &Inputs<'_>) -> Vec<SellingRow> {
    let mut rows = Vec::new();
    if (inputs.verified || inputs.saved_at.is_some())
        && let Some(items) = &state.items
    {
        let duplicates = duplicates::ModRanks::new(inputs.rows, state.query.duplicates_only);
        // What can actually change hands, before applying the filters.
        let offered: Arc<[CollectionRow]> = inputs
            .rows
            .iter()
            .map(|row| offered_row(row, inputs.catalog))
            .collect();
        let inputs = &Inputs {
            rows: &offered,
            catalog: inputs.catalog,
            crafts: inputs.crafts,
            prices: inputs.prices,
            verified: inputs.verified,
            saved_at: inputs.saved_at,
        };
        let listings: Vec<_> = inputs
            .rows
            .iter()
            .map(|row| {
                (row.quantity > 0)
                    .then(|| items.holding_listing(&row.id))
                    .flatten()
            })
            .collect();
        for (row, listing) in inputs.rows.iter().zip(&listings) {
            if !duplicates.includes(row, state.query.duplicates_only) {
                continue;
            }
            let Some(listing) = listing else {
                if let Some(sculpture) = names::sculpture(row, items) {
                    rows.push(sculpture);
                }
                continue;
            };
            let mut row = selling_row(
                row,
                items,
                listing,
                inputs.prices,
                SetEvidence::None,
                Arc::from([]),
            );
            names::describe(&mut row.item, listing, items, inputs.catalog);
            rows.push(row);
        }
        let mut sets = set_rows(
            inputs,
            items,
            &listings,
            &state.set_details,
            state.set_paused,
        );
        sets.extend(nonprime_sets::rows(
            inputs,
            items,
            &state.set_details,
            state.set_paused,
        ));
        rows.extend(sets.into_iter().filter(|row| {
            !state.query.duplicates_only || matches!(row.set, SetEvidence::Complete(n) if n >= 2)
        }));
        let search = state.query.search.trim().to_lowercase();
        rows.retain(|row| {
            (search.is_empty() || row.item.name.to_lowercase().contains(&search))
                && state
                    .query
                    .rank
                    .is_none_or(|rank| row.listing_rank == Some(rank))
                && row.item.meets_min_price(state.query.min_platinum)
                && match state.query.equipped {
                    Equipped::Any => {
                        // Unknown equipment counts, including sets, remain visible.
                        !state.query.duplicates_only
                            || row.item.equipped.is_none_or(|n| n < row.item.quantity)
                    }
                    Equipped::Equipped => row.item.equipped.is_some_and(|n| n > 0),
                    Equipped::Unequipped => row.item.has_unequipped_copy(),
                }
        });
        rows.sort_by(|a, b| {
            let order = if state.query.highest_platinum {
                b.item.platinum.cmp(&a.item.platinum)
            } else {
                std::cmp::Ordering::Equal
            };
            order
                .then_with(|| a.item.name.to_lowercase().cmp(&b.item.name.to_lowercase()))
                .then_with(|| a.item.id.cmp(&b.item.id))
        });
    }
    rows
}

/// A holding as the selling view may offer it: quantity is what can be sold as it is, and zero
/// means nothing of it can be.
fn offered_row(row: &CollectionRow, catalog: Option<&Arc<CatalogIndex>>) -> CollectionRow {
    let mut offered = row.clone();
    offered.quantity = row.market_quantity();
    let path = row.catalog_path();
    let gear = matches!(
        row.category,
        Some(Category::Frame | Category::Weapon | Category::Companion | Category::Vehicle)
    );
    let hidden = if path.contains("/SentinelWeapons/") {
        // A companion's weapon trades with its companion.
        true
    } else if gear {
        // Live companions never sell through a listing that shares their path (an imprint), and
        // a gear holding with no per-copy count is a saved read that never checked its copies.
        row.tradable_copies.is_none()
    } else if row.category == Some(Category::Mod) {
        companion_native_precept(path, catalog)
    } else {
        false
    };
    if hidden {
        offered.quantity = 0;
    } else if let Some(tradable) = row.tradable_copies {
        offered.quantity = offered.quantity.min(tradable);
    }
    offered.equipped = offered.equipped.map(|n| n.min(offered.quantity));
    offered
}

/// A precept made for one companion model is not offered. The catalogue names the companion; a
/// precept path it does not know is hidden as well, since it cannot be shown to be general.
fn companion_native_precept(path: &str, catalog: Option<&Arc<CatalogIndex>>) -> bool {
    match catalog.and_then(|catalog| catalog.resolve(path)) {
        Some(metadata) => metadata.companion_native_precept(),
        None => {
            path.starts_with("/Lotus/Types/Sentinels/SentinelPrecepts/")
                || path.contains("PetPrecept")
        }
    }
}

pub(crate) fn public_books(
    state: &SellingState,
) -> std::sync::Arc<[crate::mastery_prices::PublicBook]> {
    state.mastery_prices.books()
}

pub(crate) fn set_details(state: &SellingState) -> &Arc<SetDetails> {
    &state.set_details
}

#[cfg(test)]
mod tests {
    use super::*;
    use warframe_domain::Category;
    use warframe_market::SetMember;

    fn bundle(members: &[(&str, u32)]) -> MarketSet {
        MarketSet {
            members: members
                .iter()
                .map(|(id, quantity)| SetMember {
                    item_id: (*id).to_owned(),
                    quantity: *quantity,
                })
                .collect(),
        }
    }

    fn items() -> Arc<MarketItems> {
        Arc::new(MarketItems::from_response(br#"{"data":[
            {"id":"mod","gameRef":"/Lotus/Upgrades/Mods/Primed","maxRank":10,"i18n":{"en":{"name":"Primed Continuity"}}},
            {"id":"noprice","gameRef":"/Lotus/Types/Recipes/Other","i18n":{"en":{"name":"Other"}}},
            {"id":"set","gameRef":"/Lotus/Weapons/Prime","tags":["set"],"i18n":{"en":{"name":"Example Prime Set"}}},
            {"id":"bp","gameRef":"/Lotus/Types/Recipes/Bp","i18n":{"en":{"name":"Example Prime Blueprint"}}},
            {"id":"part","gameRef":"/Lotus/Types/Recipes/Blade","i18n":{"en":{"name":"Example Prime Blade"}}}
        ]}"#).unwrap())
    }
    fn prices() -> Arc<PriceTable> {
        Arc::new(
            PriceTable::from_dump_json(
                br#"{"Primed Continuity":[
          {"order_type":"sell","median":12,"mod_rank":0},
          {"order_type":"sell","median":130,"mod_rank":10}],
          "Example Prime Set":[{"order_type":"sell","median":80}]}"#,
                "2026-01-01",
            )
            .unwrap(),
        )
    }
    fn mod_row(rank: Option<u32>, equip: Option<u32>) -> CollectionRow {
        CollectionRow {
            id: format!(
                "/Lotus/Upgrades/Mods/Primed{}",
                rank.map_or(String::new(), |r| format!("#{r}"))
            ),
            name: "Primed Continuity".into(),
            quantity: 1,
            rank,
            max_rank: Some(10),
            category: Some(Category::Mod),
            equipped: equip,
            ..Default::default()
        }
    }
    fn derive(
        state: &mut SellingState,
        rows: &Arc<[CollectionRow]>,
        catalog: Option<&Arc<CatalogIndex>>,
        prices: Option<&Arc<PriceTable>>,
        verified: bool,
    ) -> SellingSlice {
        let mut pending = Vec::new();
        on_derived(
            state,
            Inputs {
                rows,
                catalog,
                crafts: None,
                prices,
                verified,
                saved_at: None,
            },
            &mut pending,
        );
        state.published.clone().unwrap()
    }
    #[test]
    fn component_blueprints_are_named_searched_and_priced_by_variant() {
        let items = Arc::new(MarketItems::from_response(br#"{"data":[
            {"id":"cinta","slug":"cinta_string_blueprint","gameRef":"/Lotus/Types/Recipes/Weapons/WeaponParts/DaxDuviriAsymmetricalLongBowStringBlueprint","tags":["component","weapon","blueprint"],"subtypes":["crafted","blueprint"],"i18n":{"en":{"name":"Cinta String Blueprint"}}},
            {"id":"ghoulsaw","slug":"ghoulsaw_grip","gameRef":"/Lotus/Types/Recipes/Weapons/WeaponParts/GrnGhoulSawHandle","tags":["weapon","component"],"subtypes":["blueprint","crafted"],"i18n":{"en":{"name":"Ghoulsaw Grip"}}},
            {"id":"ambassador","slug":"ambassador_barrel","gameRef":"/Lotus/Types/Recipes/Weapons/WeaponParts/CrpArSniperBarrel","tags":["component","weapon"],"subtypes":["blueprint","crafted"],"i18n":{"en":{"name":"Ambassador Barrel"}}}
        ]}"#).unwrap());
        let prices = Arc::new(PriceTable::from_dump_json(br#"{
            "Cinta String Blueprint":[{"order_type":"sell","median":12,"subtype":"blueprint"},{"order_type":"sell","median":99,"subtype":"crafted"}]
        }"#, "2026-01-01").unwrap());
        let row = |id: &str, quantity, name: &str| CollectionRow {
            id: id.into(),
            name: name.into(),
            quantity,
            ..Default::default()
        };
        let rows: Arc<[CollectionRow]> = vec![
            row("/Lotus/Types/Recipes/Weapons/WeaponParts/DaxDuviriAsymmetricalLongBowStringBlueprint", 2, "Dax Duviri Asymmetrical Long Bow String Blueprint"),
            row("/Lotus/Types/Recipes/Weapons/WeaponParts/DaxDuviriAsymmetricalLongBowString", 7, "Cinta String"),
            row("/Lotus/Types/Recipes/Weapons/WeaponParts/GrnGhoulSawHandleBlueprint", 1, "Ghoulsaw Grip"),
            row("/Lotus/Types/Recipes/Weapons/WeaponParts/AmbassadorBarrelBlueprint", 1, "Ambassador Barrel Blueprint"),
        ].into();
        let mut state = SellingState {
            status: Listings::Available,
            items: Some(items),
            ..Default::default()
        };
        state.query.search = "Cinta String Blueprint".into();
        let result = derive(&mut state, &rows, None, Some(&prices), true);
        assert_eq!(result.rows.len(), 1);
        let cinta = &result.rows[0];
        assert_eq!(cinta.item.name, "Cinta String Blueprint");
        assert_eq!(cinta.item.quantity, 2);
        assert_eq!(cinta.item.platinum, Some(12));
        assert_eq!(cinta.listing_subtype.as_deref(), Some("blueprint"));
        state.query.search.clear();
        let result = derive(&mut state, &rows, None, Some(&prices), true);
        assert!(
            result
                .rows
                .iter()
                .any(|row| row.item.name == "Ghoulsaw Grip Blueprint")
        );
        assert!(
            result
                .rows
                .iter()
                .any(|row| row.item.name == "Ambassador Barrel Blueprint")
        );
    }

    #[test]
    fn public_holdings_show_exact_variants_and_sculptures_without_listing_details() {
        let items = Arc::new(MarketItems::from_response(br#"{"data":[
            {"id":"fish","slug":"mortus_lungfish","gameRef":"/Lotus/Types/Items/Fish/Eidolon/DayUncommonFishBItem","tags":["fish"],"bulkTradable":true,"subtypes":["small","medium","large"],"i18n":{"en":{"name":"Mortus Lungfish"}}},
            {"id":"riven","slug":"rifle_riven_mod_veiled","gameRef":"/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare","tags":["mod","riven_mod","veiled_riven"],"subtypes":["unrevealed","revealed"],"i18n":{"en":{"name":"Rifle Riven Mod (Veiled)"}}},
            {"id":"gem","slug":"star_crimzian","gameRef":"/Lotus/Types/Items/Gems/Eidolon/RareGemACutAItem","tags":["gem"],"bulkTradable":true,"i18n":{"en":{"name":"Star Crimzian"}}},
            {"id":"sculpture","slug":"ayatan_anasa_sculpture","gameRef":"/Lotus/Types/Items/FusionTreasures/OroFusexF","tags":["ayatan_sculpture"],"bulkTradable":true,"maxAmberStars":2,"maxCyanStars":2,"i18n":{"en":{"name":"Ayatan Anasa Sculpture"}}},
            {"id":"mod","slug":"galvanized_reflex","gameRef":"/Lotus/Upgrades/Mods/Melee/Expert/WeaponHeavyAttackEfficiencySPSubMod","tags":["mod"],"maxRank":10,"i18n":{"en":{"name":"Galvanized Reflex"}}},
            {"id":"elementalist","slug":"galvanized_elementalist","gameRef":"/Lotus/Upgrades/Mods/Melee/Expert/WeaponMeleeStatusChanceSPSubMod","tags":["mod"],"maxRank":10,"i18n":{"en":{"name":"Galvanized Elementalist"}}}
        ]}"#).unwrap());
        let row = |id: &str, quantity, tradable_copies| CollectionRow {
            id: id.into(),
            name: "Unknown internal name".into(),
            quantity,
            tradable_copies,
            ..Default::default()
        };
        let mut ranked = row(
            "/Lotus/Upgrades/Mods/Melee/Expert/WeaponHeavyAttackEfficiencySPMod#5",
            1,
            None,
        );
        ranked.rank = Some(5);
        ranked.category = Some(Category::Mod);
        let rows: Arc<[CollectionRow]> = vec![
            row(
                "/Lotus/Types/Items/Fish/Eidolon/DayUncommonFishBItemMedium",
                4,
                None,
            ),
            row(
                "/Lotus/Types/Items/Fish/Eidolon/DayUncommonFishBItemLarge",
                3,
                None,
            ),
            row(
                "/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod",
                5,
                Some(2),
            ),
            row("/Lotus/Types/Items/Gems/Eidolon/RareGemACutAItem", 6, None),
            row("/Lotus/Types/Items/Gems/Eidolon/RareGemAItem", 8, None),
            row(
                "/Lotus/Types/Recipes/EidolonRecipes/Prospecting/RareGemACutABlueprint",
                1,
                None,
            ),
            row("/Lotus/Types/Items/FusionTreasures/OroFusexF", 2, None),
            ranked,
            CollectionRow {
                id: "/Lotus/Upgrades/Mods/Melee/Expert/WeaponMeleeStatusChanceSPMod#10".into(),
                name: "Unknown internal name".into(),
                quantity: 1,
                rank: Some(10),
                category: Some(Category::Mod),
                ..Default::default()
            },
        ]
        .into();
        let mut state = SellingState {
            status: Listings::Available,
            items: Some(items),
            ..Default::default()
        };
        let result = derive(&mut state, &rows, None, None, true);
        let fish: Vec<_> = result
            .rows
            .iter()
            .filter(|row| row.listing_id == "fish")
            .collect();
        assert_eq!(fish.len(), 2);
        assert!(fish.iter().any(|row| row.item.name == "Mortus Lungfish"
            && row.item.quantity == 4
            && row.listing_subtype.as_deref() == Some("medium")));
        assert!(
            fish.iter().any(
                |row| row.item.quantity == 3 && row.listing_subtype.as_deref() == Some("large")
            )
        );
        let riven = result
            .rows
            .iter()
            .find(|row| row.listing_id == "riven")
            .unwrap();
        assert_eq!(
            (
                riven.item.name.as_str(),
                riven.item.quantity,
                riven.listing_subtype.as_deref()
            ),
            ("Rifle Riven Mod (Veiled)", 2, Some("unrevealed"))
        );
        assert_eq!(
            result
                .rows
                .iter()
                .find(|row| row.listing_id == "gem")
                .unwrap()
                .item
                .name,
            "Star Crimzian"
        );
        assert_eq!(
            result
                .rows
                .iter()
                .filter(|row| row.listing_id == "gem")
                .count(),
            1
        );
        let sculpture = result
            .rows
            .iter()
            .find(|row| row.listing_slug.as_deref() == Some("ayatan_anasa_sculpture"))
            .unwrap();
        assert_eq!(
            (sculpture.item.name.as_str(), sculpture.item.quantity),
            ("Ayatan Anasa Sculpture", 2)
        );
        assert!(
            sculpture.listing_id.is_empty()
                && sculpture.item.platinum.is_none()
                && sculpture.listing_subtype.is_none()
        );
        assert_eq!(
            result
                .rows
                .iter()
                .find(|row| row.listing_id == "mod")
                .unwrap()
                .listing_rank,
            Some(5)
        );
        state.query.search = "galvanized".into();
        let named = derive(&mut state, &rows, None, None, true);
        assert_eq!(named.rows.len(), 2);
        assert!(
            named
                .rows
                .iter()
                .any(|row| row.item.name == "Galvanized Reflex" && row.listing_rank == Some(5))
        );
        assert!(
            named
                .rows
                .iter()
                .any(|row| row.item.name == "Galvanized Elementalist"
                    && row.listing_rank == Some(10))
        );
        state.query.search = "mortus lungfish".into();
        assert_eq!(derive(&mut state, &rows, None, None, true).rows.len(), 2);
        state.query.search = "Rifle Riven Mod (Veiled)".into();
        assert_eq!(derive(&mut state, &rows, None, None, true).rows.len(), 1);
        let unknown: Arc<[CollectionRow]> = vec![row(
            "/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod",
            1,
            None,
        )]
        .into();
        assert!(
            derive(&mut state, &unknown, None, None, true)
                .rows
                .is_empty()
        );
    }

    #[test]
    fn ranked_duplicates_filters_and_lost_evidence() {
        let mut unranked = mod_row(None, Some(0));
        unranked.quantity = 2;
        let rows: Arc<[CollectionRow]> = vec![
            unranked,
            mod_row(Some(10), Some(0)),
            CollectionRow {
                id: "/Lotus/Types/Recipes/Other".into(),
                name: "Other".into(),
                quantity: 1,
                ..Default::default()
            },
            CollectionRow {
                id: "/Lotus/Types/Recipes/Unlisted".into(),
                quantity: 2,
                ..Default::default()
            },
        ]
        .into();
        let mut state = SellingState {
            status: Listings::Available,
            items: Some(items()),
            ..Default::default()
        };
        let price = prices();
        let slice = derive(&mut state, &rows, None, Some(&price), true);
        assert_eq!(slice.rows.len(), 3); // Unlisted excluded; a listing without a quote remains.
        assert!(
            slice
                .rows
                .iter()
                .any(|r| r.item.name == "Other" && r.item.platinum.is_none())
        );
        state.query.duplicates_only = true;
        state.query.highest_platinum = true;
        let slice = derive(&mut state, &rows, None, Some(&price), true);
        assert_eq!(
            slice
                .rows
                .iter()
                .map(|r| (r.listing_rank, r.item.platinum))
                .collect::<Vec<_>>(),
            [(Some(0), Some(12))]
        );
        state.query.equipped = Equipped::Equipped;
        let equipped = derive(&mut state, &rows, None, Some(&price), true);
        assert!(equipped.rows.is_empty());
        state.query.duplicates_only = false;
        state.query.equipped = Equipped::Any;
        let all_ranks = derive(&mut state, &rows, None, Some(&price), true);
        assert_eq!(
            (
                all_ranks.rows[0].listing_rank,
                all_ranks.rows[0].item.platinum
            ),
            (Some(10), Some(130))
        );
        state.query.duplicates_only = true;
        state.query.min_platinum = 100;
        assert!(
            derive(&mut state, &rows, None, Some(&price), true)
                .rows
                .is_empty()
        );
        state.query.rank = Some(0);
        state.query.min_platinum = 10;
        state.query.equipped = Equipped::Unequipped;
        assert_eq!(
            derive(&mut state, &rows, None, Some(&price), true)
                .rows
                .len(),
            1
        );
        state.query.equipped = Equipped::Equipped;
        assert!(
            derive(&mut state, &rows, None, Some(&price), true)
                .rows
                .is_empty()
        );
        assert!(
            derive(&mut state, &rows, None, Some(&price), false)
                .rows
                .is_empty()
        );
        on_game_lost(&mut state);
        assert!(!derive(&mut state, &rows, None, Some(&price), true).inventory_verified);
        on_inventory_result(&mut state, true);
        assert!(derive(&mut state, &rows, None, Some(&price), true).inventory_verified);
    }
    #[test]
    fn rank_zero_singleton_is_spare_only_with_same_ranked_mod() {
        let unranked = mod_row(None, Some(0));
        let ranked = mod_row(Some(3), Some(1));
        let mut other = mod_row(Some(3), Some(0));
        other.id = "/Lotus/Upgrades/Mods/Other#3".into();
        let mut state = SellingState {
            status: Listings::Available,
            items: Some(items()),
            ..Default::default()
        };
        state.query.duplicates_only = true;
        let rows: Arc<[CollectionRow]> = vec![unranked.clone(), ranked.clone()].into();
        let result = derive(&mut state, &rows, None, Some(&prices()), true);
        assert_eq!(result.rows.len(), 1);
        assert_eq!(
            (result.rows[0].listing_rank, result.rows[0].item.quantity),
            (Some(0), 1)
        );
        state.query.equipped = Equipped::Unequipped;
        assert_eq!(
            derive(&mut state, &rows, None, Some(&prices()), true)
                .rows
                .len(),
            1
        );
        state.query.rank = Some(3);
        assert!(
            derive(&mut state, &rows, None, Some(&prices()), true)
                .rows
                .is_empty()
        );
        state.query.rank = Some(0);
        state.query.min_platinum = 13;
        assert!(
            derive(&mut state, &rows, None, Some(&prices()), true)
                .rows
                .is_empty()
        );
        state.query.min_platinum = 0;
        state.query.equipped = Equipped::Equipped;
        assert!(
            derive(&mut state, &rows, None, Some(&prices()), true)
                .rows
                .is_empty()
        );
        state.query.equipped = Equipped::Any;
        state.query.rank = None;
        let mut arcane_zero = unranked.clone();
        arcane_zero.category = Some(Category::Arcane);
        let mut arcane_ranked = mod_row(Some(3), Some(1));
        arcane_ranked.category = Some(Category::Arcane);
        let arcane_rows: Arc<[CollectionRow]> = vec![arcane_zero, arcane_ranked].into();
        assert!(
            derive(&mut state, &arcane_rows, None, Some(&prices()), true)
                .rows
                .is_empty()
        );
        for rows in [vec![unranked.clone()], vec![ranked], vec![unranked, other]] {
            assert!(
                derive(&mut state, &rows.into(), None, Some(&prices()), true)
                    .rows
                    .is_empty()
            );
        }
    }
    #[test]
    fn duplicates_keep_partial_and_unknown_equipment_evidence() {
        let mut partial = mod_row(None, Some(1));
        partial.quantity = 2;
        let mut unknown = mod_row(Some(5), None);
        unknown.quantity = 2;
        let mut fully_equipped = mod_row(Some(10), Some(2));
        fully_equipped.quantity = 2;
        let rows: Arc<[CollectionRow]> = vec![partial, unknown, fully_equipped].into();
        let mut state = SellingState {
            status: Listings::Available,
            items: Some(items()),
            ..Default::default()
        };
        state.query.duplicates_only = true;
        let result = derive(&mut state, &rows, None, Some(&prices()), true);
        assert_eq!(result.rows.len(), 2);
        assert!(
            result
                .rows
                .iter()
                .any(|row| row.listing_rank == Some(5) && row.item.equipped.is_none())
        );
        state.query.equipped = Equipped::Unequipped;
        let result = derive(&mut state, &rows, None, Some(&prices()), true);
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0].listing_rank, Some(0));
    }
    #[test]
    fn tracked_sets_use_quantities_and_count_known_absent_parts_as_zero() {
        let catalog = Arc::new(CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Weapons/Prime","name":"Example Prime","type":"Rifle","category":"Primary","components":[
            {"uniqueName":"/Lotus/Types/Recipes/Bp","name":"Blueprint","tradable":true,"ducats":15},
            {"uniqueName":"/Lotus/Types/Recipes/Blade","name":"Blade","tradable":true,"ducats":15,"itemCount":2}]}]"#).unwrap());
        let row = |id: &str, quantity| CollectionRow {
            id: id.into(),
            quantity,
            ..Default::default()
        };
        let mut state = SellingState {
            status: Listings::Available,
            items: Some(items()),
            ..Default::default()
        };
        Arc::make_mut(&mut state.set_details)
            .insert("set".into(), Ok(bundle(&[("bp", 1), ("part", 2)])));
        let price = prices();
        let single: Arc<[CollectionRow]> = vec![row("/Lotus/Types/Recipes/Bp", 1)].into();
        assert_eq!(
            derive(&mut state, &single, Some(&catalog), Some(&price), true)
                .rows
                .iter()
                .find(|r| r.listing_id == "set")
                .unwrap()
                .set,
            SetEvidence::Incomplete
        );
        let short: Arc<[CollectionRow]> = vec![
            row("/Lotus/Types/Recipes/Bp", 2),
            row("/Lotus/Types/Recipes/Blade", 1),
        ]
        .into();
        assert_eq!(
            derive(&mut state, &short, Some(&catalog), Some(&price), true)
                .rows
                .iter()
                .find(|r| r.listing_id == "set")
                .unwrap()
                .set,
            SetEvidence::Incomplete
        );
        let saved = Inputs {
            rows: &short,
            catalog: Some(&catalog),
            crafts: None,
            prices: Some(&price),
            verified: false,
            saved_at: Some(123),
        };
        let mut pending = Vec::new();
        on_derived(&mut state, saved, &mut pending);
        let preview = state.published.as_ref().unwrap();
        assert!(!preview.inventory_verified);
        assert_eq!(preview.inventory_saved_at, Some(123));
        assert_eq!(
            preview
                .rows
                .iter()
                .find(|row| row.listing_id == "set")
                .unwrap()
                .set,
            SetEvidence::Incomplete
        );
        let short_with_missing: Arc<[CollectionRow]> =
            vec![row("/Lotus/Types/Recipes/Blade", 1)].into();
        assert_eq!(
            derive(
                &mut state,
                &short_with_missing,
                Some(&catalog),
                Some(&price),
                true
            )
            .rows
            .iter()
            .find(|r| r.listing_id == "set")
            .unwrap()
            .set,
            SetEvidence::Incomplete
        );
        let full: Arc<[CollectionRow]> = vec![
            row("/Lotus/Types/Recipes/Bp", 3),
            row("/Lotus/Types/Recipes/Blade", 4),
        ]
        .into();
        assert_eq!(
            derive(&mut state, &full, Some(&catalog), Some(&price), true)
                .rows
                .iter()
                .find(|r| r.listing_id == "set")
                .unwrap()
                .set,
            SetEvidence::Complete(2)
        );
        state.query.duplicates_only = true;
        assert!(
            derive(&mut state, &full, Some(&catalog), Some(&price), true)
                .rows
                .iter()
                .any(|r| r.set == SetEvidence::Complete(2))
        );
        state.query.duplicates_only = false;
        let built: Arc<[CollectionRow]> = vec![row("/Lotus/Weapons/Prime", 3)].into();
        assert!(
            derive(&mut state, &built, Some(&catalog), Some(&price), true)
                .rows
                .is_empty()
        );
    }

    #[test]
    fn public_set_member_missing_from_recipe_makes_coverage_insufficient() {
        let catalog = Arc::new(CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Weapons/Prime","name":"Example Prime","type":"Rifle","category":"Primary","components":[
            {"uniqueName":"/Lotus/Types/Recipes/Bp","name":"Blueprint","tradable":true,"ducats":15},
            {"uniqueName":"/Lotus/Types/Recipes/Blade","name":"Blade","tradable":true,"ducats":15}]}]"#).unwrap());
        let items = Arc::new(MarketItems::from_response(br#"{"data":[
            {"id":"set","gameRef":"/Lotus/Weapons/Prime","tags":["set"],"i18n":{"en":{"name":"Example Prime Set"}}},
            {"id":"bp","gameRef":"/Lotus/Types/Recipes/Bp","i18n":{"en":{"name":"Example Prime Blueprint"}}},
            {"id":"blade","gameRef":"/Lotus/Types/Recipes/Blade","i18n":{"en":{"name":"Example Prime Blade"}}},
            {"id":"handle","gameRef":"/Lotus/Types/Recipes/Handle","i18n":{"en":{"name":"Example Prime Handle"}}}
        ]}"#).unwrap());
        let rows: Arc<[CollectionRow]> =
            vec!["/Lotus/Types/Recipes/Bp", "/Lotus/Types/Recipes/Blade"]
                .into_iter()
                .map(|id| CollectionRow {
                    id: id.into(),
                    quantity: 2,
                    ..Default::default()
                })
                .collect::<Vec<_>>()
                .into();
        let mut state = SellingState {
            items: Some(items),
            status: Listings::Available,
            ..Default::default()
        };
        Arc::make_mut(&mut state.set_details).insert(
            "set".into(),
            Ok(bundle(&[("bp", 1), ("blade", 1), ("handle", 1)])),
        );
        assert_eq!(
            derive(&mut state, &rows, Some(&catalog), None, true)
                .rows
                .iter()
                .find(|r| r.listing_id == "set")
                .unwrap()
                .set,
            SetEvidence::Insufficient
        );
        let all: Arc<[CollectionRow]> = vec![
            "/Lotus/Types/Recipes/Bp",
            "/Lotus/Types/Recipes/Blade",
            "/Lotus/Types/Recipes/Handle",
        ]
        .into_iter()
        .map(|id| CollectionRow {
            id: id.into(),
            quantity: 2,
            ..Default::default()
        })
        .collect::<Vec<_>>()
        .into();
        assert_eq!(
            derive(&mut state, &all, Some(&catalog), None, true)
                .rows
                .iter()
                .find(|r| r.listing_id == "set")
                .unwrap()
                .set,
            SetEvidence::Complete(2)
        );
    }

    #[test]
    fn known_absent_set_part_is_verified_zero_only_on_a_full_read() {
        let catalog = Arc::new(CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Weapons/Prime","name":"Example Prime","type":"Rifle","category":"Primary","components":[
            {"uniqueName":"/Lotus/Types/Recipes/Bp","name":"Blueprint","tradable":true,"ducats":15},
            {"uniqueName":"/Lotus/Types/Recipes/Blade","name":"Blade","tradable":true,"ducats":15},
            {"uniqueName":"/Lotus/Types/Recipes/Handle","name":"Handle","tradable":true,"ducats":15}]}]"#).unwrap());
        let items = Arc::new(MarketItems::from_response(br#"{"data":[
            {"id":"set","gameRef":"/Lotus/Weapons/Prime","tags":["set"],"i18n":{"en":{"name":"Example Prime Set"}}},
            {"id":"bp","gameRef":"/Lotus/Types/Recipes/Bp","i18n":{"en":{"name":"Example Prime Blueprint"}}},
            {"id":"blade","gameRef":"/Lotus/Types/Recipes/Blade","i18n":{"en":{"name":"Example Prime Blade"}}},
            {"id":"handle","gameRef":"/Lotus/Types/Recipes/Handle","i18n":{"en":{"name":"Example Prime Handle"}}}
        ]}"#).unwrap());
        let rows: Arc<[CollectionRow]> = ["/Lotus/Types/Recipes/Bp", "/Lotus/Types/Recipes/Blade"]
            .into_iter()
            .map(|id| CollectionRow {
                id: id.into(),
                quantity: 2,
                ..Default::default()
            })
            .collect::<Vec<_>>()
            .into();
        let mut state = SellingState {
            items: Some(items),
            status: Listings::Available,
            ..Default::default()
        };
        Arc::make_mut(&mut state.set_details).insert(
            "set".into(),
            Ok(bundle(&[("bp", 1), ("blade", 1), ("handle", 1)])),
        );
        let set_row = |slice: &SellingSlice| {
            slice
                .rows
                .iter()
                .find(|r| r.listing_id == "set")
                .map(|r| (r.set, r.item.quantity))
                .unwrap()
        };
        let verified = derive(&mut state, &rows, Some(&catalog), None, true);
        assert_eq!(set_row(&verified), (SetEvidence::Incomplete, 0));
        let handle = verified
            .rows
            .iter()
            .find(|r| r.listing_id == "set")
            .unwrap()
            .set_components
            .iter()
            .find(|c| c.item_id == "handle")
            .unwrap();
        assert_eq!(handle.owned, 0);
        // `selling_rows` only builds sets on a full read, so exercise the guard directly.
        let items = state.items.clone().unwrap();
        let listings: Vec<_> = rows
            .iter()
            .map(|row| items.holding_listing(&row.id))
            .collect();
        let partial = set_rows(
            &Inputs {
                rows: &rows,
                catalog: Some(&catalog),
                crafts: None,
                prices: None,
                verified: false,
                saved_at: None,
            },
            &items,
            &listings,
            &state.set_details,
            false,
        );
        let partial = partial.iter().find(|r| r.listing_id == "set").unwrap();
        assert_eq!(
            (partial.set, partial.item.quantity),
            (SetEvidence::Insufficient, 0)
        );
    }

    #[test]
    fn foundry_only_ingredient_does_not_expand_the_public_bundle() {
        let catalog = Arc::new(CatalogIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Weapons/Ingredient","name":"Ingredient","type":"Rifle","category":"Primary","masterable":true},
          {"uniqueName":"/Lotus/Weapons/Prime","name":"Example Prime","type":"Rifle","category":"Primary","components":[
            {"uniqueName":"/Lotus/Types/Recipes/Bp","name":"Blueprint","tradable":true,"ducats":15},
            {"uniqueName":"/Lotus/Types/Recipes/Blade","name":"Blade","tradable":true,"ducats":15},
            {"uniqueName":"/Lotus/Weapons/Ingredient","name":"Ingredient","tradable":false}]}]"#).unwrap());
        assert!(
            catalog
                .recipes()
                .find(|r| r.parent == "/Lotus/Weapons/Prime")
                .unwrap()
                .components
                .iter()
                .any(|s| s.kind == warframe_acquisition::ComponentKind::Ingredient)
        );
        let rows: Arc<[CollectionRow]> = ["/Lotus/Types/Recipes/Bp", "/Lotus/Types/Recipes/Blade"]
            .into_iter()
            .map(|id| CollectionRow {
                id: id.into(),
                quantity: 2,
                ..Default::default()
            })
            .collect::<Vec<_>>()
            .into();
        let mut state = SellingState {
            items: Some(items()),
            status: Listings::Available,
            ..Default::default()
        };
        Arc::make_mut(&mut state.set_details)
            .insert("set".into(), Ok(bundle(&[("bp", 1), ("part", 2)])));
        assert_eq!(
            derive(&mut state, &rows, Some(&catalog), None, true)
                .rows
                .iter()
                .find(|r| r.listing_id == "set")
                .unwrap()
                .set,
            SetEvidence::Complete(1)
        );
    }

    #[test]
    fn same_name_and_dimensions_leave_both_selling_estimates_unknown() {
        let items = Arc::new(
            MarketItems::from_response(
                br#"{"data":[
          {"id":"one","gameRef":"/Lotus/One","i18n":{"en":{"name":"Twin"}}},
          {"id":"two","gameRef":"/Lotus/Two","i18n":{"en":{"name":"Twin"}}}
        ]}"#,
            )
            .unwrap(),
        );
        let prices = Arc::new(
            PriceTable::from_dump_json(
                br#"{"Twin":[{"order_type":"sell","median":25}]}"#,
                "2026-01-01",
            )
            .unwrap(),
        );
        let rows: Arc<[CollectionRow]> = ["/Lotus/One", "/Lotus/Two"]
            .into_iter()
            .map(|id| CollectionRow {
                id: id.into(),
                quantity: 1,
                ..Default::default()
            })
            .collect::<Vec<_>>()
            .into();
        let mut state = SellingState {
            items: Some(items),
            status: Listings::Available,
            ..Default::default()
        };
        let slice = derive(&mut state, &rows, None, Some(&prices), true);
        assert_eq!(slice.rows.len(), 2);
        assert!(slice.rows.iter().all(|row| row.item.platinum.is_none()));
    }
    #[test]
    fn crafted_component_is_not_counted_as_its_tradeable_blueprint() {
        let catalog = Arc::new(CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Weapons/Prime","name":"Example Prime","type":"Rifle","category":"Primary","components":[
            {"uniqueName":"/Lotus/Types/Recipes/Bp","name":"Blueprint","tradable":true,"ducats":15},
            {"uniqueName":"/Lotus/Types/Recipes/ChassisComponent","name":"Chassis","tradable":true,"ducats":15}]}]"#).unwrap());
        let items = Arc::new(MarketItems::from_response(br#"{"data":[
            {"id":"set","gameRef":"/Lotus/Weapons/Prime","tags":["set"],"i18n":{"en":{"name":"Example Prime Set"}}},
            {"id":"bp","gameRef":"/Lotus/Types/Recipes/Bp","i18n":{"en":{"name":"Example Prime Blueprint"}}},
            {"id":"chassis","gameRef":"/Lotus/Types/Recipes/ChassisBlueprint","i18n":{"en":{"name":"Example Prime Chassis Blueprint"}}}
        ]}"#).unwrap());
        let row = |id: &str| CollectionRow {
            id: id.into(),
            quantity: 1,
            ..Default::default()
        };
        let mut state = SellingState {
            status: Listings::Available,
            items: Some(items),
            ..Default::default()
        };
        Arc::make_mut(&mut state.set_details)
            .insert("set".into(), Ok(bundle(&[("bp", 1), ("chassis", 1)])));
        let crafted: Arc<[CollectionRow]> = vec![
            row("/Lotus/Types/Recipes/Bp"),
            row("/Lotus/Types/Recipes/ChassisComponent"),
        ]
        .into();
        assert_eq!(
            derive(&mut state, &crafted, Some(&catalog), None, true)
                .rows
                .iter()
                .find(|r| r.listing_id == "set")
                .unwrap()
                .set,
            SetEvidence::Incomplete
        );
        let blueprint: Arc<[CollectionRow]> = vec![
            row("/Lotus/Types/Recipes/Bp"),
            row("/Lotus/Types/Recipes/ChassisBlueprint"),
        ]
        .into();
        assert_eq!(
            derive(&mut state, &blueprint, Some(&catalog), None, true)
                .rows
                .iter()
                .find(|r| r.listing_id == "set")
                .unwrap()
                .set,
            SetEvidence::Complete(1)
        );
    }

    fn eligibility_items() -> Arc<MarketItems> {
        Arc::new(MarketItems::from_response(br#"{"data":[
            {"id":"shade","gameRef":"/Lotus/Types/Sentinels/SentinelTypes/PrismaShade","i18n":{"en":{"name":"Prisma Shade"}}},
            {"id":"laser","gameRef":"/Lotus/Types/Sentinels/SentinelWeapons/PrismaBurstLaser","i18n":{"en":{"name":"Prisma Burst Laser"}}},
            {"id":"imprint","gameRef":"/Lotus/Types/Game/KubrowPet/SunikaPowerSuit","i18n":{"en":{"name":"Sunika Kubrow Imprint"}}},
            {"id":"charm","gameRef":"/Lotus/Upgrades/Mods/Sentinel/Charm","maxRank":3,"i18n":{"en":{"name":"Charm"}}},
            {"id":"maul","gameRef":"/Lotus/Upgrades/Mods/Sentinel/Maul","maxRank":3,"i18n":{"en":{"name":"Maul"}}},
            {"id":"regen","gameRef":"/Lotus/Upgrades/Mods/Sentinel/Regen","maxRank":3,"i18n":{"en":{"name":"Primed Regen"}}},
            {"id":"scan","gameRef":"/Lotus/Types/Sentinels/SentinelPrecepts/LocateCreatures","maxRank":3,"i18n":{"en":{"name":"Scan Aquatic Lifeforms"}}},
            {"id":"veiled","gameRef":"/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare","i18n":{"en":{"name":"Rifle Riven Mod (Veiled)"}}}
        ]}"#).unwrap())
    }

    fn eligibility_catalog() -> Arc<CatalogIndex> {
        Arc::new(CatalogIndex::from_wfcd_json(br#"[
            {"uniqueName":"/Lotus/Types/Sentinels/SentinelTypes/PrismaShade","name":"Prisma Shade","type":"Sentinel","category":"Sentinels"},
            {"uniqueName":"/Lotus/Upgrades/Mods/Sentinel/Charm","name":"Charm","category":"Mods","type":"Companion Mod","compatName":"Smeeta Kavat"},
            {"uniqueName":"/Lotus/Upgrades/Mods/Sentinel/Maul","name":"Maul","category":"Mods","type":"Companion Mod","compatName":"Claws"},
            {"uniqueName":"/Lotus/Upgrades/Mods/Sentinel/Regen","name":"Primed Regen","category":"Mods","type":"Companion Mod","compatName":"Sentinel"}
        ]"#).unwrap())
    }

    fn held(id: &str, category: Category, quantity: u32, tradable: Option<u32>) -> CollectionRow {
        CollectionRow {
            id: id.into(),
            name: id.rsplit('/').next().unwrap().into(),
            quantity,
            category: Some(category),
            tradable_copies: tradable,
            ..Default::default()
        }
    }

    fn offered_ids(rows: Vec<CollectionRow>, query: SellingQuery) -> Vec<(String, u32)> {
        let rows: Arc<[CollectionRow]> = rows.into();
        let catalog = eligibility_catalog();
        let mut state = SellingState {
            status: Listings::Available,
            items: Some(eligibility_items()),
            query,
            ..Default::default()
        };
        derive(&mut state, &rows, Some(&catalog), None, true)
            .rows
            .iter()
            .map(|row| (row.listing_id.clone(), row.item.quantity))
            .collect()
    }

    const SHADE: &str = "/Lotus/Types/Sentinels/SentinelTypes/PrismaShade";

    #[test]
    fn only_untouched_gear_copies_are_offered_at_the_clean_quantity() {
        let rows = |tradable| vec![held(SHADE, Category::Companion, 3, tradable)];
        assert_eq!(
            offered_ids(rows(Some(2)), SellingQuery::default()),
            [("shade".to_owned(), 2)]
        );
        // Every copy altered, or a saved read that never counted: nothing to offer.
        assert!(offered_ids(rows(Some(0)), SellingQuery::default()).is_empty());
        assert!(offered_ids(rows(None), SellingQuery::default()).is_empty());
    }

    #[test]
    fn duplicates_and_equipped_filters_use_the_offered_quantity() {
        let mut shade = held(SHADE, Category::Companion, 3, Some(1));
        shade.equipped = Some(2);
        let duplicates = SellingQuery {
            duplicates_only: true,
            ..SellingQuery::default()
        };
        // Three held but one sellable: not a duplicate.
        assert!(offered_ids(vec![shade.clone()], duplicates.clone()).is_empty());
        shade.tradable_copies = Some(2);
        shade.equipped = Some(2);
        // Two sellable copies and both counted as in use: no spare copy remains.
        assert!(offered_ids(vec![shade.clone()], duplicates).is_empty());
        let unequipped = SellingQuery {
            equipped: Equipped::Unequipped,
            ..SellingQuery::default()
        };
        assert!(offered_ids(vec![shade], unequipped).is_empty());
    }

    #[test]
    fn companion_weapons_and_live_pets_are_never_offered() {
        let rows = vec![
            held(
                "/Lotus/Types/Sentinels/SentinelWeapons/PrismaBurstLaser",
                Category::Weapon,
                1,
                Some(1),
            ),
            held(
                "/Lotus/Types/Game/KubrowPet/SunikaPowerSuit",
                Category::Companion,
                1,
                Some(0),
            ),
            held(
                "/Lotus/Types/Game/KubrowPet/SunikaPowerSuit",
                Category::Companion,
                1,
                None,
            ),
        ];
        assert!(offered_ids(rows, SellingQuery::default()).is_empty());
    }

    #[test]
    fn companion_native_precepts_are_hidden_and_general_ones_stay() {
        let precept = |id: &str| held(id, Category::Mod, 1, None);
        let rows = vec![
            precept("/Lotus/Upgrades/Mods/Sentinel/Charm"),
            precept("/Lotus/Upgrades/Mods/Sentinel/Maul"),
            precept("/Lotus/Upgrades/Mods/Sentinel/Regen"),
            // Not in the catalogue, and a precept path: hidden.
            precept("/Lotus/Types/Sentinels/SentinelPrecepts/LocateCreatures"),
        ];
        assert_eq!(
            offered_ids(rows, SellingQuery::default()),
            [("maul".to_owned(), 1), ("regen".to_owned(), 1)]
        );
    }

    #[test]
    fn a_rolled_riven_never_offers_the_veiled_listing() {
        const RIVEN: &str = "/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare";
        // One rolled copy and no veiled stack, as the decoder reports it.
        let rolled = held(RIVEN, Category::Mod, 1, Some(0));
        assert!(offered_ids(vec![rolled], SellingQuery::default()).is_empty());
        let veiled = held(RIVEN, Category::Mod, 3, Some(2));
        assert_eq!(
            offered_ids(vec![veiled], SellingQuery::default()),
            [("veiled".to_owned(), 2)]
        );
    }

    #[test]
    fn a_holding_the_catalogue_cannot_name_shows_the_market_name() {
        let rows: Arc<[CollectionRow]> = vec![
            // The catalogue knows this one, so its own name stands.
            held(SHADE, Category::Companion, 1, Some(1)),
            // Unknown to the catalogue, so only a path-derived label exists.
            held(
                "/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare",
                Category::Mod,
                1,
                Some(1),
            ),
        ]
        .into();
        let catalog = eligibility_catalog();
        let mut state = SellingState {
            status: Listings::Available,
            items: Some(eligibility_items()),
            ..Default::default()
        };
        let slice = derive(&mut state, &rows, Some(&catalog), None, true);
        let mut names: Vec<_> = slice.rows.iter().map(|r| r.item.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["PrismaShade", "Rifle Riven Mod (Veiled)"]);
    }
}
