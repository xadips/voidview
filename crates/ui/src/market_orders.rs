use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

use crate::present::artwork_url;
use runtime::Slices;
use runtime::collection::Category;
use runtime::market::{OrderRow, OrderSide, OrderStatus};
use runtime::mastery_prices::{BookKey, MAX_VISIBLE, QuoteStatus};
use slint::{Model, ModelRc, VecModel};

use crate::{MainWindow, MarketOrderCard};

pub(crate) const ORDER_PAGE_SIZE: usize = 32;

pub(crate) fn valid_lot(row: &OrderRow) -> Option<u32> {
    let lot = row.per_trade;
    ((1..=6).contains(&lot)
        && row.quantity != 0
        && row.quantity.is_multiple_of(lot)
        && (lot == 1 || row.listing_per_trade.is_some()))
    .then_some(lot)
}

pub(crate) fn can_compare(row: &OrderRow) -> bool {
    row.comparison_supported && !row.item_id.is_empty() && valid_lot(row).is_some()
}

pub(crate) fn can_lower(row: &OrderRow) -> bool {
    if let OrderStatus::Overshoot { owned } = row.status {
        valid_lot(row).is_some_and(|lot| owned != 0 && owned.is_multiple_of(lot))
    } else {
        false
    }
}

struct Benchmark<'a> {
    id: &'a str,
    quote: runtime::market::LiveQuote,
    current: bool,
}

impl Benchmark<'_> {
    fn target(&self, lot: u32) -> Option<u32> {
        self.current
            .then(|| self.quote.price_for_lot(lot))
            .flatten()
    }

    fn position(&self, order: &OrderRow) -> Ordering {
        (u64::from(order.platinum) * u64::from(self.quote.per_trade))
            .cmp(&(u64::from(self.quote.platinum) * u64::from(order.per_trade)))
    }
}

struct Row<'a> {
    order: &'a OrderRow,
    key: BookKey,
    name: &'a str,
    canonical_name: String,
    artwork: Option<&'a str>,
    benchmark: Option<Benchmark<'a>>,
    /// The daily-statistics price, held back once a settled live book has spoken.
    estimate: Option<u32>,
    dump_date: Option<&'a str>,
}

impl Row<'_> {
    fn matches_price(&self, choice: i32) -> bool {
        if choice == 0 {
            return true;
        }
        let position = self
            .benchmark
            .as_ref()
            .filter(|quote| quote.current)
            .map(|quote| quote.position(self.order));
        matches!(
            (choice, position),
            (1, Some(Ordering::Greater))
                | (2, Some(Ordering::Equal))
                | (3, Some(Ordering::Less))
                | (4, None)
        )
    }

    fn benchmark_display(
        &self,
        buy: bool,
        lot: Option<u32>,
    ) -> (Option<u32>, String, String, String, &str) {
        let row = self.order;
        let benchmark_kind = if buy { "highest buy" } else { "lowest sell" };
        let target = lot.and_then(|lot| self.benchmark.as_ref()?.target(lot));
        let match_label = if let Some(target) = target {
            let suffix = if lot == Some(1) { "" } else { " per lot" };
            format!(
                "Match {benchmark_kind}, {} → {target} Platinum{suffix}",
                row.platinum
            )
        } else {
            format!("Match {benchmark_kind} unavailable")
        };
        let (market_price, market_lot, id) = self.benchmark.as_ref().map_or_else(
            || match self.estimate {
                Some(price) => (format!("~{price}p"), "Estimate".to_owned(), ""),
                None => ("—".to_owned(), "".to_owned(), ""),
            },
            |benchmark| {
                let price = price_per_unit(benchmark.quote.platinum, benchmark.quote.per_trade);
                let mut terms = lot_terms(benchmark.quote.platinum, benchmark.quote.per_trade);
                if !benchmark.current {
                    if !terms.is_empty() {
                        terms.push_str(" · ");
                    }
                    terms.push_str("Stale");
                }
                (price, terms, benchmark.id)
            },
        );
        (target, match_label, market_price, market_lot, id)
    }

    fn card(
        &self,
        busy: bool,
        affected_id: &str,
        feedback: &str,
        art: &impl Fn(&str) -> Option<slint::Image>,
    ) -> MarketOrderCard {
        let row = self.order;
        let buy = row.side == OrderSide::Buy;
        let side = if buy { "Buy" } else { "Sell" };
        let variant = [
            row.rank.map(|rank| format!("Rank {rank}")),
            row.subtype.clone(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let lot = valid_lot(row);
        let (target, match_label, market_price, market_lot, id) = self.benchmark_display(buy, lot);
        let artwork_url = self.artwork.map_or_else(String::new, artwork_url);
        let image = art(&artwork_url);
        let shortage = !buy
            && matches!(
                row.status,
                OrderStatus::Missing | OrderStatus::Overshoot { .. }
            );
        let owned = row.display_owned.map_or_else(
            || "No ownership data".to_owned(),
            |owned| {
                if row.owned_saved {
                    format!("{owned} owned (saved)")
                } else {
                    format!("{owned} owned")
                }
            },
        );
        let shortage_detail = if shortage {
            " · verified shortage"
        } else {
            ""
        };
        let visibility = if row.visible { "visible" } else { "hidden" };
        let own_terms = lot.map_or_else(
            || "invalid lot terms".to_owned(),
            |lot| format!("{}p per {lot}", row.platinum),
        );
        MarketOrderCard {
            id: row.order_id.clone().into(),
            name: self.name.into(),
            detail: format!(
                "{side} · {own_terms} · {} units · {visibility} · {owned}{shortage_detail}",
                row.quantity
            )
            .into(),
            variant: variant.into(),
            item_id: self.key.item_id.clone().into(),
            key_rank: self.key.rank.map_or(-1, |rank| rank as i32),
            key_subtype: self.key.subtype.as_deref().unwrap_or("").into(),
            key_lot: self.key.per_trade.map_or(-1, |size| size as i32),
            buy,
            visible: row.visible,
            quantity: row.quantity as i32,
            lot: lot.unwrap_or_default() as i32,
            owned: owned.into(),
            platinum: row.platinum as i32,
            unit_price: lot
                .map_or_else(|| "—".to_owned(), |lot| price_per_unit(row.platinum, lot))
                .into(),
            lot_price: lot
                .map_or_else(
                    || "Invalid lot terms".to_owned(),
                    |lot| lot_terms(row.platinum, lot),
                )
                .into(),
            image_url: artwork_url.into(),
            has_image: image.is_some(),
            image: image.unwrap_or_default(),
            market_price: market_price.into(),
            market_lot: market_lot.into(),
            market_estimate: match (&self.benchmark, self.estimate) {
                (None, Some(_)) => crate::selling::estimate_note(self.dump_date),
                _ => String::new(),
            }
            .into(),
            match_label: match_label.into(),
            target_price: target.unwrap_or(0) as i32,
            benchmark_id: id.into(),
            can_match: row.comparison_supported
                && !busy
                && target.is_some_and(|target| target != row.platinum),
            can_compare: can_compare(row),
            can_edit: !buy && lot.is_some(),
            can_add: lot.is_some() && row.can_add_lot && !busy,
            add_hint: if buy || (lot.is_some() && row.can_add_lot && !busy) {
                ""
            } else if busy {
                "+1: update in progress"
            } else if lot.is_none() {
                "+1: invalid lot terms"
            } else if row.owned.is_none() {
                "+1: refresh inventory/orders"
            } else {
                "+1: check stock/limit"
            }
            .into(),
            can_sold: !buy && lot.is_some() && !busy,
            sale_queued: false,
            shortage,
            pending: busy && affected_id == row.order_id,
            feedback: if affected_id == row.order_id {
                feedback.into()
            } else {
                "".into()
            },
        }
    }
}

fn price_per_unit(platinum: u32, lot: u32) -> String {
    if platinum.is_multiple_of(lot) {
        format!("{}p", platinum / lot)
    } else {
        let approx = if (u64::from(platinum) * 100).is_multiple_of(u64::from(lot)) {
            ""
        } else {
            "≈"
        };
        format!("{approx}{:.2}p", f64::from(platinum) / f64::from(lot))
    }
}

fn lot_terms(platinum: u32, lot: u32) -> String {
    if lot > 1 {
        format!("{platinum}p / {lot}")
    } else {
        String::new()
    }
}

pub(crate) struct View {
    pub orders: Vec<MarketOrderCard>,
    pub books: Vec<BookKey>,
    pub total: usize,
    pub price_scope: bool,
    pub selected_page: Option<usize>,
    pub sell_value: u64,
    pub buy_value: u64,
    pub sell_value_incomplete: bool,
    pub buy_value_incomplete: bool,
    pub visibility: String,
    pub incomplete: bool,
}

pub(crate) fn project(
    ui: &MainWindow,
    slices: &Slices,
    affected: (&str, &str),
    busy: bool,
    art: impl Fn(&str) -> Option<slint::Image>,
) -> View {
    let own: HashSet<_> = slices
        .market
        .orders
        .iter()
        .map(|order| order.order_id.as_str())
        .collect();
    let own_ids_known = !own.contains("");
    let dump_date = slices.selling.estimates.dump_date();
    let books: BTreeMap<_, _> = slices
        .selling
        .public_books
        .iter()
        .map(|row| (&row.key, row))
        .collect();
    let search = ui.get_market_order_search().trim().to_lowercase();
    let side = ui.get_market_order_side();
    let category = ui.get_market_order_category();
    let visibility = ui.get_market_order_visibility();
    let price = ui.get_market_order_position();
    let shortage_only = ui.get_market_order_shortage();
    let orders = slices
        .market
        .orders
        .iter()
        .filter_map(|order| {
            project_order(
                order,
                slices,
                &books,
                &own,
                own_ids_known,
                dump_date,
                (&search, side, category, shortage_only),
            )
        })
        .collect::<Vec<_>>();

    let matches_visibility =
        |row: &&Row<'_>| visibility == 0 || (visibility == 1) == row.order.visible;
    let candidate_count = orders.len();
    let price_scope = price != 0 && candidate_count > MAX_VISIBLE;
    let candidate_page = (ui.get_market_order_page().max(0) as usize)
        .min(candidate_count.saturating_sub(1) / ORDER_PAGE_SIZE);
    let mut candidates: Vec<_> = orders.iter().collect();
    if price_scope {
        candidates.sort_by(|a, b| {
            a.name
                .cmp(b.name)
                .then(a.order.order_id.cmp(&b.order.order_id))
        });
        let start = candidate_page * ORDER_PAGE_SIZE;
        candidates = candidates
            .into_iter()
            .skip(start)
            .take(ORDER_PAGE_SIZE)
            .collect();
    }
    let position_matches = |row: &&Row<'_>| row.matches_price(price);
    let shown_before_visibility = candidates.iter().copied().filter(position_matches);
    let (shown_count, visible_count) = shown_before_visibility
        .clone()
        .fold((0, 0), |(total, visible), row| {
            (total + 1, visible + usize::from(row.order.visible))
        });
    let mut matched: Vec<_> = candidates
        .iter()
        .copied()
        .filter(matches_visibility)
        .filter(position_matches)
        .collect();
    matched.sort_by(|a, b| {
        compare(
            a,
            b,
            ui.get_market_order_sort(),
            ui.get_market_order_descending(),
        )
    });
    let mut values = [0u64; 2];
    let mut incomplete_values = [false; 2];
    for row in &matched {
        let order = row.order;
        let side = usize::from(order.side == OrderSide::Buy);
        if let Some(lot) = valid_lot(order) {
            let value = u64::from(order.platinum) * u64::from(order.quantity / lot);
            values[side] = values[side].saturating_add(value);
        } else {
            incomplete_values[side] = true;
        }
    }
    let count = matched.len();
    let selected_page = matched
        .iter()
        .position(|row| row.order.order_id == ui.get_market_selected_order().as_str())
        .map(|index| index / ORDER_PAGE_SIZE);
    let page = if price_scope {
        0
    } else {
        (ui.get_market_order_page().max(0) as usize).min(count.saturating_sub(1) / ORDER_PAGE_SIZE)
    };
    let visible_rows = matched
        .iter()
        .skip(page * ORDER_PAGE_SIZE)
        .take(ORDER_PAGE_SIZE);
    let (keys, incomplete) = quote_keys(&candidates, &matched, page, &books, price, visibility);
    let cards = visible_rows
        .map(|row| row.card(busy, affected.0, affected.1, &art))
        .collect();
    View {
        orders: cards,
        books: keys,
        total: if price_scope { candidate_count } else { count },
        price_scope,
        selected_page,
        sell_value: values[0],
        buy_value: values[1],
        sell_value_incomplete: incomplete_values[0],
        buy_value_incomplete: incomplete_values[1],
        visibility: format!("{visible_count}/{shown_count}"),
        incomplete,
    }
}

pub(crate) fn publish_summary(ui: &MainWindow, slices: &Slices, projection: &View, now: u64) {
    let page_size = ORDER_PAGE_SIZE;
    let page_count = projection.total.div_ceil(page_size).max(1);
    let page = ui.get_market_order_page().clamp(0, page_count as i32 - 1);
    ui.set_market_order_page(page);
    ui.set_market_order_page_count(page_count as i32);
    ui.set_market_order_page_label(
        crate::view::page_range(
            projection.total,
            page as usize,
            page_size,
            if projection.price_scope {
                "order in comparison scope"
            } else {
                "order"
            },
            if projection.price_scope {
                "orders in comparison scope"
            } else {
                "orders"
            },
        )
        .into(),
    );
    let known_value = |value, incomplete| {
        if incomplete {
            format!("{value}p known")
        } else {
            format!("{value}p")
        }
    };
    let scope = if projection.price_scope {
        " (page)"
    } else {
        ""
    };
    let sell_value = format!(
        "{}{scope}",
        known_value(projection.sell_value, projection.sell_value_incomplete)
    );
    let buy_value = format!(
        "{}{scope}",
        known_value(projection.buy_value, projection.buy_value_incomplete)
    );
    let visibility = format!("{}{scope}", projection.visibility);
    ui.set_market_order_sell_value(sell_value.as_str().into());
    ui.set_market_order_buy_value(buy_value.as_str().into());
    ui.set_market_order_visible_count(visibility.as_str().into());
    ui.set_market_order_incomplete(projection.incomplete);
    let fetched = slices.market.fetched_at.map_or_else(
        || "not yet loaded".to_owned(),
        |time| format!("{} ago", crate::view::age(now, time)),
    );
    ui.set_market_summary(
            format!(
                "Sell value: {sell_value} listed · Buy value: {buy_value} · {} visible · {} flagged · Orders {fetched}",
                visibility,
                slices.market.flagged,
            )
            .into(),
        );
}

fn quote_keys(
    candidates: &[&Row<'_>],
    matched: &[&Row<'_>],
    page: usize,
    books: &BTreeMap<&BookKey, &runtime::mastery_prices::PublicBook>,
    price: i32,
    visibility: i32,
) -> (Vec<BookKey>, bool) {
    let matches_visibility =
        |row: &&Row<'_>| visibility == 0 || (visibility == 1) == row.order.visible;
    let visible_rows = matched
        .iter()
        .skip(page * ORDER_PAGE_SIZE)
        .take(ORDER_PAGE_SIZE);
    let needs_quote =
        |row: &&Row<'_>| can_compare(row.order) && (price != 0 || matches_visibility(row));
    let keys: Vec<_> = visible_rows
        .clone()
        .filter(|row| can_compare(row.order))
        .map(|row| &row.key)
        .chain(
            candidates
                .iter()
                .copied()
                .filter(needs_quote)
                .map(|row| &row.key),
        )
        .filter(|key| !key.item_id.is_empty())
        .fold(Vec::new(), |mut keys, key| {
            if keys.len() < MAX_VISIBLE && !keys.contains(key) {
                keys.push(key.clone());
            }
            keys
        });
    let incomplete = candidates.iter().copied().filter(needs_quote).any(|row| {
        books
            .get(&row.key)
            .is_none_or(|entry| entry.status == QuoteStatus::Loading)
    });
    (keys, incomplete)
}

fn project_order<'a>(
    order: &'a OrderRow,
    slices: &'a Slices,
    books: &BTreeMap<&BookKey, &'a runtime::mastery_prices::PublicBook>,
    own: &HashSet<&str>,
    own_ids_known: bool,
    dump_date: Option<&'a str>,
    (search, side, category, shortage_only): (&str, i32, i32, bool),
) -> Option<Row<'a>> {
    let catalog = slices.collection.overlay_data.catalog.as_deref();
    let name = order.name.as_deref().unwrap_or("Unknown item");
    let canonical_name = name.to_lowercase();
    if !canonical_name.contains(search)
        || (side != 0 && (side == 1) != (order.side == OrderSide::Sell))
        || (shortage_only
            && !matches!(
                order.status,
                OrderStatus::Missing | OrderStatus::Overshoot { .. }
            ))
    {
        return None;
    }
    let path = order
        .row_id
        .as_deref()
        .map(|row| row.split_once('#').map_or(row, |(path, _)| path))
        .or_else(|| catalog.and_then(|catalog| catalog.unique_part_path_for_reward(name)));
    let metadata = path.and_then(|path| catalog.and_then(|catalog| catalog.resolve(path)));
    let category_index = if order
        .listing_slug
        .as_deref()
        .is_some_and(|slug| slug.ends_with("_set"))
    {
        6
    } else {
        match order
            .category
            .or_else(|| metadata.and_then(|record| record.category()))
        {
            Some(Category::PrimePart | Category::Blueprint) => 1,
            Some(Category::Relic) => 2,
            Some(Category::Mod) => 3,
            Some(Category::Arcane) => 4,
            _ if order.subtype.is_some() && canonical_name.ends_with(" relic") => 2,
            _ => 5,
        }
    };
    if category != 0 && category != category_index {
        return None;
    }
    let artwork = (category_index == 6)
        .then(|| catalog.and_then(|catalog| set_artwork(order, slices, catalog)))
        .flatten()
        .or(order.image_name.as_deref())
        .or_else(|| path.and_then(|path| catalog.and_then(|catalog| catalog.artwork_name(path))));
    let key = order.book_key();
    let benchmark = books
        .get(&key)
        .filter(|_| can_compare(order) && own_ids_known)
        .and_then(|entry| {
            let book = entry.book.as_deref()?;
            let (id, quote) =
                book.competitor(order.side == OrderSide::Sell, |id| own.contains(id))?;
            Some(Benchmark {
                id,
                quote,
                current: entry.status == QuoteStatus::Available,
            })
        });
    let settled = books.get(&key).is_some_and(|entry| {
        matches!(
            entry.status,
            QuoteStatus::Available | QuoteStatus::NoSellers
        )
    });
    let estimate = if benchmark.is_none() && !settled && !key.item_id.is_empty() {
        order_estimate(slices, order)
    } else {
        None
    };
    Some(Row {
        order,
        key,
        name,
        canonical_name,
        artwork,
        benchmark,
        estimate,
        dump_date,
    })
}

/// Resolve a set's finished item without relying on the user's inventory.
fn set_artwork<'a>(
    order: &OrderRow,
    slices: &'a Slices,
    catalog: &'a warframe_acquisition::CatalogIndex,
) -> Option<&'a str> {
    if let Some(artwork) = slices.selling.rows.iter().find_map(|row| {
        (row.listing_id == order.item_id && !order.item_id.is_empty())
            .then(|| catalog.artwork_name(row.item.catalog_path()))
            .flatten()
    }) {
        return Some(artwork);
    }
    let name = order.name.as_deref()?.strip_suffix(" Set")?;
    let mut matches = catalog
        .classified_items()
        .filter(|(_, item)| item.masterable() && item.name() == name);
    let (path, _) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    catalog.artwork_name(path)
}

/// The daily estimate for an order's item, only when no other item shares its name and variant.
fn order_estimate(slices: &Slices, order: &OrderRow) -> Option<u32> {
    let name = order.name.as_deref()?;
    let fits = |option: &&runtime::market::MarketItemOption| {
        option.name == name
            && order.rank.map_or(option.max_rank.is_none(), |rank| {
                option.max_rank.is_some_and(|max| rank <= max)
            })
            && order
                .subtype
                .as_deref()
                .map_or(option.subtypes.is_empty(), |subtype| {
                    option.subtypes.iter().any(|s| s == subtype)
                })
    };
    let mut matches = slices.market.item_options.iter().filter(fits);
    let only = matches
        .next()
        .filter(|option| option.item_id == order.item_id);
    if only.is_none() || matches.next().is_some() {
        return None;
    }
    slices
        .selling
        .estimates
        .price(name, order.subtype.as_deref(), order.rank)
}

fn compare(a: &Row<'_>, b: &Row<'_>, sort: i32, descending: bool) -> Ordering {
    let unit = |row: &Row<'_>| {
        valid_lot(row.order).map(|lot| f64::from(row.order.platinum) / f64::from(lot))
    };
    let quote = |row: &Row<'_>| {
        row.benchmark
            .as_ref()
            .filter(|quote| quote.current)
            .map(|benchmark| {
                f64::from(benchmark.quote.platinum) / f64::from(benchmark.quote.per_trade)
            })
    };
    let directed = |ordering: Ordering| {
        if descending {
            ordering.reverse()
        } else {
            ordering
        }
    };
    let optional = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => directed(a.total_cmp(&b)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    (match sort {
        1 => optional(unit(a), unit(b)),
        2 => optional(quote(a), quote(b)),
        3 => optional(
            quote(a).zip(unit(a)).map(|(quote, unit)| unit - quote),
            quote(b).zip(unit(b)).map(|(quote, unit)| unit - quote),
        ),
        4 => directed(a.order.quantity.cmp(&b.order.quantity)),
        5 => match (a.order.updated_at, b.order.updated_at) {
            (Some(a), Some(b)) => directed(a.cmp(&b)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        },
        _ => directed(a.canonical_name.cmp(&b.canonical_name)),
    })
    .then_with(|| a.canonical_name.cmp(&b.canonical_name))
    .then_with(|| a.order.order_id.cmp(&b.order.order_id))
}

pub(crate) fn publish(ui: &MainWindow, cards: Vec<MarketOrderCard>) {
    let current = ui.get_market_orders();
    if current.row_count() == cards.len()
        && current
            .iter()
            .zip(&cards)
            .all(|(old, card)| old.id == card.id)
    {
        for (index, card) in cards.into_iter().enumerate() {
            if current.row_data(index).as_ref() != Some(&card) {
                current.set_row_data(index, card);
            }
        }
    } else {
        ui.set_market_orders(ModelRc::new(VecModel::from(cards)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_art_uses_the_unique_finished_item_without_inventory() {
        use std::sync::Arc;
        let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[
            {"uniqueName":"/Lotus/Weapons/Stropha","name":"Stropha","type":"Melee","category":"Melee","masterable":true,"imageName":"stropha.png"},
            {"uniqueName":"/Lotus/Powersuits/RhinoPrime","name":"Rhino Prime","type":"Warframe","category":"Warframes","masterable":true,"imageName":"rhino.png"},
            {"uniqueName":"/Lotus/Weapons/AmbiguousA","name":"Ambiguous","type":"Melee","category":"Melee","masterable":true,"imageName":"a.png"},
            {"uniqueName":"/Lotus/Weapons/AmbiguousB","name":"Ambiguous","type":"Melee","category":"Melee","masterable":true,"imageName":"b.png"}
        ]"#).unwrap();
        let mut slices = Slices::default();
        Arc::make_mut(&mut slices.collection).overlay_data.catalog = Some(Arc::new(catalog));
        let project = |name: &str, slug: &str, image: Option<&str>| {
            let order = OrderRow {
                name: Some(name.into()),
                listing_slug: Some(slug.into()),
                image_name: image.map(str::to_owned),
                ..Default::default()
            };
            project_order(
                &order,
                &slices,
                &BTreeMap::new(),
                &HashSet::new(),
                false,
                None,
                ("", 0, 0, false),
            )
            .unwrap()
            .artwork
            .map(str::to_owned)
        };
        assert_eq!(
            project("Stropha Set", "stropha_set", Some("part.png")),
            Some("stropha.png".into())
        );
        assert_eq!(
            project("Rhino Prime Set", "rhino_prime_set", None),
            Some("rhino.png".into())
        );
        assert_eq!(
            project("Ambiguous Set", "ambiguous_set", Some("fallback.png")),
            Some("fallback.png".into())
        );
        assert_eq!(
            project("Stropha", "stropha", Some("original.png")),
            Some("original.png".into())
        );
    }

    #[test]
    fn benchmark_only_matches_current_exact_lot_prices() {
        let mut benchmark = Benchmark {
            id: "competitor",
            quote: runtime::market::LiveQuote {
                platinum: 7,
                per_trade: 3,
                stock: 6,
            },
            current: true,
        };
        assert_eq!(benchmark.target(6), Some(14));
        assert_eq!(benchmark.target(1), None);
        benchmark.current = false;
        assert_eq!(benchmark.target(6), None);
        benchmark.current = true;
        benchmark.quote.per_trade = 0;
        assert_eq!(benchmark.target(1), None);
    }

    #[test]
    fn buy_card_reports_verified_or_unknown_stock_without_sell_actions() {
        for (owned, saved, expected) in [
            (Some(3), false, "3 owned"),
            (Some(3), true, "3 owned (saved)"),
            (Some(0), false, "0 owned"),
            (None, false, "No ownership data"),
        ] {
            let order = OrderRow {
                side: OrderSide::Buy,
                owned,
                display_owned: owned,
                owned_saved: saved,
                quantity: 1,
                per_trade: 1,
                ..Default::default()
            };
            let row = Row {
                order: &order,
                key: order.book_key(),
                name: "Fixture",
                canonical_name: "fixture".into(),
                artwork: None,
                benchmark: None,
                estimate: None,
                dump_date: None,
            };
            let card = row.card(false, "", "", &|_| None);
            assert_eq!(card.owned, expected);
            assert!(card.detail.contains(expected));
            assert!(!card.shortage && !card.can_edit && !card.can_add && !card.can_sold);
        }
    }
}
