use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use runtime::market::OrderSide;
use runtime::mastery_prices::{BookKey, QuoteStatus};
use slint::Image;

pub(crate) mod evidence;
pub(crate) mod inventory;
use inventory::{Entry, Filters, Stock};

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

const PAGE_SIZE: usize = 48;
pub(crate) fn update_status(ui: &MainWindow, slice: &SellingSlice, now: u64) {
    let available = slice.inventory_verified || slice.inventory_saved_at.is_some();
    let catalogue = match (slice.listings, slice.has_listings) {
        (Listings::NotRequested | Listings::Loading, _) => "Public item data loading…",
        (Listings::Unavailable, true) => "Public item refresh failed. Using previous data.",
        (Listings::Unavailable, false) => "Public item data unavailable.",
        (Listings::Available, _) => "",
    };
    let inventory = slice.inventory_saved_at.map_or_else(
        || {
            if available {
                String::new()
            } else {
                "Inventory unavailable. Full access is required for a live read.".into()
            }
        },
        |at| {
            format!(
                "Saved inventory · captured {} ago",
                crate::view::age(now, at)
            )
        },
    );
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
    pub keys: Vec<Option<BookKey>>,
    pub extra_keys: Vec<BookKey>,
    pub unknown_stock: bool,
}

pub(crate) fn update(
    ui: &MainWindow,
    inputs: inventory::Inputs<'_>,
    filters: Filters,
    page: &mut usize,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> PageData {
    let available = inputs.slice.inventory_verified || inputs.slice.inventory_saved_at.is_some();
    let stock_evidence_missing = filters.stock != 0
        && (!inputs.slice.inventory_verified
            || inputs.market.link != runtime::market::LinkState::Linked
            || inputs.market.fetched_at.is_none());
    let (entries, extra_keys, uncovered, unknown_stock) = inventory::build(inputs, filters);
    let partial_stock = stock_evidence_missing || unknown_stock;
    let stock_unverified = partial_stock && entries.is_empty();
    let coverage = if uncovered == 0 {
        String::new()
    } else {
        format!("Current quotes still needed for {uncovered} variants in this filter scope.")
    };
    ui.set_selling_coverage(coverage.into());
    ui.set_selling_totals(if stock_unverified {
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
        .map(|entry| inventory_card(entry, &portraits, catalog))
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
    ui.set_selling_page_label(if stock_unverified {
        "Stock unverified".into()
    } else {
        crate::view::page_range(entries.len(), *page - 1, PAGE_SIZE, kind.0, kind.1).into()
    });
    ui.set_selling_can_previous(*page > 1);
    ui.set_selling_can_next(*page < pages);
    PageData {
        keys: visible.iter().map(|entry| entry.key.clone()).collect(),
        extra_keys,
        unknown_stock,
    }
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
    let mut held = BTreeMap::<&str, u32>::new();
    for row in &complete {
        for component in row.set_components.iter() {
            held.entry(&component.item_id)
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
            count = count.min(held[component.item_id.as_str()] / component.units_per_set);
        }
        for component in row.set_components.iter() {
            *held.get_mut(component.item_id.as_str()).unwrap() -= count * component.units_per_set;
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
                .map(|name| format!("{}{name}", runtime::collection::ARTWORK_BASE_URL))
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
    card.listed = match entry.listed {
        Some(true) => "Has a market order",
        Some(false) | None => "",
    }
    .into();
    let (stock, tone, breakdown) = stock_text(entry.stock);
    card.stock = if row.set == SetEvidence::None {
        stock
    } else {
        match row.set {
            SetEvidence::Complete(n) => format!("{n} craftable"),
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
    let price = |buy| {
        entry
            .best(buy, false)
            .map_or_else(String::new, |(plat, lot)| {
                let stale = entry
                    .book
                    .is_some_and(|book| book.status == QuoteStatus::Stale);
                let per = f64::from(plat) / f64::from(lot);
                let amount = if per.fract() == 0.0 {
                    format!("{per:.0}")
                } else {
                    format!("{per:.2}")
                };
                format!("{amount}p{}", if stale { " old" } else { "" })
            })
    };
    card.best_sell = price(false).into();
    card.best_buy = price(true).into();
    card.trade = if entry.orders.is_empty() {
        "Trade"
    } else {
        "Edit listing"
    }
    .into();
    if entry
        .orders
        .iter()
        .any(|order| order.side == OrderSide::Sell)
    {
        card.listed = "Has a sell listing".into();
    } else if !entry.orders.is_empty() {
        card.listed = "Has a buy listing".into();
    }
    card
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
mod tests {
    use super::*;
    use i_slint_backend_testing::{ElementHandle, TestingBackend, TestingBackendOptions};
    use runtime::collection::CollectionRow;
    use runtime::selling::{SellingQuery, SellingRow, SetProgress};
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, PhysicalSize};
    use std::sync::Arc;

    fn update_fixture(ui: &MainWindow, slice: &SellingSlice) {
        update_fixture_with(ui, slice, None);
    }

    fn update_fixture_with(
        ui: &MainWindow,
        slice: &SellingSlice,
        catalog: Option<&warframe_acquisition::CatalogIndex>,
    ) {
        let market = runtime::market::MarketSlice::default();
        let favorites = HashSet::new();
        let evidence = evidence::Evidence::default();
        let quotes = inventory::QuoteCache::default();
        update_status(ui, slice, 0);
        update(
            ui,
            inventory::Inputs {
                slice,
                market: &market,
                evidence: &evidence,
                favorites: &favorites,
                holdings: None,
                quotes: &quotes,
                now: 0,
            },
            Filters {
                category: ui.get_selling_category(),
                sort: 1,
                ..Default::default()
            },
            &mut 1,
            catalog,
        );
    }

    #[test]
    fn cards_without_artwork_get_a_placeholder_and_catalogue_component_art() {
        slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        })))
        .unwrap();
        let ui = MainWindow::new().unwrap();
        init(&ui);
        let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(
            serde_json::json!([{
                "uniqueName": "/Lotus/Powersuits/Test/Frame",
                "name": "Frame", "type": "Warframe", "category": "Warframes",
                "masterable": true, "imageName": "frame.png",
                "components": [{
                    "uniqueName": "/Lotus/Types/Recipes/FrameBlueprint",
                    "name": "Blueprint", "imageName": "frame-blueprint.png"
                }]
            }])
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        let row = |id: &str, name: &str, category, image_name: Option<&str>| SellingRow {
            item: CollectionRow {
                id: id.into(),
                name: name.into(),
                quantity: 1,
                category: Some(category),
                image_name: image_name.map(Into::into),
                ..Default::default()
            },
            ..Default::default()
        };
        use runtime::collection::Category;
        let slice = SellingSlice {
            inventory_verified: true,
            listings: Listings::Available,
            has_listings: true,
            rows: Arc::from(vec![
                row(
                    "/Lotus/Unknown/Blueprint",
                    "Mystery Blueprint",
                    Category::Blueprint,
                    None,
                ),
                row("/Lotus/Unknown/Thing", "Mystery Thing", Category::Mod, None),
                row(
                    "/Lotus/Types/Recipes/FrameBlueprint",
                    "Frame Blueprint",
                    Category::Blueprint,
                    None,
                ),
                row(
                    "/Lotus/Unknown/Own",
                    "Own Art",
                    Category::Mod,
                    Some("own.png"),
                ),
            ]),
            ..SellingSlice::default()
        };
        update_fixture_with(&ui, &slice, Some(&catalog));
        let cards: Vec<_> = ui.get_selling_rows().iter().collect();
        let by_name = |name: &str| cards.iter().find(|card| card.name == name).unwrap();
        let blueprint = by_name("Mystery Blueprint");
        assert_eq!(
            (
                blueprint.portrait_url.as_str(),
                blueprint.portrait_fallback.as_str()
            ),
            ("", "BP")
        );
        assert_eq!(blueprint.portrait.size().width, 0);
        let thing = by_name("Mystery Thing");
        assert_eq!(
            (
                thing.portrait_url.as_str(),
                thing.portrait_fallback.as_str()
            ),
            ("", "◇")
        );
        assert!(
            by_name("Frame Blueprint")
                .portrait_url
                .ends_with("/frame-blueprint.png")
        );
        assert!(by_name("Own Art").portrait_url.ends_with("/own.png"));
        assert!(!by_name("Own Art").accessible_detail.is_empty());
    }

    #[test]
    fn rows_show_rank_and_missing_estimates_separately() {
        slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        })))
        .unwrap();
        let ui = MainWindow::new().unwrap();
        init(&ui);
        assert!(ui.get_selling_currency_art_available());
        let mut slice = SellingSlice {
            inventory_verified: true,
            inventory_saved_at: None,
            listings: Listings::Available,
            has_listings: true,
            set_progress: None,
            query: SellingQuery::default(),
            rows: Arc::from(vec![
                SellingRow {
                    item: CollectionRow {
                        name: "Primed Continuity".into(),
                        quantity: 1,
                        platinum: Some(130),
                        ..Default::default()
                    },
                    listing_rank: Some(10),
                    ..Default::default()
                },
                SellingRow {
                    item: CollectionRow {
                        name: "Other".into(),
                        quantity: 1,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ]),
            ..SellingSlice::default()
        };
        update_fixture(&ui, &slice);
        assert!(
            ui.get_selling_rows()
                .row_data(0)
                .unwrap()
                .rank
                .contains("10")
        );
        assert!(
            ui.get_selling_rows()
                .row_data(0)
                .unwrap()
                .price
                .contains("130")
        );
        assert!(
            ui.get_selling_rows()
                .row_data(1)
                .unwrap()
                .price
                .contains("—")
        );
        ui.set_selling_category(6);
        slice.rows = Arc::from(
            [
                SetEvidence::Incomplete,
                SetEvidence::Insufficient,
                SetEvidence::Pending,
                SetEvidence::Unavailable,
                SetEvidence::Complete(2),
            ]
            .into_iter()
            .map(|set| SellingRow {
                item: CollectionRow {
                    name: "Example set".into(),
                    platinum: Some(80),
                    ..Default::default()
                },
                set,
                ..Default::default()
            })
            .collect::<Vec<_>>(),
        );
        update_fixture(&ui, &slice);
        let rows = ui.get_selling_rows();
        let shortfall = rows.row_data(0).unwrap();
        assert_eq!(shortfall.set_label, "Shortfall");
        assert!(
            shortfall
                .set_explanation
                .contains("verified component count")
        );
        let unknown = rows.row_data(1).unwrap();
        assert_eq!(unknown.set_label, "Count unknown");
        assert!(unknown.set_explanation.contains("count is unknown"));
        let pending = rows.row_data(2).unwrap();
        assert_eq!(pending.set_label, "Set data loading");
        let unavailable = rows.row_data(3).unwrap();
        assert_eq!(unavailable.set_label, "Set data unavailable");
        assert!(
            unavailable
                .set_explanation
                .contains("Public set component data is unavailable")
        );
        assert_eq!(shortfall.count, "—");
        assert_eq!(unknown.count, "—");
        assert_eq!(pending.count, "—");
        assert_eq!(unavailable.count, "—");
        let complete = rows.row_data(4).unwrap();
        assert_eq!(complete.count, "2");
        assert_eq!(complete.count_label, "Complete sets 2");
        assert!(complete.accessible_detail.contains("80 platinum per set"));
        assert!(
            shortfall
                .accessible_detail
                .contains("Verified shortfall, 0 complete sets")
        );
        for card in [&unknown, &pending, &unavailable] {
            assert!(
                card.accessible_detail
                    .contains("Complete set count unknown")
            );
        }
        for card in [&shortfall, &unknown, &pending, &unavailable, &complete] {
            assert!(card.accessible_detail.contains(card.count_label.as_str()));
            assert_eq!(card.ownership, "Equipment not tracked");
            assert!(card.accessible_detail.contains("Equipment not tracked"));
        }
        slice.set_progress = Some(SetProgress {
            catalogue_available: true,
            checked: 1,
            total: 3,
            failed: 0,
            paused: false,
        });
        update_fixture(&ui, &slice);
        assert!(ui.get_selling_set_status().contains("loading"));
        assert!(!ui.get_selling_can_retry_sets());
        slice.set_progress.as_mut().unwrap().failed = 1;
        update_fixture(&ui, &slice);
        assert!(ui.get_selling_set_status().contains("unavailable"));
        assert!(ui.get_selling_can_retry_sets());

        // Refreshing unrelated status preserves the actual row component, its expanded
        // explanation and its keyboard focus. A real change still replaces the row data.
        ui.set_pages(ModelRc::new(VecModel::from(vec![crate::PageData {
            route: "market".into(),
            title: "MARKET".into(),
            ..Default::default()
        }])));
        ui.set_page(0);
        ui.show().unwrap();
        ui.window().take_snapshot().unwrap();
        for label in [
            shortfall.accessible_detail.as_str(),
            unknown.accessible_detail.as_str(),
            "Verified shortfall, 0 complete sets",
            "Complete set count unknown",
            "Complete sets 2",
        ] {
            assert!(
                ElementHandle::find_by_accessible_label(&ui, label)
                    .next()
                    .is_some(),
                "missing accessibility label: {label}"
            );
        }
        let detail = ElementHandle::find_by_accessible_label(&ui, "Explain Shortfall: Example set")
            .next()
            .unwrap();
        let pos = detail.absolute_position();
        let size = detail.size();
        let position = LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0);
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
        ui.window().take_snapshot().unwrap();
        let explanation = "A verified component count is below the quantity required for one set.";
        assert!(
            ElementHandle::find_by_accessible_label(&ui, explanation)
                .next()
                .is_some()
        );
        slice.listings = Listings::Unavailable;
        update_fixture(&ui, &slice);
        ui.window().take_snapshot().unwrap();
        assert!(
            ElementHandle::find_by_accessible_label(&ui, explanation)
                .next()
                .is_some()
        );
        ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Return.into(),
        });
        ui.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Return.into(),
        });
        ui.window().take_snapshot().unwrap();
        assert!(
            ElementHandle::find_by_accessible_label(&ui, explanation)
                .next()
                .is_none(),
            "Details retained keyboard focus after refresh"
        );
        let mut changed = slice.rows.to_vec();
        changed[0].item.platinum = Some(80);
        slice.rows = changed.into();
        update_fixture(&ui, &slice);
        assert_eq!(ui.get_selling_rows().row_data(0).unwrap().price, "80");
        ui.hide().unwrap();
    }
    #[test]
    fn complete_set_totals_only_value_a_shared_component_once() {
        use runtime::selling::SetComponent;

        let entry = |id: &str, price| Entry {
            row: SellingRow {
                item: CollectionRow {
                    id: id.into(),
                    platinum: Some(price),
                    quantity: 1,
                    ..Default::default()
                },
                set: SetEvidence::Complete(1),
                set_components: Arc::from([SetComponent {
                    item_id: "shared-component".into(),
                    units_per_set: 2,
                    owned: 2,
                }]),
                ..Default::default()
            },
            key: None,
            orders: Vec::new(),
            listed: None,
            evidence: Default::default(),
            favorite: false,
            stock: Stock::default(),
            book: None,
        };
        let cards = [entry("set-a", 20), entry("set-b", 50)];
        assert_eq!(
            totals(&cards, true),
            "2 sets · Est. complete-set value 50p · Shared parts counted once"
        );
    }

    #[test]
    fn viewport_window_is_published_and_covers_more_than_the_first_rows() {
        slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        })))
        .unwrap();
        let ui = MainWindow::new().unwrap();
        init(&ui);
        ui.set_pages(ModelRc::new(VecModel::from(vec![crate::PageData {
            route: "market".into(),
            title: "MARKET".into(),
            ..Default::default()
        }])));
        ui.set_page(0);
        ui.set_selling_catalogue_ready(true);
        ui.window().set_size(slint::LogicalSize::new(1100.0, 950.0));
        ui.set_selling_rows(ModelRc::new(VecModel::from(
            (0..48)
                .map(|n| SellingCard {
                    name: format!("n{n}").into(),
                    id: n.to_string().into(),
                    ..Default::default()
                })
                .collect::<Vec<_>>(),
        )));
        ui.show().unwrap();
        slint::platform::update_timers_and_animations();
        // The art tick falls back to eight rows when the page publishes no window.
        assert!(ui.get_selling_viewport_size() > 8);
        assert_eq!(ui.get_selling_viewport_start(), 0);
    }

    #[test]
    fn inventory_cards_fit_with_fixture_art() {
        slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        })))
        .unwrap();
        let ui = MainWindow::new().unwrap();
        init(&ui);
        ui.set_pages(ModelRc::new(VecModel::from(vec![crate::PageData {
            route: "market".into(),
            title: "MARKET".into(),
            ..Default::default()
        }])));
        ui.set_page(0);
        ui.set_selling_catalogue_ready(true);
        ui.set_market_linked(true);
        ui.set_market_presence_name("Offline".into());
        ui.set_selling_totals(
            "4 variants · Est. Platinum 255p (8/18 priced) · Redeemable Ducats 590".into(),
        );
        ui.set_selling_rows(ModelRc::new(VecModel::from(
            [
                (
                    "Acceltra Prime Blueprint",
                    "AcceltraPrime.png",
                    "3 to list",
                    1,
                    "35",
                    "100",
                    "5",
                ),
                (
                    "Ash Prime Systems",
                    "Ash.png",
                    "2 overlisted",
                    2,
                    "30",
                    "45",
                    "2",
                ),
                (
                    "Axi Relic",
                    "RelicAxiA.png",
                    "Stock unknown",
                    0,
                    "20",
                    "",
                    "1",
                ),
                (
                    "Orokin Cell",
                    "ComponentCell.png",
                    "0 to list",
                    0,
                    "—",
                    "",
                    "10",
                ),
            ]
            .into_iter()
            .map(
                |(name, _file, stock, tone, price, ducats, count)| SellingCard {
                    id: name.into(),
                    listing_source: name.into(),
                    accessible_detail: format!("Inventory fixture: {name}").into(),
                    name: name.into(),
                    count: count.into(),
                    count_label: format!("Owned count {count}").into(),
                    portrait: Default::default(),
                    stock: stock.into(),
                    stock_tone: tone,
                    breakdown: match stock {
                        "3 to list" => "Unequipped: 5 · Committed incl. hidden: 1 · Reserved: 1",
                        "2 overlisted" => "Unequipped: 2 · Committed incl. hidden: 4 · Reserved: 0",
                        "0 to list" => "Unequipped: 0 · Committed incl. hidden: 0 · Reserved: 0",
                        _ => "Unequipped: unknown · Committed incl. hidden: 0 · Reserved: 0",
                    }
                    .into(),
                    price: price.into(),
                    ducats: ducats.into(),
                    vault: if tone == 1 {
                        "Unvaulted"
                    } else if tone == 2 {
                        "Vaulted"
                    } else {
                        ""
                    }
                    .into(),
                    parent: if tone == 1 {
                        "Resulting item owned or mastered"
                    } else if tone == 2 {
                        "Resulting item unowned and unmastered"
                    } else {
                        ""
                    }
                    .into(),
                    listed: if tone == 2 { "Has a sell listing" } else { "" }.into(),
                    ownership: "Equipment not tracked".into(),
                    best_sell: "14p".into(),
                    best_buy: "9p".into(),
                    trade: if tone == 2 { "Edit listing" } else { "Trade" }.into(),
                    favorite: tone == 1,
                    ..Default::default()
                },
            )
            .collect::<Vec<_>>(),
        )));
        ui.show().unwrap();
        let find = |name| {
            ElementHandle::find_by_accessible_label(&ui, name)
                .next()
                .unwrap_or_else(|| panic!("missing accessibility label {name}"))
        };
        let resize = |width, height| {
            ui.window().set_size(PhysicalSize::new(width, height));
            ui.window().dispatch_event(WindowEvent::Resized {
                size: LogicalSize::new(width as f32, height as f32),
            });
        };
        let save = |name: &str| {
            let image = ui.window().take_snapshot().unwrap();
            let Some(path) = std::env::var_os("VOIDVIEW_INVENTORY_SNAPSHOTS") else {
                return;
            };
            let path = std::path::PathBuf::from(path);
            std::fs::create_dir_all(&path).unwrap();
            let file = std::io::BufWriter::new(std::fs::File::create(path.join(name)).unwrap());
            let mut png = png::Encoder::new(file, image.width(), image.height());
            png.set_color(png::ColorType::Rgba);
            png.set_depth(png::BitDepth::Eight);
            png.write_header()
                .unwrap()
                .write_image_data(image.as_bytes())
                .unwrap();
        };
        resize(1280, 800);
        save("inventory-cards-wide.png");
        let first = find("Inventory fixture: Acceltra Prime Blueprint").absolute_position();
        let third = find("Inventory fixture: Axi Relic").absolute_position();
        assert_eq!(first.y, third.y);
        assert!(first.x < third.x);
        let width = find("Inventory fixture: Acceltra Prime Blueprint")
            .size()
            .width;
        let last_width = find("Inventory fixture: Orokin Cell").size().width;
        find("Explain missing price: Orokin Cell");
        assert!((width - last_width).abs() <= 1.0);
        resize(900, 560);
        save("inventory-cards-compact.png");
        let second = find("Inventory fixture: Ash Prime Systems").absolute_position();
        let third = find("Inventory fixture: Axi Relic").absolute_position();
        assert!(second.y < third.y);
        for label in ["Owned count 5", "35 platinum per copy"] {
            let item = find(label);
            let pos = item.absolute_position();
            let size = item.size();
            assert!(pos.x >= 0.0 && pos.x + size.width <= 900.0);
            assert!(pos.y >= 0.0 && pos.y + size.height <= 560.0);
        }
        ui.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.6 });
        ui.window().set_size(PhysicalSize::new(1440, 896));
        ui.window().dispatch_event(WindowEvent::Resized {
            size: LogicalSize::new(900.0, 560.0),
        });
        save("inventory-cards-compact-1.6.png");
        ui.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
        resize(1280, 800);
        ui.window().take_snapshot().unwrap();
        let filter = find("Filters");
        let pos = filter.absolute_position();
        let size = filter.size();
        let position = LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0);
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
        save("inventory-filters-wide.png");
        let groups = find(
            "Inventory filter groups. Use arrow keys, Page Up, Page Down, Home and End to scroll",
        );
        let bottom = groups.absolute_position().y + groups.size().height;
        let refinement = find("Refinement: Radiant");
        let ducats = find("Ducats: Redeemable");
        for group in [refinement, ducats] {
            assert!(group.absolute_position().y + group.size().height <= bottom);
        }
        resize(900, 560);
        save("inventory-filters-compact.png");
        ui.hide().unwrap();
    }
}
