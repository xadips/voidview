//! Read-only selling candidates from current inventory evidence and public market identities.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use warframe_acquisition::{CatalogIndex, PriceTable};
use warframe_market::{MarketError, MarketItems, MarketSet};

use crate::collection::{CollectionRow, query};
use crate::core::{self, Ctx};
use crate::hub::SliceUpdate;
use crate::intent::{IntentError, IntentId, Outcome};
use crate::market::{MarketBackend, MarketState};
use crate::slices::same_arc;
use crate::worker::{CancelToken, Capability};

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
}
#[derive(Debug)]
pub enum Event {
    MasteryPrices(crate::mastery_prices::Event),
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
    pub prices: Option<&'a Arc<PriceTable>>,
    pub verified: bool,
    pub saved_at: Option<u64>,
}
#[derive(Default)]
pub(crate) struct SellingState {
    mastery_prices: crate::mastery_prices::State,
    query: SellingQuery,
    status: Listings,
    items: Option<Arc<MarketItems>>,
    waiting: Vec<IntentId>,
    published: Option<SellingSlice>,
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
    prices: Option<Arc<PriceTable>>,
    items: Option<Arc<MarketItems>>,
    verified: bool,
    saved_at: Option<u64>,
    status: Listings,
    query: SellingQuery,
}

impl SellingState {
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
    row.platinum = items
        .name(listing.item_id)
        .filter(|_| items.quote_identity_is_unique(listing))
        .and_then(|public_name| {
            prices.and_then(|table| {
                table.exact_listing_price(public_name, listing.subtype, listing.rank)
            })
        });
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
    mut inputs: Inputs<'_>,
    pending: &mut Vec<SliceUpdate>,
) {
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
        let mut seen_ids = HashSet::new();
        state.set_candidates = match (inputs.catalog, &state.items) {
            (Some(catalog), Some(items)) => catalog
                .recipes()
                .filter_map(|recipe| {
                    let listing = items.set_listing(&recipe.parent)?;
                    let slug = items.set_slug(listing.item_id)?;
                    seen_ids
                        .insert(listing.item_id.to_owned())
                        .then(|| (listing.item_id.to_owned(), slug.to_owned()))
                })
                .collect(),
            _ => Vec::new(),
        };
    }
    if state.seen.as_ref().is_some_and(|seen| {
        Arc::ptr_eq(&seen.rows, inputs.rows)
            && same_arc(seen.catalog.as_ref(), inputs.catalog)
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
    let changed = state.mastery_prices.start(market, backend, ctx);
    if changed {
        state.seen = None;
    }
    changed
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
        // Build the duplicate index over all holdings before any rank, price, or equipment filter.
        let duplicates = query::duplicate_flags(inputs.rows);
        let listings: Vec<_> = inputs
            .rows
            .iter()
            .map(|row| items.holding_listing(&row.id, row.max_rank))
            .collect();
        for (i, (row, listing)) in inputs.rows.iter().zip(&listings).enumerate() {
            if row.quantity == 0 || (state.query.duplicates_only && !duplicates[i]) {
                continue;
            }
            let Some(listing) = listing else {
                continue;
            };
            rows.push(selling_row(
                row,
                items,
                listing,
                inputs.prices,
                SetEvidence::None,
                Arc::from([]),
            ));
        }
        let sets = set_rows(
            inputs,
            items,
            &listings,
            &state.set_details,
            state.set_paused,
        );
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
                prices,
                verified,
                saved_at: None,
            },
            &mut pending,
        );
        state.published.clone().unwrap()
    }
    #[test]
    fn ranked_duplicates_filters_and_lost_evidence() {
        let rows: Arc<[CollectionRow]> = vec![
            mod_row(None, Some(0)),
            mod_row(Some(10), Some(1)),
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
        assert_eq!(
            (
                equipped.rows[0].listing_rank,
                equipped.rows[0].item.platinum
            ),
            (Some(10), Some(130))
        );
        state.query.equipped = Equipped::Any;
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
    fn duplicates_keep_partial_and_unknown_equipment_evidence() {
        let mut partial = mod_row(None, Some(1));
        partial.quantity = 2;
        let unknown = mod_row(Some(5), None);
        let fully_equipped = mod_row(Some(10), Some(1));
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
            .map(|row| items.holding_listing(&row.id, row.max_rank))
            .collect();
        let partial = set_rows(
            &Inputs {
                rows: &rows,
                catalog: Some(&catalog),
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
}
