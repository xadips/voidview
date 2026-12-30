use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use runtime::market::OrderSide;
use slint::Image;

pub(crate) mod evidence;
pub(crate) mod inventory;
use inventory::{Entry, Filters, Source, Stock};

use crate::{MainWindow, SellingCard};
use runtime::selling::{Listings, SellingRow, SellingSlice, SetEvidence};
use slint::{Model, ModelRc, VecModel};

pub(crate) fn init(ui: &MainWindow) {
    let labels: Vec<slint::SharedString> = runtime::collection::MIN_PRICE_STEPS
        .iter()
        .map(|price| {
            if *price == 0 {
                "Any price".into()
            } else {
                format!("At least {price}p").into()
            }
        })
        .collect();
    let short_labels: Vec<slint::SharedString> = runtime::collection::MIN_PRICE_STEPS
        .iter()
        .map(|price| {
            if *price == 0 {
                "".into()
            } else {
                format!("Min {price}p").into()
            }
        })
        .collect();
    let values = runtime::collection::MIN_PRICE_STEPS
        .iter()
        .map(|price| *price as i32)
        .collect::<Vec<_>>();
    ui.set_selling_price_values(ModelRc::from(Rc::new(VecModel::from(values))));
    ui.set_selling_price_labels(ModelRc::from(Rc::new(VecModel::from(labels))));
    ui.set_selling_price_short_labels(ModelRc::from(Rc::new(VecModel::from(short_labels))));

    let art =
        slint::Image::load_from_svg_data(include_bytes!("../../overlay/assets/platinum.svg")).ok();
    ui.set_selling_currency_art_available(art.is_some());
    ui.set_selling_currency_art(art.unwrap_or_default());
}

/// A public market link built only from the slug vocabulary accepted by Market Buy.
pub(crate) fn market_url(slug: Option<&str>) -> Option<String> {
    let slug = slug?;
    if slug.is_empty()
        || !slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return None;
    }
    Some(format!("https://warframe.market/items/{slug}"))
}

const PAGE_SIZE: usize = 48;
pub(crate) fn update_status(ui: &MainWindow, slice: &SellingSlice, now: u64, updating: bool) {
    let available = slice.inventory_verified || slice.inventory_saved_at.is_some();
    let catalogue = match (slice.listings, slice.has_listings) {
        (Listings::NotRequested | Listings::Loading, _) => "Public item data loading…",
        (Listings::Unavailable, true) => "Public item refresh failed. Using previous data.",
        (Listings::Unavailable, false) => "Public item data unavailable.",
        (Listings::Available, _) => "",
    };
    let inventory = match (updating, slice.inventory_saved_at) {
        (true, Some(at)) => format!(
            "Snapshot from {} ago · Updating inventory…",
            crate::view::age(now, at)
        ),
        (true, None) => "Updating inventory…".into(),
        (false, Some(at)) => format!(
            "Saved inventory · captured {} ago",
            crate::view::age(now, at)
        ),
        (false, None) if available => String::new(),
        (false, None) => "Inventory unavailable. Full access is required for a live read.".into(),
    };
    let status = [inventory.as_str(), catalogue]
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    ui.set_selling_status(status.into());
    ui.set_selling_catalogue_ready(slice.listings == Listings::Available);
    ui.set_selling_can_refresh_catalogue(slice.listings != Listings::Loading);
    let (set_status, retry) = match &slice.set_progress {
        None => ("Public set data not requested.".to_owned(), false),
        Some(progress) if !progress.catalogue_available => (
            "Public set data waiting for the item catalogue.".to_owned(),
            false,
        ),
        Some(progress) if progress.failed > 0 || progress.paused => (
            format!(
                "Public set data: {} of {} checked; {} unavailable.",
                progress.checked, progress.total, progress.failed
            ),
            true,
        ),
        Some(progress) if progress.checked < progress.total => (
            format!(
                "Public set data loading: {} of {} checked.",
                progress.checked, progress.total
            ),
            false,
        ),
        Some(progress) => (
            format!("Public set data ready: {} checked.", progress.total),
            false,
        ),
    };
    ui.set_selling_set_status(set_status.into());
    ui.set_selling_can_retry_sets(retry);
}

pub(crate) struct PageData {
    pub unknown_stock: bool,
}

pub(crate) fn update(
    ui: &MainWindow,
    inputs: inventory::Inputs<'_>,
    filters: Filters,
    page: &mut usize,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    updating: bool,
) -> PageData {
    let available = inputs.slice.inventory_verified || inputs.slice.inventory_saved_at.is_some();
    let stock_evidence_missing = filters.stock != 0
        && (!inputs.slice.inventory_verified
            || inputs.market.link != runtime::market::LinkState::Linked
            || inputs.market.fetched_at.is_none());
    let dump_date = inputs.slice.estimates.dump_date().map(str::to_owned);
    let has_listings = inputs.slice.has_listings;
    let catalogue_loading = matches!(
        inputs.slice.listings,
        Listings::NotRequested | Listings::Loading
    );
    let (entries, estimated, unknown_stock) = inventory::build(inputs, filters);
    let partial_stock = stock_evidence_missing || unknown_stock;
    let stock_unverified = partial_stock && entries.is_empty();
    let coverage = if estimated == 0 {
        String::new()
    } else {
        format!(
            "{estimated} of {} prices are daily estimates. Open an item for its live price.",
            entries.len()
        )
    };
    ui.set_selling_coverage(coverage.into());
    let catalogue_missing = available && !has_listings && entries.is_empty();
    ui.set_selling_totals(if catalogue_missing && catalogue_loading {
        "Loading items…".into()
    } else if catalogue_missing {
        "Totals unavailable · Refresh item list".into()
    } else if !available && updating {
        "Loading inventory…".into()
    } else if stock_unverified {
        "Stock totals unavailable".into()
    } else if !available {
        "Inventory count unavailable".into()
    } else {
        let totals = totals(&entries, filters.category == 6);
        if partial_stock {
            format!("Verified stock only · {totals}").into()
        } else {
            totals.into()
        }
    });
    let pages = entries.len().div_ceil(PAGE_SIZE).max(1);
    *page = (*page).clamp(1, pages);
    let start = (*page - 1) * PAGE_SIZE;
    let visible = &entries[start..entries.len().min(start + PAGE_SIZE)];
    let current = ui.get_selling_rows();
    let portraits: HashMap<_, _> = current
        .iter()
        .filter(|row| row.portrait.size().width > 0)
        .map(|row| (row.portrait_url, row.portrait))
        .collect();
    let mut cards: Vec<_> = visible
        .iter()
        .map(|entry| inventory_card(entry, &portraits, catalog, dump_date.as_deref()))
        .collect();
    let keep_rows = current.row_count() == cards.len()
        && current
            .iter()
            .zip(&cards)
            .all(|(old, new)| old.id == new.id);
    if keep_rows {
        for (index, card) in cards.drain(..).enumerate() {
            if current.row_data(index).is_some_and(|old| old != card) {
                current.set_row_data(index, card);
            }
        }
    } else {
        let focused = ui.get_selling_focused_card();
        let action = ui.get_selling_focused_action();
        let restore = if focused.is_empty()
            || action == 0
            || ui.get_market_show_orders()
            || ui.get_market_account_open()
            || ui.get_public_listings_open()
        {
            None
        } else {
            let previous = current
                .iter()
                .position(|row| row.id == focused)
                .unwrap_or(0);
            let same = cards.iter().find(|row| row.id == focused);
            let target = same.or_else(|| cards.get(previous.min(cards.len().saturating_sub(1))));
            Some((
                target.map_or_else(Default::default, |row| row.id.clone()),
                if same.is_some() { action } else { 3 },
            ))
        };
        ui.set_selling_rows(ModelRc::new(VecModel::from(cards)));
        if let Some((id, action)) = restore {
            ui.set_selling_focus_card(id);
            ui.set_selling_focus_action(action);
            ui.set_selling_focus_revision(ui.get_selling_focus_revision().wrapping_add(1));
        }
    }
    let kind = if filters.category == 6 {
        ("set", "sets")
    } else {
        ("item", "items")
    };
    ui.set_selling_page_label(if catalogue_missing && catalogue_loading {
        "Loading items…".into()
    } else if catalogue_missing {
        "Items unavailable".into()
    } else if !available && updating {
        "Loading inventory…".into()
    } else if !available {
        "Inventory unavailable".into()
    } else if stock_unverified {
        "Stock unverified".into()
    } else {
        crate::view::page_range(entries.len(), *page - 1, PAGE_SIZE, kind.0, kind.1).into()
    });
    ui.set_selling_can_previous(*page > 1);
    ui.set_selling_can_next(*page < pages);
    PageData { unknown_stock }
}

fn totals(entries: &[Entry<'_>], sets: bool) -> String {
    if sets {
        return set_totals(entries);
    }
    let mut seen = HashSet::new();
    let mut units = 0_u64;
    let mut plat = 0_u64;
    let mut plat_covered = 0_u64;
    let mut ducats = 0_u64;
    let mut ducat_covered = 0_u64;
    for entry in entries {
        let row = &entry.row;
        if !seen.insert(row.item.id.as_str()) {
            continue;
        }
        let count = u64::from(row.item.quantity);
        units = units.saturating_add(count);
        if let Some(price) = row.item.platinum {
            plat = plat.saturating_add(u64::from(price) * count);
            plat_covered = plat_covered.saturating_add(count);
        }
        if let Some(ducat) = inventory::redeemable_ducats(&row.item) {
            ducats = ducats.saturating_add(u64::from(ducat) * count);
            ducat_covered = ducat_covered.saturating_add(count);
        }
    }
    let value = |total, covered, symbol| {
        if covered == 0 && units > 0 {
            format!("—{symbol}")
        } else if covered < units {
            format!("{total}{symbol} ({covered}/{units} priced)")
        } else {
            format!("{total}{symbol}")
        }
    };
    format!(
        "{} variants · Est. Platinum {} · Redeemable Ducats {}",
        entries.len(),
        value(plat, plat_covered, "p"),
        value(ducats, ducat_covered, "")
    )
}

fn set_totals(entries: &[Entry<'_>]) -> String {
    let mut complete: Vec<_> = entries
        .iter()
        .map(|entry| &entry.row)
        .filter(|row| matches!(row.set, SetEvidence::Complete(_)))
        .collect();
    let mut held = BTreeMap::<(&str, Option<&str>), u32>::new();
    for row in &complete {
        for component in row.set_components.iter() {
            held.entry((component.item_id.as_str(), component.subtype.as_deref()))
                .and_modify(|quantity| *quantity = (*quantity).min(component.owned))
                .or_insert(component.owned);
        }
    }
    complete.sort_by(|a, b| {
        b.item
            .platinum
            .cmp(&a.item.platinum)
            .then(a.item.id.cmp(&b.item.id))
    });
    let mut value = 0_u64;
    let mut copies = 0_u64;
    let mut unpriced_copies = 0_u64;
    for row in complete {
        let SetEvidence::Complete(mut count) = row.set else {
            continue;
        };
        if row.set_components.is_empty() {
            continue;
        }
        for component in row.set_components.iter() {
            count = count.min(
                held[&(component.item_id.as_str(), component.subtype.as_deref())]
                    / component.units_per_set,
            );
        }
        for component in row.set_components.iter() {
            *held
                .get_mut(&(component.item_id.as_str(), component.subtype.as_deref()))
                .unwrap() -= count * component.units_per_set;
        }
        copies += u64::from(count);
        if let Some(price) = row.item.platinum {
            value = value.saturating_add(u64::from(count) * u64::from(price));
        } else {
            unpriced_copies += u64::from(count);
        }
    }
    let estimate = if copies == 0 || copies == unpriced_copies {
        "—".to_owned()
    } else if unpriced_copies > 0 {
        format!("{value}p ({}/{copies} priced)", copies - unpriced_copies)
    } else {
        format!("{value}p")
    };
    format!(
        "{} sets · Est. complete-set value {estimate} · Shared parts counted once",
        entries.len()
    )
}

pub(crate) fn stock_text(stock: Stock) -> (String, i32, String) {
    let (summary, tone) = match stock.remainder() {
        Some(remainder) if remainder < 0 => (format!("{} overlisted", remainder.unsigned_abs()), 2),
        Some(remainder) => (format!("{remainder} to list"), i32::from(remainder > 0)),
        None => match stock.minimum_shortage().filter(|n| *n > 0) {
            Some(shortage) => (format!("≥{shortage} overlisted"), 2),
            None => ("Stock unknown".to_owned(), 0),
        },
    };
    let value = |n: Option<u64>| n.map_or_else(|| "unknown".into(), |n| n.to_string());
    let mut detail = format!(
        "Unequipped: {} · Sell orders incl. hidden: {} · Set commitments: {} · Reserved: {}",
        value(stock.eligible.map(u64::from)),
        value(stock.commitments),
        value(stock.set_commitments),
        value(stock.reserved.map(u64::from))
    );
    if let Some(preview) = stock.reserve_preview.filter(|n| Some(*n) != stock.reserved) {
        detail.push_str(&format!(" · Reserve preview: {preview}"));
    }
    if let Some(shortage) = stock.actual_shortage()
        && let Some(n) = stock.remainder().filter(|n| *n < 0)
        && n.unsigned_abs() > shortage
    {
        detail.push_str(&format!(
            " · Holdings shortfall: {shortage} · Reserve shortfall: {}",
            n.unsigned_abs() - shortage
        ));
    }
    (summary, tone, detail)
}

fn portrait(
    item: &runtime::collection::CollectionRow,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> (slint::SharedString, slint::SharedString) {
    // Prime parts and set components have no top-level entry; only the catalogue's component art.
    let url = item
        .image_url()
        .or_else(|| {
            catalog
                .and_then(|catalog| catalog.artwork_name(item.catalog_path()))
                .map(runtime::collection::artwork_url)
        })
        .unwrap_or_default();
    let fallback = if item.category == Some(runtime::collection::Category::Blueprint) {
        "BP"
    } else {
        "◇"
    };
    (url.into(), fallback.into())
}

fn inventory_card(
    entry: &Entry<'_>,
    portraits: &HashMap<slint::SharedString, Image>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    dump_date: Option<&str>,
) -> SellingCard {
    let row = &entry.row;
    let mut card = selling_card(row);
    card.id = row.item.id.clone().into();
    card.equipment_applicable = matches!(
        row.item.category,
        Some(runtime::collection::Category::Mod | runtime::collection::Category::Arcane)
    );
    card.variant = [
        row.listing_rank.map(|rank| format!("Rank {rank}")),
        row.listing_subtype.as_ref().map(|variant| {
            let mut letters = variant.chars();
            letters.next().map_or_else(String::new, |first| {
                first.to_uppercase().collect::<String>() + letters.as_str()
            })
        }),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
    .into();
    (card.portrait_url, card.portrait_fallback) = portrait(&row.item, catalog);
    card.portrait = portraits
        .get(&card.portrait_url)
        .cloned()
        .unwrap_or_default();
    card.ducats = row
        .item
        .ducats
        .filter(|n| *n > 0)
        .map(|n| n.to_string())
        .unwrap_or_default()
        .into();
    card.favorite = entry.favorite;
    card.favorite_key = inventory::favorite_key(row).into();
    let component = matches!(
        row.item.category,
        Some(runtime::collection::Category::PrimePart)
    );
    card.vault = match entry.evidence.vault {
        Some(true) => "Vaulted",
        Some(false) => "Unvaulted",
        None if component => "Vault status unknown",
        None => "",
    }
    .into();
    card.parent = match entry.evidence.parent {
        Some(true) => "Resulting item owned or mastered",
        Some(false) => "Resulting item unowned and unmastered",
        None if component => "Resulting item ownership or mastery unknown",
        None => "",
    }
    .into();
    if make_sculpture_card(row, &mut card) {
        return card;
    }
    let (stock, tone, breakdown) = stock_text(entry.stock);
    card.stock = if row.set == SetEvidence::None {
        stock
    } else {
        match row.set {
            SetEvidence::Complete(1) => "1 complete set".into(),
            SetEvidence::Complete(n) => format!("{n} complete sets"),
            SetEvidence::Incomplete => "Missing components".into(),
            _ => "Set count unknown".into(),
        }
    }
    .into();
    card.stock_tone = tone;
    card.breakdown = if row.set == SetEvidence::None {
        breakdown.into()
    } else {
        "".into()
    };
    set_card_quotes(entry, &mut card, dump_date);
    set_card_orders(entry, &mut card);
    card
}

fn set_card_orders(entry: &Entry<'_>, card: &mut SellingCard) {
    let orders = &entry.orders;
    if !orders.is_empty() {
        card.order_name = orders[0]
            .name
            .as_deref()
            .unwrap_or(card.name.as_str())
            .into();
        if orders.len() == 1 {
            card.order_id = orders[0].order_id.clone().into();
        }
        card.order_summary = if orders.len() > 1 {
            format!("{} orders ›", orders.len()).into()
        } else {
            let order = orders[0];
            let side = if order.side == OrderSide::Sell {
                "Sell"
            } else {
                "Buy"
            };
            let visibility = if order.visible { "" } else { "Hidden " };
            let price = if order.per_trade == 1 {
                format!("{}p", order.platinum)
            } else {
                format!("{}p/{}", order.platinum, order.per_trade)
            };
            format!(
                "{visibility}{side} {} {} {price} ›",
                order.quantity,
                if order.per_trade == 1 { "×" } else { "·" }
            )
            .into()
        };
        card.order_summary_hint = format!(
            "{} order{}. {}. Open My orders for matching listings.",
            orders.len(),
            if orders.len() == 1 { "" } else { "s" },
            if orders.iter().all(|order| order.visible) {
                "Visible"
            } else if orders.iter().all(|order| !order.visible) {
                "Hidden"
            } else {
                "Visibility varies"
            }
        )
        .into();
    }
}

fn set_card_quotes(entry: &Entry<'_>, card: &mut SellingCard, dump_date: Option<&str>) {
    let price = |buy| {
        entry
            .best(buy)
            .map_or_else(String::new, |((plat, lot), source)| {
                let per = f64::from(plat) / f64::from(lot);
                let amount = if per.fract() == 0.0 {
                    format!("{per:.0}")
                } else {
                    format!("{per:.2}")
                };
                match source {
                    Source::Live => format!("{amount}p"),
                    Source::Stale => format!("{amount}p old"),
                    Source::Estimate => format!("~{amount}p"),
                }
            })
    };
    card.best_sell = price(false).into();
    card.best_buy = price(true).into();
    card.best_sell_note = match entry.best(false) {
        Some((_, Source::Estimate)) => estimate_note(dump_date).into(),
        _ => "".into(),
    };
}

/// Expose a sculpture's public page without guessing its socketed stars or tradable stock.
fn make_sculpture_card(row: &SellingRow, card: &mut SellingCard) -> bool {
    if !row.listing_id.is_empty() {
        return false;
    }
    let Some(url) = market_url(row.listing_slug.as_deref()) else {
        return false;
    };
    card.external_url = url.into();
    card.variant = "Star counts unknown".into();
    card.accessible_detail = format!(
        "{}, {}. Star counts unknown.",
        row.item.name, card.count_label
    )
    .into();
    card.stock = "".into();
    card.breakdown = "".into();
    card.price = "".into();
    true
}

pub(crate) fn estimate_note(dump_date: Option<&str>) -> String {
    match dump_date {
        Some(date) => format!(
            "Estimate from warframe.market daily statistics, {date}. Open the listings for the live price"
        ),
        None => {
            "Estimate from warframe.market daily statistics. Open the listings for the live price"
                .to_owned()
        }
    }
}

fn selling_card(row: &SellingRow) -> SellingCard {
    let rank = row
        .listing_rank
        .map_or_else(|| "—".to_owned(), |n| n.to_string());
    let price = row
        .item
        .platinum
        .map_or_else(|| "—".to_owned(), |n| n.to_string());
    let ownership = if row.set == SetEvidence::None {
        row.item.equipped.map_or_else(
            || "Equipped unknown".to_owned(),
            |n| format!("{n} equipped"),
        )
    } else {
        "Equipment not tracked".to_owned()
    };
    let (count, count_label, set_label, explanation) = match row.set {
        SetEvidence::None => (
            row.item.quantity.to_string(),
            format!("Owned count {}", row.item.quantity),
            "",
            "",
        ),
        SetEvidence::Complete(n) => (
            n.to_string(),
            format!("Complete sets {n}"),
            "Complete set",
            "All public set components have verified counts sufficient for these sets.",
        ),
        SetEvidence::Incomplete => (
            "—".to_owned(),
            "Verified shortfall, 0 complete sets".to_owned(),
            "Shortfall",
            "A verified component count is below the quantity required for one set.",
        ),
        SetEvidence::Insufficient => (
            "—".to_owned(),
            "Complete set count unknown".to_owned(),
            "Count unknown",
            "At least one required component count is unknown, so set completeness cannot be determined.",
        ),
        SetEvidence::Pending => (
            "—".to_owned(),
            "Complete set count unknown".to_owned(),
            "Set data loading",
            "Public set component data is still loading.",
        ),
        SetEvidence::Unavailable => (
            "—".to_owned(),
            "Complete set count unknown".to_owned(),
            "Set data unavailable",
            "Public set component data is unavailable, so set completeness cannot be determined.",
        ),
    };
    let accessible_detail = format!(
        "{}, rank {}, {}, {}, {}. {} {}",
        row.item.name,
        rank,
        count_label,
        ownership,
        row.item.platinum.map_or_else(
            || "platinum estimate unavailable".to_owned(),
            |n| format!(
                "{n} platinum per {}",
                if row.set == SetEvidence::None {
                    "copy"
                } else {
                    "set"
                }
            )
        ),
        set_label,
        explanation,
    );
    SellingCard {
        listing_source: if row.listing_id.is_empty() {
            "".into()
        } else {
            row.item.id.clone().into()
        },
        name: row.item.name.clone().into(),
        rank: rank.into(),
        count: count.into(),
        count_label: count_label.into(),
        ownership: ownership.into(),
        price: price.into(),
        set_label: set_label.into(),
        set_explanation: explanation.into(),
        accessible_detail: accessible_detail.into(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests;
