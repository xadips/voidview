use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

use runtime::collection::{Category, CollectionRow};
use runtime::market::{LinkState, MarketSlice, OrderRow, OrderSide, OrderStatus};
use runtime::mastery_prices::{BookKey, PublicBook, QuoteStatus};
use runtime::selling::{SellingRow, SellingSlice, SetEvidence};

use super::evidence::{Evidence, ItemEvidence};

#[derive(Clone, Copy, Default)]
pub(crate) struct Filters {
    pub category: i32,
    pub stock: i32,
    pub crafting: bool,
    pub parent: i32,
    pub copies: i32,
    pub vault: i32,
    pub listed: i32,
    pub prime: i32,
    pub favorite: i32,
    pub ask: i32,
    pub complete: i32,
    pub refinement: i32,
    pub ducats: i32,
    pub sort: i32,
    pub reverse: bool,
}

impl Filters {
    fn needs_books(self) -> bool {
        self.ask != 0 || (4..=6).contains(&self.sort)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stock {
    pub eligible: Option<u32>,
    pub commitments: Option<u64>,
    pub set_commitments: Option<u64>,
    pub reserve_preview: Option<u32>,
    pub reserved: Option<u32>,
}

impl Stock {
    pub fn remainder(self) -> Option<i64> {
        Some(
            i64::from(self.eligible?)
                - i64::from(self.reserved?)
                - self.total_commitments()?.min(i64::MAX as u64) as i64,
        )
    }

    pub fn actual_shortage(self) -> Option<u64> {
        Some(
            self.total_commitments()?
                .saturating_sub(u64::from(self.eligible?)),
        )
    }

    pub fn minimum_shortage(self) -> Option<u64> {
        let eligible = self.eligible?;
        let known_commitments = self
            .commitments?
            .saturating_add(self.set_commitments.unwrap_or(0));
        Some(known_commitments.saturating_sub(u64::from(eligible)))
    }

    fn total_commitments(self) -> Option<u64> {
        Some(self.commitments?.saturating_add(self.set_commitments?))
    }
}

type Lot = (u32, u32);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct QuoteView {
    pub status: QuoteStatus,
    pub sell: Option<Lot>,
    pub buy: Option<Lot>,
    pub fetched_at: Option<u64>,
}

impl QuoteView {
    fn from_book(book: &PublicBook) -> Self {
        let lots = book.book.as_ref().map(|book| (&book.sells, &book.buys));
        let lot = |buy| {
            let (sells, buys) = lots?;
            let entry = if buy { buys } else { sells }.first()?;
            Some((entry.quote.platinum, entry.quote.per_trade))
        };
        Self {
            status: book.status,
            sell: lot(false),
            buy: lot(true),
            fetched_at: book.fetched_at,
        }
    }
}

#[derive(Default)]
pub(crate) struct QuoteCache {
    cards: BTreeMap<BookKey, (QuoteView, u64)>,
}

impl QuoteCache {
    pub fn absorb(&mut self, books: &[PublicBook], now: u64) {
        const MAX_SUMMARIES: usize = 4096;
        for book in books {
            if book.status == QuoteStatus::Loading {
                continue;
            }
            let quote = QuoteView::from_book(book);
            if self
                .cards
                .get(&book.key)
                .is_some_and(|(previous, _)| *previous == quote)
            {
                continue;
            }
            self.cards.insert(book.key.clone(), (quote, now));
        }
        if self.cards.len() > MAX_SUMMARIES {
            let mut keys: Vec<_> = self
                .cards
                .iter()
                .map(|(key, (_, at))| (*at, key.clone()))
                .collect();
            keys.sort_unstable();
            for (_, key) in keys.into_iter().take(self.cards.len() - MAX_SUMMARIES) {
                self.cards.remove(&key);
            }
        }
    }

    fn lookup(&self, key: &BookKey, now: u64) -> (Option<QuoteView>, bool) {
        let Some((mut quote, seen)) = self.cards.get(key).copied() else {
            return (None, false);
        };
        let settled = match quote.status {
            QuoteStatus::Available | QuoteStatus::NoSellers => {
                if now.saturating_sub(quote.fetched_at.unwrap_or(seen)) >= 300 {
                    quote.status = QuoteStatus::Stale;
                    false
                } else {
                    true
                }
            }
            QuoteStatus::Unavailable | QuoteStatus::Stale => now.saturating_sub(seen) < 30,
            QuoteStatus::Loading => false,
        };
        (Some(quote), settled)
    }
}

pub(crate) struct Inputs<'a> {
    pub slice: &'a SellingSlice,
    pub market: &'a MarketSlice,
    pub evidence: &'a Evidence,
    pub favorites: &'a HashSet<String>,
    pub holdings: Option<&'a [CollectionRow]>,
    pub quotes: &'a QuoteCache,
    pub now: u64,
}

pub(crate) struct Entry<'a> {
    pub row: SellingRow,
    pub key: Option<BookKey>,
    pub orders: Vec<&'a OrderRow>,
    pub listed: Option<bool>,
    pub evidence: ItemEvidence,
    pub favorite: bool,
    pub stock: Stock,
    pub book: Option<QuoteView>,
}

impl Entry<'_> {
    fn fresh_book(&self) -> bool {
        self.book.is_some_and(|book| {
            matches!(book.status, QuoteStatus::Available | QuoteStatus::NoSellers)
        })
    }

    pub fn best(&self, buy: bool, fresh_only: bool) -> Option<Lot> {
        if fresh_only && !self.fresh_book() {
            return None;
        }
        let book = self.book?;
        if buy { book.buy } else { book.sell }
    }

    fn unit(&self, buy: bool) -> Option<f64> {
        let (plat, lot) = self.best(buy, true)?;
        Some(f64::from(plat) / f64::from(lot))
    }
}

pub(crate) fn key(row: &SellingRow) -> Option<BookKey> {
    (!row.listing_id.is_empty()).then(|| BookKey {
        item_id: row.listing_id.clone(),
        rank: row.listing_rank,
        subtype: row.listing_subtype.clone(),
        per_trade: row.listing_per_trade,
    })
}

pub(crate) fn favorite_key(row: &SellingRow) -> String {
    if row.listing_id.is_empty() {
        row.item.catalog_path().to_owned()
    } else {
        format!("market:{}", row.listing_id)
    }
}

pub(crate) fn matches_order(key: &BookKey, order: &OrderRow) -> bool {
    order.item_id == key.item_id && order.rank == key.rank && order.subtype == key.subtype
}

pub(crate) fn build<'a>(
    inputs: Inputs<'a>,
    filters: Filters,
) -> (Vec<Entry<'a>>, Vec<BookKey>, usize, bool) {
    let Inputs {
        slice,
        market,
        evidence,
        favorites,
        holdings,
        quotes,
        now,
    } = inputs;
    if !slice.inventory_verified && slice.inventory_saved_at.is_none() {
        return (Vec::new(), Vec::new(), 0, false);
    }
    let known_orders = market.link == LinkState::Linked && market.fetched_at.is_some();
    let by_variant = orders_by_variant(market, known_orders);
    let set_commitments: BTreeMap<_, _> = market
        .set_commitments
        .iter()
        .map(|(id, count)| (id.as_str(), *count))
        .collect();
    let mut rows = slice.rows.to_vec();
    add_missing_orders(&mut rows, slice, market, filters, known_orders);
    let (copy_counts, reserves) = inventory_reserves(slice, holdings, evidence);
    let mut pending = Vec::new();
    let mut uncovered = 0;
    let mut unknown_stock = false;
    let mut entries = Vec::new();
    for row in rows {
        let key = key(&row);
        let (book, settled) = key
            .as_ref()
            .map_or((None, false), |key| quotes.lookup(key, now));
        let orders: Vec<_> = key
            .as_ref()
            .and_then(|key| by_variant.get(&(&key.item_id, key.rank, key.subtype.as_deref())))
            .cloned()
            .unwrap_or_default();
        let path = row.item.catalog_path();
        let mut item_evidence = evidence.items.get(path).cloned().unwrap_or_default();
        if row.item.mastered {
            item_evidence.parent = Some(true);
        }
        let favorite = favorites.contains(&favorite_key(&row));
        let set = row.set != SetEvidence::None;
        let eligible = (slice.inventory_verified && !set)
            .then(|| eligible(&row.item))
            .flatten();
        let reserve_preview = reserves
            .get(row.item.id.as_str())
            .copied()
            .flatten()
            .or_else(|| eligible.filter(|n| *n == 0).map(|_| 0));
        let stock = Stock {
            eligible,
            commitments: (known_orders && key.is_some()).then(|| {
                orders
                    .iter()
                    .filter(|order| order.side == OrderSide::Sell)
                    .map(|order| u64::from(order.quantity))
                    .sum()
            }),
            set_commitments: set_commitments.get(row.item.id.as_str()).copied().flatten(),
            reserve_preview,
            reserved: if filters.crafting {
                reserve_preview
            } else {
                Some(0)
            },
        };
        let copies = if set {
            u64::from(row.item.quantity)
        } else {
            copy_counts.get(path).copied().unwrap_or(0)
        };
        let entry = Entry {
            row,
            key,
            listed: known_orders.then_some(!orders.is_empty()),
            orders,
            evidence: item_evidence,
            favorite,
            stock,
            book,
        };
        if !matches_local(&entry, filters, copies) {
            continue;
        }
        let matches_stock = match filters.stock {
            1 => entry.stock.remainder().is_some_and(|n| n > 0),
            2 => {
                entry.stock.remainder().is_some_and(|n| n < 0)
                    || entry.stock.minimum_shortage().is_some_and(|n| n > 0)
            }
            _ => set || entry.row.item.quantity > 0,
        };
        if !matches_stock {
            unknown_stock |= filters.stock != 0 && entry.stock.remainder().is_none();
            continue;
        }
        if filters.needs_books() && entry.key.is_some() && !entry.fresh_book() {
            uncovered += 1;
        }
        if filters.needs_books()
            && !settled
            && let Some(key) = &entry.key
        {
            pending.push(key.clone());
        }
        if filters.ask == 0
            || entry
                .best(false, true)
                .is_some_and(|(p, lot)| u64::from(p) > u64::from(lot) * filters.ask as u64)
        {
            entries.push(entry);
        }
    }
    entries.sort_by(|a, b| compare(a, b, filters));
    (entries, pending, uncovered, unknown_stock)
}

type OrdersByVariant<'a> = BTreeMap<(&'a String, Option<u32>, Option<&'a str>), Vec<&'a OrderRow>>;

fn orders_by_variant(market: &MarketSlice, known_orders: bool) -> OrdersByVariant<'_> {
    let mut by_variant: BTreeMap<_, Vec<_>> = BTreeMap::new();
    if known_orders {
        for order in market.orders.iter() {
            by_variant
                .entry((&order.item_id, order.rank, order.subtype.as_deref()))
                .or_default()
                .push(order);
        }
    }
    by_variant
}

fn inventory_reserves<'a>(
    slice: &'a SellingSlice,
    holdings: Option<&'a [CollectionRow]>,
    evidence: &Evidence,
) -> (BTreeMap<&'a str, u64>, BTreeMap<&'a str, Option<u32>>) {
    let mut holding_rows: Vec<_> = holdings.map_or_else(
        || {
            slice
                .rows
                .iter()
                .filter(|row| row.set == SetEvidence::None)
                .map(|row| &row.item)
                .collect()
        },
        |rows| rows.iter().collect(),
    );
    holding_rows.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    holding_rows.dedup_by(|a, b| a.id == b.id);
    let mut copy_counts = BTreeMap::new();
    let mut outstanding_reserve: BTreeMap<_, _> = evidence
        .items
        .iter()
        .map(|(path, item)| (path.as_str(), item.reserve))
        .collect();
    let mut reserves = BTreeMap::new();
    for row in holding_rows {
        let path = row.catalog_path();
        let count = copy_counts.entry(path).or_insert(0_u64);
        *count += u64::from(row.quantity);
        if let Some(reserve) = outstanding_reserve.get_mut(path) {
            let preview = reserve.zip(eligible(row)).map(|(required, holdings)| {
                let taken = required.min(holdings);
                *reserve = Some(required - taken);
                taken
            });
            reserves.insert(row.id.as_str(), preview);
        }
    }
    (copy_counts, reserves)
}

fn add_missing_orders(
    rows: &mut Vec<SellingRow>,
    slice: &SellingSlice,
    market: &MarketSlice,
    filters: Filters,
    known_orders: bool,
) {
    if filters.stock == 2 && slice.inventory_verified && known_orders {
        let query = &slice.query;
        let search = query.search.trim().to_lowercase();
        let held: HashSet<_> = rows
            .iter()
            .filter_map(key)
            .map(|key| (key.item_id, key.rank, key.subtype))
            .collect();
        let mut added = HashSet::new();
        for order in market
            .orders
            .iter()
            .filter(|order| order.side == OrderSide::Sell && order.status == OrderStatus::Missing)
        {
            let Some(id) = order.row_id.as_ref() else {
                continue;
            };
            let Some(name) = order.name.as_ref() else {
                continue;
            };
            let variant = (order.item_id.clone(), order.rank, order.subtype.clone());
            if !order.item_id.is_empty()
                && !held.contains(&variant)
                && query.rank.is_none_or(|rank| order.rank == Some(rank))
                && !query.duplicates_only
                && query.min_platinum == 0
                && query.equipped != runtime::selling::Equipped::Equipped
                && name.to_lowercase().contains(&search)
                && added.insert(variant)
            {
                rows.push(SellingRow {
                    item: CollectionRow {
                        id: id.clone(),
                        name: name.clone(),
                        quantity: 0,
                        equipped: Some(0),
                        category: order.category,
                        image_name: order.image_name.clone(),
                        ..Default::default()
                    },
                    listing_id: order.item_id.clone(),
                    listing_rank: order.rank,
                    listing_subtype: order.subtype.clone(),
                    listing_per_trade: order.listing_per_trade,
                    listing_slug: order.listing_slug.clone(),
                    ..Default::default()
                });
            }
        }
    }
}

fn eligible(row: &CollectionRow) -> Option<u32> {
    if row
        .rank
        .zip(row.max_rank)
        .is_some_and(|(rank, max)| rank > 0 && rank < max)
    {
        return Some(0);
    }
    let equipped = row.equipped.or_else(|| {
        matches!(
            row.category,
            Some(Category::PrimePart | Category::Blueprint | Category::Relic | Category::Resource)
        )
        .then_some(0)
    })?;
    Some(row.quantity.saturating_sub(equipped))
}

fn matches_local(entry: &Entry<'_>, f: Filters, copies: u64) -> bool {
    let row = &entry.row;
    let set = row.set != SetEvidence::None;
    let category = match row.item.category {
        Some(Category::PrimePart | Category::Blueprint) => 1,
        Some(Category::Relic) => 2,
        Some(Category::Mod) => 3,
        Some(Category::Arcane) => 4,
        _ => 5,
    };
    (if f.category == 6 {
        set
    } else {
        !set && (f.category == 0 || f.category == category)
    }) && choice(f.parent, entry.evidence.parent)
        && choice(f.copies, Some(copies > 1))
        && choice(f.vault, entry.evidence.vault)
        && choice(f.listed, entry.listed)
        && choice(
            f.prime,
            row.item.category.map(|category| {
                category == Category::PrimePart
                    || category == Category::Blueprint
                        && row.item.name.split_whitespace().any(|word| word == "Prime")
            }),
        )
        && choice(f.favorite, Some(entry.favorite))
        && choice(
            f.complete,
            match row.set {
                SetEvidence::Complete(_) => Some(true),
                SetEvidence::Incomplete => Some(false),
                _ => None,
            },
        )
        && (f.refinement == 0
            || row.listing_subtype.as_deref()
                == Some(match f.refinement {
                    1 => "intact",
                    2 => "exceptional",
                    3 => "flawless",
                    _ => "radiant",
                }))
        && choice(
            f.ducats,
            redeemable_ducats(&row.item).map(|ducats| ducats > 0),
        )
}

pub(crate) fn redeemable_ducats(item: &CollectionRow) -> Option<u32> {
    item.ducats.or_else(|| {
        item.category
            .is_some_and(|category| !matches!(category, Category::PrimePart | Category::Blueprint))
            .then_some(0)
    })
}

fn choice(filter: i32, evidence: Option<bool>) -> bool {
    match filter {
        1 => evidence == Some(true),
        2 => evidence == Some(false),
        _ => true,
    }
}

fn compare(a: &Entry<'_>, b: &Entry<'_>, f: Filters) -> Ordering {
    let number = |entry: &Entry<'_>| match f.sort {
        1 => entry.row.item.platinum.map(f64::from),
        2 => redeemable_ducats(&entry.row.item).map(f64::from),
        3 => Some(f64::from(entry.row.item.quantity)),
        4 => Some(f64::from(entry.row.item.ducats.filter(|n| *n > 0)?) / entry.unit(false)?),
        5 => entry.unit(false),
        6 => entry.unit(true),
        _ => None,
    };
    let name = || {
        a.row
            .item
            .name
            .to_lowercase()
            .cmp(&b.row.item.name.to_lowercase())
    };
    let reverse = |order: Ordering| if f.reverse { order.reverse() } else { order };
    let cmp = if f.sort == 0 {
        reverse(name())
    } else {
        match (number(a), number(b)) {
            (Some(a), Some(b)) => reverse(b.total_cmp(&a)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
        .then_with(name)
    };
    cmp.then_with(|| a.row.item.id.cmp(&b.row.item.id))
        .then_with(|| a.key.cmp(&b.key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn strict_ask_coverage_advances_beyond_the_first_book_request_batch() {
        let rows: Vec<_> = (0..70)
            .map(|index| SellingRow {
                item: CollectionRow {
                    id: format!("item-{index}"),
                    name: format!("Item {index}"),
                    quantity: 1,
                    ..Default::default()
                },
                listing_id: format!("listing-{index}"),
                ..Default::default()
            })
            .collect();
        let slice = SellingSlice {
            inventory_verified: true,
            rows: Arc::from(rows),
            ..Default::default()
        };
        let market = MarketSlice::default();
        let evidence = Evidence::default();
        let favorites = HashSet::new();
        let mut quotes = QuoteCache::default();
        let scan = |quotes: &QuoteCache, now| {
            let (entries, pending, uncovered, _) = build(
                Inputs {
                    slice: &slice,
                    market: &market,
                    evidence: &evidence,
                    favorites: &favorites,
                    holdings: None,
                    quotes,
                    now,
                },
                Filters {
                    ask: 5,
                    ..Default::default()
                },
            );
            (
                entries
                    .into_iter()
                    .map(|entry| entry.row.listing_id)
                    .collect::<Vec<_>>(),
                pending,
                uncovered,
            )
        };
        let (shown, pending, uncovered) = scan(&quotes, 100);
        assert!(shown.is_empty());
        assert_eq!(uncovered, 70);
        for key in pending.into_iter().take(64) {
            quotes.cards.insert(
                key,
                (
                    QuoteView {
                        status: QuoteStatus::Available,
                        sell: Some((10, 2)),
                        buy: None,
                        fetched_at: Some(100),
                    },
                    100,
                ),
            );
        }
        let (shown, pending, uncovered) = scan(&quotes, 101);
        assert!(shown.is_empty(), "5p per unit does not match >5p");
        assert_eq!(uncovered, 6);
        for key in pending {
            quotes.cards.insert(
                key,
                (
                    QuoteView {
                        status: QuoteStatus::Available,
                        sell: Some((11, 2)),
                        buy: None,
                        fetched_at: Some(101),
                    },
                    101,
                ),
            );
        }
        let (shown, pending, uncovered) = scan(&quotes, 102);
        assert_eq!(shown.len(), 6);
        assert!(shown.contains(&"listing-64".to_owned()));
        assert!(pending.is_empty());
        assert_eq!(uncovered, 0);
        let (shown, pending, _) = scan(&quotes, 401);
        assert!(shown.is_empty());
        assert_eq!(pending.len(), 70);
    }

    #[test]
    fn ducat_ratio_keeps_missing_asks_last_in_both_directions() {
        let item = |name: &str, ask: Option<Lot>| Entry {
            row: SellingRow {
                item: CollectionRow {
                    name: name.into(),
                    ducats: Some(100),
                    ..Default::default()
                },
                ..Default::default()
            },
            key: None,
            orders: Vec::new(),
            listed: None,
            evidence: ItemEvidence::default(),
            favorite: false,
            stock: Stock::default(),
            book: ask.map(|lot| QuoteView {
                status: QuoteStatus::Available,
                sell: Some(lot),
                buy: None,
                fetched_at: Some(100),
            }),
        };
        let cheap = item("Cheap", Some((15, 3)));
        let expensive = item("Expensive", Some((8, 1)));
        let unknown = item("Unknown", None);
        let default = Filters {
            sort: 4,
            ..Default::default()
        };
        let reversed = Filters {
            reverse: true,
            ..default
        };
        assert_eq!(compare(&cheap, &expensive, default), Ordering::Less);
        assert_eq!(compare(&expensive, &cheap, reversed), Ordering::Less);
        for filters in [default, reversed] {
            assert_eq!(compare(&expensive, &unknown, filters), Ordering::Less);
        }
    }

    #[test]
    fn stock_subtracts_hidden_sales_and_craft_reserve_but_keeps_buy_only_listed() {
        let listing = |id: &str| SellingRow {
            item: CollectionRow {
                id: id.into(),
                category: Some(Category::PrimePart),
                quantity: 5,
                ..Default::default()
            },
            listing_id: id.into(),
            ..Default::default()
        };
        let slice = SellingSlice {
            inventory_verified: true,
            rows: Arc::from([listing("part"), listing("buy-only")]),
            ..Default::default()
        };
        let market = MarketSlice {
            link: LinkState::Linked,
            fetched_at: Some(100),
            set_commitments: Arc::from([("part".into(), Some(0)), ("buy-only".into(), Some(0))]),
            orders: Arc::from([
                OrderRow {
                    item_id: "part".into(),
                    side: OrderSide::Sell,
                    quantity: 2,
                    visible: false,
                    ..Default::default()
                },
                OrderRow {
                    item_id: "buy-only".into(),
                    side: OrderSide::Buy,
                    quantity: 8,
                    ..Default::default()
                },
            ]),
            ..Default::default()
        };
        let mut evidence = Evidence::default();
        for (id, reserve) in [("part", 1), ("buy-only", 0)] {
            evidence.items.insert(
                id.into(),
                ItemEvidence {
                    reserve: Some(reserve),
                    ..Default::default()
                },
            );
        }
        let favorites = HashSet::new();
        let quotes = QuoteCache::default();
        let query = |market| {
            build(
                Inputs {
                    slice: &slice,
                    market,
                    evidence: &evidence,
                    favorites: &favorites,
                    holdings: None,
                    quotes: &quotes,
                    now: 100,
                },
                Filters {
                    crafting: true,
                    ..Default::default()
                },
            )
            .0
            .into_iter()
            .map(|entry| (entry.row.listing_id, entry.listed, entry.stock.remainder()))
            .collect::<Vec<_>>()
        };
        let entries = query(&market);
        assert_eq!(entries[0], ("buy-only".into(), Some(true), Some(5)));
        assert_eq!(entries[1], ("part".into(), Some(true), Some(2)));
        let mut with_set = market.clone();
        with_set.set_commitments =
            Arc::from([("part".into(), Some(1)), ("buy-only".into(), Some(0))]);
        assert_eq!(query(&with_set)[1].2, Some(1));
        let unknown = query(&MarketSlice::default());
        assert_eq!(unknown[0].1, None);
        assert_eq!(unknown[0].2, None);
    }

    #[test]
    fn stock_distinguishes_reserves_from_actual_overlisting() {
        let stock = Stock {
            eligible: Some(5),
            commitments: Some(3),
            set_commitments: Some(0),
            reserve_preview: Some(3),
            reserved: Some(3),
        };
        assert_eq!(stock.remainder(), Some(-1));
        assert_eq!(stock.actual_shortage(), Some(0));
        assert_eq!(
            Stock {
                reserved: Some(0),
                ..stock
            }
            .remainder(),
            Some(2)
        );
        assert_eq!(
            Stock {
                commitments: None,
                ..stock
            }
            .remainder(),
            None
        );
        assert_eq!(
            Stock {
                eligible: Some(1),
                ..stock
            }
            .actual_shortage(),
            Some(2)
        );
    }
}
