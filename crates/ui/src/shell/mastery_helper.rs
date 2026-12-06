use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use runtime::Slices;
use runtime::collection::Category;
use runtime::crafting::{CraftBranch, CraftItem, Projector};
use runtime::mastery_helper::relics::Routes;
use runtime::mastery_helper::{self, Estimate, Row, State as ItemState};
use slint::{Model, ModelRc, VecModel};

use super::{Page, State};
use crate::{MainWindow, MasteryHelperArtwork, MasteryHelperCard, MasteryHelperPrice};

#[path = "mastery_helper_cards.rs"]
mod cards;
#[path = "mastery_helper_navigation.rs"]
mod navigation;
#[path = "mastery_helper_prices.rs"]
mod prices;
use cards::{artwork_url, part_card, same_cards};

const PAGE_SIZE: usize = 25;

#[derive(Default)]
pub(super) struct HelperState {
    pub(super) page: Cell<usize>,
    filter: Cell<i32>,
    view: Cell<i32>,
    category: Cell<i32>,
    progress: Cell<i32>,
    sort: Cell<i32>,
    search: RefCell<String>,
    open_parts: RefCell<BTreeSet<String>>,
    open_details: RefCell<BTreeSet<String>>,
    open_routes: RefCell<BTreeSet<(String, String)>>,
    pub(super) relic_target: RefCell<Option<(String, String)>>,
    pub(super) return_destination: Cell<i32>,
    pub(super) return_item: RefCell<Option<String>>,
    quote_request: RefCell<Vec<runtime::mastery_prices::QuoteKey>>,
    quote_requested_at: Cell<Option<std::time::Instant>>,
    visible_cards: RefCell<BTreeSet<String>>,
    quote_sync_pending: Cell<bool>,
}

impl HelperState {
    pub(super) fn clear_expansion(&self) {
        self.open_parts.borrow_mut().clear();
        self.open_details.borrow_mut().clear();
        self.open_routes.borrow_mut().clear();
        self.relic_target.borrow_mut().take();
        self.return_destination.set(-1);
        self.return_item.borrow_mut().take();
    }

    pub(super) fn restore_expansion(&self, ui: &MainWindow) {
        let cards = ui.get_mastery_helper_rows();
        for (index, mut card) in cards.iter().enumerate() {
            let path = card.path.to_string();
            let parts_open = self.open_parts.borrow().contains(&path);
            let details_open = self.open_details.borrow().contains(&path);
            for (part_index, mut part) in card.parts.iter().enumerate() {
                let routes_open = self
                    .open_routes
                    .borrow()
                    .contains(&(path.clone(), part.path.to_string()));
                if routes_open != part.routes_open {
                    part.routes_open = routes_open;
                    card.parts.set_row_data(part_index, part);
                }
            }
            if card.parts_open != parts_open || card.details_open != details_open {
                card.parts_open = parts_open;
                card.details_open = details_open;
                cards.set_row_data(index, card);
            }
        }
    }
}

fn requirements_held(branch: &CraftBranch) -> bool {
    if branch.incomplete || branch.ingredients.iter().any(|node| node.incomplete) {
        return false;
    }
    let mut required = BTreeMap::<String, (u32, Option<u32>)>::new();
    let mut add = |item: &CraftItem| {
        let entry = required.entry(item.path.clone()).or_insert((0, item.held));
        entry.0 = entry.0.saturating_add(item.required);
        entry.1 = match (entry.1, item.held) {
            (Some(a), Some(b)) => Some(a.min(b)),
            _ => None,
        };
    };
    add(&branch.blueprint);
    for node in &branch.ingredients {
        add(&node.item);
    }
    required
        .values()
        .all(|(need, held)| held.is_some_and(|held| held >= *need))
}

fn next_action(row: &Row, routes: &Routes, projector: Option<&Projector<'_>>, view: i32) -> String {
    let action = action_for(row, routes, projector, view);
    if !row.rank_complete && matches!(row.state, ItemState::Missing | ItemState::InFoundry) {
        format!("If still needed, {}", action.to_lowercase())
    } else {
        action
    }
}

fn action_for(row: &Row, routes: &Routes, projector: Option<&Projector<'_>>, view: i32) -> String {
    match row.state {
        ItemState::ToLevel => {
            if row.name == "Voidrig" {
                "Check Profile credit, then level owned gear or apply Forma".to_owned()
            } else if row.max_rank == 40
                && row.rank_complete
                && row.rank_cap.is_some_and(|(cap, complete)| {
                    complete && row.rank.is_some_and(|rank| rank >= cap)
                })
            {
                "Level owned gear to the current cap and apply Forma".to_owned()
            } else {
                "Level owned gear".to_owned()
            }
        }
        ItemState::OwnedUnknown => "Check earned Mastery and level owned gear".to_owned(),
        ItemState::InFoundry => "Claim in Foundry when complete · completion unknown".to_owned(),
        ItemState::Unknown => "Check ownership and Foundry".to_owned(),
        ItemState::Missing => {
            if let Some(branch) = projector
                .filter(|_| row.foundry_complete)
                .and_then(|projector| {
                    projector
                        .summary(&row.path)
                        .into_iter()
                        .find(requirements_held)
                })
            {
                if branch.credits == 0 {
                    return "Craft in Foundry · observed requirements held".to_owned();
                }
                return format!(
                    "Open Foundry · observed requirements held; {} credits required, balance unknown",
                    branch.credits
                );
            }
            let has_route = row.components.as_ref().is_some_and(|components| {
                components.iter().any(|part| {
                    part.missing.is_some_and(|count| count > 0)
                        && !routes.for_component(&part.path).is_empty()
                })
            });
            let has_market_part = row.components.as_ref().is_some_and(|components| {
                components
                    .iter()
                    .any(|part| part.tradable && part.missing.is_some_and(|n| n > 0))
            });
            let action = if view == 2 && has_market_part {
                "Look for missing parts on the market"
            } else if has_route {
                "Open an owned relic for a missing part"
            } else if row.components.as_ref().is_some_and(|components| {
                components.iter().any(|part| {
                    part.missing.is_none() && !routes.for_component(&part.path).is_empty()
                })
            }) {
                "Check owned relic routes if the part is needed"
            } else {
                "Check Foundry requirements and acquisition"
            };
            if row.foundry_complete {
                action.to_owned()
            } else {
                format!("Check Foundry first; if needed, {}", action.to_lowercase())
            }
        }
    }
}

fn cost_order(row: &Row) -> (u8, u64) {
    match row.estimate {
        Estimate::Complete(value) => (0, value),
        Estimate::Partial(value) => (1, value),
        Estimate::Unavailable => (2, 0),
    }
}

fn recommendation(row: &Row, routes: &Routes, projector: Option<&Projector<'_>>, view: i32) -> u8 {
    let has_route = row
        .components
        .iter()
        .flatten()
        .any(|part| part.missing != Some(0) && !routes.for_component(&part.path).is_empty());
    if view == 1 {
        return u8::from(!has_route);
    }
    if !row.rank_complete {
        return 6;
    }
    match row.state {
        ItemState::ToLevel => 0,
        ItemState::InFoundry => 1,
        ItemState::Missing
            if row.foundry_complete
                && projector.is_some_and(|projector| {
                    projector.summary(&row.path).iter().any(requirements_held)
                }) =>
        {
            2
        }
        ItemState::Missing if has_route => 3,
        ItemState::Missing => 4,
        ItemState::OwnedUnknown => 5,
        ItemState::Unknown => 6,
    }
}

fn mastery_details(row: &Row) -> String {
    // Legacy Voidrig mastery can differ from a reconstruction based on rank history.
    // https://www.warframe.com/en/patch-notes/switch/29-5-5
    let legacy = row.name == "Voidrig";
    let remaining = match (row.remaining, row.rank_complete) {
        (Some(value), true) if legacy => format!(
            "Up to {value} rank-based Mastery remaining; legacy credit may differ, check Profile"
        ),
        (Some(value), true) => format!("{value} Mastery remaining"),
        (Some(value), false) => format!("Up to {value} Mastery remaining; history incomplete"),
        (None, _) => "Remaining Mastery unknown; history incomplete".to_owned(),
    };
    if row.max_rank != 40 || !matches!(row.state, ItemState::ToLevel | ItemState::OwnedUnknown) {
        return remaining;
    }
    let (cap, complete) = row.rank_cap.unwrap_or((30, false));
    let cap_label = if complete {
        format!("best owned cap {cap}")
    } else {
        format!("best owned cap at least {cap}; copy evidence incomplete")
    };
    let Some(rank) = row.rank.filter(|_| row.rank_complete) else {
        return format!("{remaining} · {cap_label} · gain at current cap and after Forma unknown");
    };
    let rate = if row.category == Category::Weapon {
        100
    } else {
        200
    };
    let now = cap.saturating_sub(rank) * rate;
    if complete {
        let gated = 40_u32.saturating_sub(cap.max(rank)) * rate;
        let qualifier = if legacy { "up to " } else { "" };
        format!(
            "{remaining} · {cap_label} · {qualifier}{now} available at current cap · {qualifier}{gated} after additional Forma"
        )
    } else if legacy {
        format!("{remaining} · {cap_label} · current-cap and Forma gains unknown")
    } else {
        format!(
            "{remaining} · {cap_label} · at least {now} available at current cap · additional Forma gain unknown"
        )
    }
}

fn component_details(row: &Row) -> Vec<String> {
    match &row.components {
        None => vec![match row.state {
            ItemState::ToLevel | ItemState::OwnedUnknown => "Already owned".to_owned(),
            ItemState::InFoundry => "Build in foundry".to_owned(),
            _ => "Tracked market components unavailable; check Foundry requirements".to_owned(),
        }],
        Some(components) => {
            let heading = if row.state == ItemState::Unknown || !row.foundry_complete {
                "If needed: recipe coverage partial; resources and crafting costs are not included"
            } else {
                "Recipe coverage partial: resources and crafting costs are not included"
            };
            let mut details = vec![heading.to_owned()];
            for part in components {
                let missing = part
                    .missing
                    .map_or_else(|| "missing unknown".to_owned(), |n| format!("missing {n}"));
                let pending = if part.in_foundry > 0 {
                    if part.foundry_complete {
                        format!(", {} in foundry", part.in_foundry)
                    } else {
                        format!(", at least {} in foundry", part.in_foundry)
                    }
                } else if part.foundry_complete {
                    String::new()
                } else {
                    ", foundry unknown".to_owned()
                };
                let price = if part.tradable && part.missing != Some(0) {
                    part.unit_price.map_or_else(
                        || ", price unknown".to_owned(),
                        |n| format!(", {n} Platinum each"),
                    )
                } else {
                    String::new()
                };
                let held = match part.held {
                    None => "unknown".to_owned(),
                    Some(count) if part.held_complete => count.to_string(),
                    Some(count) => format!("at least {count}"),
                };
                details.push(format!(
                    "{}: need {}, held {held}{pending}, {missing}{price}",
                    part.name, part.required
                ));
            }
            details
        }
    }
}

fn card_details(row: &Row, estimate: &str, conditional: &str) -> Vec<String> {
    let mut details = component_details(row);
    if row.components.is_some() {
        details.insert(
            0,
            format!("{conditional}{estimate}; other requirements and costs excluded"),
        );
    }
    details
}

fn card(
    row: &Row,
    routes: &Routes,
    projector: Option<&Projector<'_>>,
    view: i32,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> MasteryHelperCard {
    let rank = row.rank.map_or_else(
        || "earned rank unknown".to_owned(),
        |rank| {
            if row.rank_complete {
                format!("earned rank {rank}/{}", row.max_rank)
            } else {
                format!(
                    "earned rank at least {rank}/{}; history incomplete",
                    row.max_rank
                )
            }
        },
    );
    let state = match row.state {
        ItemState::ToLevel => "Owned to level",
        ItemState::OwnedUnknown => "Owned; mastery unknown",
        ItemState::InFoundry => "In foundry",
        ItemState::Missing if row.foundry_complete => "Missing",
        ItemState::Missing => "Unowned",
        ItemState::Unknown => "Ownership unknown",
    };
    let estimate = match row.estimate {
        Estimate::Complete(value) => {
            format!("tracked market parts: {value} Platinum; prices complete for tracked parts")
        }
        Estimate::Partial(value) => {
            format!("tracked market parts: at least {value} Platinum; partial prices or holdings")
        }
        Estimate::Unavailable => "tracked market parts: price or holdings unavailable".to_owned(),
    };
    let foundry = if !row.foundry_complete
        && row.in_foundry == 0
        && matches!(row.state, ItemState::Missing | ItemState::Unknown)
    {
        " · foundry status unknown"
    } else {
        ""
    };
    let conditional =
        if !row.foundry_complete || row.state == ItemState::Unknown || !row.rank_complete {
            "conditional "
        } else {
            ""
        };
    let status = format!("{state}{foundry} · {rank} · {}", mastery_details(row));
    let details = card_details(row, &estimate, conditional);
    let cap = row
        .rank_cap
        .filter(|(_, complete)| *complete)
        .map(|(cap, _)| cap);
    let cap_label = if row.max_rank == 40
        && matches!(row.state, ItemState::ToLevel | ItemState::OwnedUnknown)
    {
        match row.rank_cap {
            Some((cap, true)) => format!(
                "Current cap {cap} · {} ranks require Forma",
                40_u32.saturating_sub(cap)
            ),
            Some((cap, false)) => format!("Current cap at least {cap} · Forma requirement unknown"),
            None => "Current cap and Forma requirement unknown".to_owned(),
        }
    } else {
        String::new()
    };
    let parts = row.components.as_ref().map_or_else(Vec::new, |parts| {
        parts
            .iter()
            .map(|part| part_card(part, routes, catalog))
            .collect()
    });
    MasteryHelperCard {
        has_recipe: projector.is_some_and(|projector| !projector.summary(&row.path).is_empty()),
        path: row.path.clone().into(),
        name: row.name.clone().into(),
        status: status.into(),
        details: details.join("\n").into(),
        state: format!("{state}{foundry}").into(),
        show_state: row.state != ItemState::ToLevel,
        foundry_in_details: matches!(row.state, ItemState::ToLevel | ItemState::OwnedUnknown),
        action: next_action(row, routes, projector, view).into(),
        estimate: if row.components.is_some() {
            format!("Cached estimate · {conditional}{estimate}")
        } else {
            String::new()
        }
        .into(),
        rank_label: rank.into(),
        remaining_label: match (row.remaining, row.rank_complete) {
            (Some(value), true) if row.name == "Voidrig" => {
                format!("Up to {value} rank-based Mastery remaining")
            }
            (Some(value), true) => format!("{value} Mastery remaining"),
            (Some(value), false) => format!("Up to {value} Mastery remaining"),
            (None, _) => "Remaining Mastery unknown".to_owned(),
        }
        .into(),
        cap_label: cap_label.into(),
        rank_known: row.rank.is_some(),
        rank_fraction: row
            .rank
            .map_or(0.0, |rank| rank as f32 / row.max_rank.max(1) as f32)
            .clamp(0.0, 1.0),
        cap_fraction: cap
            .map_or(1.0, |cap| cap as f32 / row.max_rank.max(1) as f32)
            .clamp(0.0, 1.0),
        cap_known: cap.is_some(),
        image_url: artwork_url(catalog, &row.path).into(),
        artwork: ModelRc::new(VecModel::from(vec![MasteryHelperArtwork::default()])),
        parts: ModelRc::new(VecModel::from(parts)),
        set_quote: ModelRc::new(VecModel::from(vec![MasteryHelperPrice {
            visible: row
                .components
                .as_ref()
                .is_some_and(|parts| parts.iter().any(|part| part.tradable)),
            label: "Whole set · price when visible".into(),
            detail: "PC, crossplay off".into(),
            accessible: "Whole set: price when visible; PC, crossplay off".into(),
        }])),
        ..Default::default()
    }
}

fn matches_filters(
    row: &Row,
    routes: Option<&Routes>,
    filter: i32,
    view: i32,
    category: i32,
    progress: i32,
    search: &str,
) -> bool {
    let available = match filter {
        1 => matches!(row.state, ItemState::ToLevel | ItemState::OwnedUnknown),
        2 => row.state == ItemState::Missing,
        3 => row.state == ItemState::InFoundry,
        4 => row.state == ItemState::Unknown,
        _ => true,
    };
    let category_matches = match category {
        1 => row.category == Category::Frame && !row.vehicle,
        2 => row.category == Category::Weapon,
        3 => row.category == Category::Companion,
        4 => row.vehicle,
        _ => true,
    };
    let progress_matches = match progress {
        1 => row.rank_complete && row.rank == Some(0),
        2 => row.rank_complete && row.rank.is_some_and(|rank| rank > 0),
        3 => !row.rank_complete,
        _ => true,
    };
    let relevant_parts = row
        .components
        .iter()
        .flatten()
        .filter(|part| part.missing != Some(0));
    let view_matches = match view {
        1 => relevant_parts.clone().any(|part| {
            routes.is_some_and(|routes| {
                !routes.for_component(&part.path).is_empty()
                    || !routes.complete_for_component(&part.path)
            })
        }),
        2 => relevant_parts.clone().any(|part| part.tradable),
        _ => true,
    };
    let search_matches = search.is_empty()
        || row.name.to_lowercase().contains(search)
        || row.components.iter().flatten().any(|part| {
            part.name.to_lowercase().contains(search)
                || (part.missing != Some(0)
                    && routes.is_some_and(|routes| {
                        routes
                            .for_component(&part.path)
                            .iter()
                            .any(|route| route.relic.to_lowercase().contains(search))
                    }))
        });
    available && category_matches && progress_matches && view_matches && search_matches
}

fn sort_rows(
    rows: &mut [Row],
    sort: i32,
    view: i32,
    routes: Option<&Routes>,
    projector: Option<&Projector<'_>>,
) {
    match sort {
        1 => rows.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.path.cmp(&b.path))
        }),
        2 => rows.sort_by(|a, b| {
            (
                a.remaining.is_none(),
                !a.rank_complete,
                std::cmp::Reverse(a.remaining.unwrap_or(0)),
                &a.name,
            )
                .cmp(&(
                    b.remaining.is_none(),
                    !b.rank_complete,
                    std::cmp::Reverse(b.remaining.unwrap_or(0)),
                    &b.name,
                ))
        }),
        3 => rows.sort_by(|a, b| (cost_order(a), &a.name).cmp(&(cost_order(b), &b.name))),
        _ if view == 2 => {
            rows.sort_by(|a, b| (cost_order(a), &a.name).cmp(&(cost_order(b), &b.name)))
        }
        _ => {
            if let Some(routes) = routes {
                rows.sort_by_cached_key(|row| {
                    (
                        recommendation(row, routes, projector, view),
                        row.name.to_lowercase(),
                        row.path.clone(),
                    )
                });
            }
        }
    }
}

fn pin_restored(rows: &mut Vec<Row>, page: usize, target: Option<&str>) {
    if let Some(target) = target
        && let Some(index) = rows.iter().position(|row| row.path == target)
        && index / PAGE_SIZE == page
    {
        let row = rows.remove(index);
        rows.insert(page * PAGE_SIZE, row);
    }
}

fn helper_status(slices: &Slices, view: i32, count: usize, now: u64) -> String {
    let collection = &slices.collection;
    if crate::collection::helper_holdings(collection).is_none() || !slices.mastery.available {
        "Live mastery evidence unavailable. Select Full access and refresh inventory and item data"
            .to_owned()
    } else {
        let item_label = if count == 1 { "item" } else { "items" };
        let evidence = match view {
            1 => {
                "Owned relic routes use observed drops. Each opening selects one reward. Missing recipe or drop data can hide routes."
            }
            2 => {
                "Cached estimates cover missing tracked tradable parts. Seller stock and other costs are unknown."
            }
            _ => {
                "Actions use observed inventory, recipes, relics and prices. Recipe and cost coverage may be partial."
            }
        };
        let saved = if collection.saved_mastery_helper_holdings.is_some() {
            format!("{} · ", crate::collection::saved_notice(collection, now))
        } else {
            String::new()
        };
        format!("{saved}{count} {item_label} · {evidence}")
    }
}

impl State {
    pub(super) fn refresh_mastery_helper_page(
        &self,
        ui: &MainWindow,
        slices: &runtime::Slices,
        now: u64,
    ) {
        if crate::collection::helper_holdings(&slices.collection).is_none()
            || !slices.mastery.available
        {
            self.mastery_helper.clear_expansion();
            ui.set_mastery_helper_return_available(false);
            // Models survive page changes, so withdraw private rows even while this view is hidden.
            if ui.get_mastery_helper_rows().row_count() > 0 {
                ui.set_mastery_helper_rows(ModelRc::default());
            }
            ui.set_mastery_helper_status("Live mastery evidence unavailable. Select Full access and refresh inventory and item data".into());
            self.mastery_helper.page.set(0);
            ui.set_mastery_helper_page_label("0 suggestions".into());
            ui.set_mastery_helper_scroll_offset(0.0);
            ui.set_mastery_helper_can_previous(false);
            ui.set_mastery_helper_can_next(false);
            self.clear_mastery_quotes();
        } else if ui.get_page() == Page::Collection.index() as i32 && ui.get_mastery_helper_open() {
            self.refresh_mastery_helper(ui, slices, now);
            self.sync_mastery_quotes(ui, slices);
        } else {
            self.clear_mastery_quotes();
        }
    }

    pub(super) fn tick_mastery_art(
        &self,
        ui: &MainWindow,
        collection: &mut crate::collection::CollectionView,
    ) -> bool {
        let cards = ui.get_mastery_helper_rows();
        let mut urls = Vec::new();
        for card in cards.iter() {
            if !card.artwork.row_data(0).is_some_and(|art| art.has_image)
                && !card.image_url.is_empty()
            {
                urls.push(card.image_url.to_string());
            }
        }
        for card in cards.iter() {
            for part in card.parts.iter() {
                if !self
                    .mastery_helper
                    .open_routes
                    .borrow()
                    .contains(&(card.path.to_string(), part.path.to_string()))
                {
                    continue;
                }
                for route in part.routes.iter() {
                    if !route.artwork.row_data(0).is_some_and(|art| art.has_image)
                        && !route.image_url.is_empty()
                    {
                        urls.push(route.image_url.to_string());
                    }
                }
            }
        }
        for card in cards.iter() {
            for part in card.parts.iter() {
                if !part.artwork.row_data(0).is_some_and(|art| art.has_image)
                    && !part.ingredient.image_url.is_empty()
                {
                    urls.push(part.ingredient.image_url.to_string());
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        urls.retain(|url| seen.insert(url.clone()));
        // Prioritize items and bound outstanding requests even for unusually large recipes.
        const BATCH_SIZE: usize = 96;
        let truncated = urls.len() > BATCH_SIZE;
        urls.truncate(BATCH_SIZE);
        collection.set_extra_art(urls, true);
        collection.tick(ui);
        let mut applied = false;
        for card in cards.iter() {
            if let Some(mut art) = card.artwork.row_data(0)
                && !art.has_image
                && let Some(image) = collection.cached_art(card.image_url.as_str())
            {
                art.image = image;
                art.has_image = true;
                applied = true;
                card.artwork.set_row_data(0, art);
            }
            for part in card.parts.iter() {
                if let Some(mut art) = part.artwork.row_data(0)
                    && !art.has_image
                    && let Some(image) = collection.cached_art(part.ingredient.image_url.as_str())
                {
                    art.image = image;
                    art.has_image = true;
                    applied = true;
                    part.artwork.set_row_data(0, art);
                }
                for route in part.routes.iter() {
                    if let Some(mut art) = route.artwork.row_data(0)
                        && !art.has_image
                        && let Some(image) = collection.cached_art(route.image_url.as_str())
                    {
                        art.image = image;
                        art.has_image = true;
                        applied = true;
                        route.artwork.set_row_data(0, art);
                    }
                }
            }
        }
        truncated && applied
    }

    pub(super) fn refresh_mastery_helper(&self, ui: &MainWindow, slices: &Slices, now: u64) {
        let collection = &slices.collection;
        let catalog = collection.overlay_data.catalog.as_deref();
        let mut rows = catalog.map_or_else(Vec::new, |catalog| {
            mastery_helper::query(
                &slices.mastery,
                catalog,
                collection.overlay_data.prices.as_deref(),
                crate::collection::helper_holdings(collection),
                collection
                    .craft_catalog
                    .as_ref()
                    .map(|read| read.index.as_ref()),
            )
        });
        let routes = catalog.map(|catalog| {
            mastery_helper::relics::query(
                catalog,
                collection
                    .relic_catalog
                    .as_ref()
                    .map(|read| read.index.as_ref()),
                super::relics::holdings(collection),
            )
        });
        let filter = self.mastery_helper.filter.get();
        let view = self.mastery_helper.view.get();
        let category = self.mastery_helper.category.get();
        let progress = self.mastery_helper.progress.get();
        let sort = self.mastery_helper.sort.get();
        let search_text = self.mastery_helper.search.borrow().clone();
        if ui.get_mastery_helper_search_text().as_str() != search_text {
            ui.set_mastery_helper_search_text(search_text.clone().into());
        }
        let search = search_text.trim().to_lowercase();
        rows.retain(|row| {
            matches_filters(
                row,
                routes.as_ref(),
                filter,
                view,
                category,
                progress,
                &search,
            )
        });
        let projector = collection.craft_catalog.as_ref().map(|read| {
            Projector::new(
                &read.index,
                catalog,
                crate::collection::helper_holdings(collection),
            )
        });
        sort_rows(&mut rows, sort, view, routes.as_ref(), projector.as_ref());
        let pages = rows.len().div_ceil(PAGE_SIZE).max(1);
        let page = self.mastery_helper.page.get().min(pages - 1);
        self.mastery_helper.page.set(page);
        pin_restored(
            &mut rows,
            page,
            self.mastery_helper.return_item.borrow().as_deref(),
        );
        let cards: Vec<_> = rows
            .iter()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .filter_map(|row| {
                routes.as_ref().map(|routes| {
                    let mut result = card(row, routes, projector.as_ref(), view, catalog);
                    result.parts_open = self.mastery_helper.open_parts.borrow().contains(&row.path);
                    result.details_open = self
                        .mastery_helper
                        .open_details
                        .borrow()
                        .contains(&row.path);
                    for (index, mut part) in result.parts.iter().enumerate() {
                        part.routes_open = self
                            .mastery_helper
                            .open_routes
                            .borrow()
                            .contains(&(row.path.clone(), part.path.to_string()));
                        result.parts.set_row_data(index, part);
                    }
                    result
                })
            })
            .collect();
        if !same_cards(ui.get_mastery_helper_rows(), &cards) {
            self.mastery_helper.visible_cards.borrow_mut().clear();
            ui.set_mastery_helper_rows(ModelRc::from(Rc::new(slint::VecModel::from(cards))));
        }
        let status = helper_status(slices, view, rows.len(), now);
        ui.set_mastery_helper_status(status.into());
        ui.set_mastery_helper_filter(filter);
        ui.set_mastery_helper_view(view);
        ui.set_mastery_helper_category(category);
        ui.set_mastery_helper_progress(progress);
        ui.set_mastery_helper_sort(sort);
        ui.set_mastery_helper_page_label(
            crate::view::page_range(rows.len(), page, PAGE_SIZE, "suggestion", "suggestions")
                .into(),
        );
        ui.set_mastery_helper_can_previous(page > 0);
        ui.set_mastery_helper_can_next(page + 1 < pages);
    }
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    navigation::wire(ui, state);
    prices::wire(ui, state);
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_parts_open(move |path, open| {
        if let Some(state) = weak.upgrade() {
            let mut paths = state.mastery_helper.open_parts.borrow_mut();
            if open {
                paths.insert(path.to_string());
            } else {
                paths.remove(path.as_str());
            }
            drop(paths);
            if let Some(ui) = state.ui.upgrade() {
                state.sync_mastery_quotes(&ui, &state.slices.borrow());
            }
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_details_open(move |path, open| {
        if let Some(state) = weak.upgrade() {
            let mut paths = state.mastery_helper.open_details.borrow_mut();
            if open {
                paths.insert(path.to_string());
            } else {
                paths.remove(path.as_str());
            }
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_toggle(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            ui.set_mastery_helper_open(!ui.get_mastery_helper_open());
            state.mastery_helper.page.set(0);
            navigation::refresh_for_user(&state, &ui);
        }
    });
    navigation::wire_filters(ui, state);
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_previous(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state
                .mastery_helper
                .page
                .set(state.mastery_helper.page.get().saturating_sub(1));
            navigation::refresh_for_user(&state, &ui);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_next(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state
                .mastery_helper
                .page
                .set(state.mastery_helper.page.get().saturating_add(1));
            navigation::refresh_for_user(&state, &ui);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rank_forty_row() -> Row {
        Row {
            path: "/Lotus/Weapons/Fixture".into(),
            name: "Fixture".into(),
            category: Category::Weapon,
            vehicle: false,
            state: ItemState::ToLevel,
            rank: Some(35),
            rank_complete: true,
            max_rank: 40,
            rank_cap: Some((32, true)),
            remaining: Some(500),
            in_foundry: 0,
            foundry_complete: true,
            components: None,
            estimate: Estimate::Unavailable,
        }
    }

    #[test]
    fn historical_credit_is_not_reduced_to_a_reset_copys_cap() {
        let mut row = rank_forty_row();
        let catalog = warframe_acquisition::CatalogIndex::default();
        let routes = runtime::mastery_helper::relics::query(&catalog, None, None);
        let display = card(&row, &routes, None, 0, None);
        assert!(!display.show_state && display.foundry_in_details);
        assert!(display.action.contains("owned gear"));
        let text = mastery_details(&row);
        assert!(text.contains("500 Mastery remaining"));
        assert!(text.contains("0 available at current cap"));
        assert!(text.contains("500 after additional Forma"));
        row.rank_cap = Some((36, false));
        let text = mastery_details(&row);
        assert!(text.contains("at least 100 available"));
        assert!(text.contains("additional Forma gain unknown"));
        row.rank_complete = false;
        let text = mastery_details(&row);
        assert!(text.contains("Up to 500 Mastery remaining"));
        assert!(text.contains("gain at current cap and after Forma unknown"));
    }

    #[test]
    fn legacy_voidrig_credit_keeps_the_split_conditional() {
        let mut row = rank_forty_row();
        row.name = "Voidrig".into();
        row.category = Category::Frame;
        row.rank = Some(30);
        row.remaining = Some(2000);
        let text = mastery_details(&row);
        assert!(text.contains("Up to 2000 rank-based Mastery remaining"));
        assert!(text.contains("up to 400 available at current cap"));
        assert!(text.contains("up to 1600 after additional Forma"));
        let catalog = warframe_acquisition::CatalogIndex::default();
        let routes = runtime::mastery_helper::relics::query(&catalog, None, None);
        assert!(
            card(&row, &routes, None, 0, None)
                .remaining_label
                .contains("Up to 2000")
        );
        row.rank_cap = Some((34, false));
        assert!(mastery_details(&row).contains("current-cap and Forma gains unknown"));
    }

    #[test]
    fn part_colors_use_held_evidence_not_pending_builds() {
        let catalog = warframe_acquisition::CatalogIndex::default();
        let routes = runtime::mastery_helper::relics::query(&catalog, None, None);
        let mut part = runtime::mastery_helper::MissingComponent {
            path: "fixture".into(),
            name: "Barrel".into(),
            kind: warframe_acquisition::ComponentKind::Part,
            required: 2,
            held: Some(2),
            held_complete: false,
            in_foundry: 1,
            foundry_complete: true,
            missing: Some(0),
            unit_price: None,
            tradable: true,
        };
        assert_eq!(part_card(&part, &routes, None).ingredient.availability, 1);
        part.held = Some(1);
        assert_eq!(part_card(&part, &routes, None).ingredient.availability, 0);
        part.held_complete = true;
        let card = part_card(&part, &routes, None);
        assert_eq!(card.ingredient.availability, 2);
        assert!(card.ingredient.status.contains("1 in Foundry"));
        part.held = None;
        assert_eq!(part_card(&part, &routes, None).ingredient.availability, 0);
    }

    #[test]
    fn known_tracked_cost_is_conditional_when_parent_foundry_state_is_unknown() {
        let mut row = rank_forty_row();
        row.state = ItemState::Missing;
        row.foundry_complete = false;
        row.components = Some(Vec::new());
        row.estimate = Estimate::Complete(12);
        let catalog = warframe_acquisition::CatalogIndex::default();
        let routes = runtime::mastery_helper::relics::query(&catalog, None, None);
        let card = card(&row, &routes, None, 2, None);
        assert!(card.details.contains(
            "conditional tracked market parts: 12 Platinum; prices complete for tracked parts"
        ));
    }

    #[test]
    fn crafting_requires_observed_quantities_for_all_direct_inputs() {
        let item = |path: &str, required, held| CraftItem {
            path: path.into(),
            name: path.into(),
            required,
            held,
            held_complete: false,
            pending: None,
            pending_complete: false,
        };
        let node = |held| runtime::crafting::CraftNode {
            item: item("part", 1, held),
            blueprint_held: None,
            blueprint_held_complete: false,
            recipes: Vec::new(),
            incomplete: false,
        };
        let mut branch = CraftBranch {
            blueprint: item("blueprint", 1, Some(1)),
            reusable: false,
            always_available: false,
            output: 1,
            credits: 100,
            duration_seconds: 10,
            ingredients: vec![node(Some(1)), node(Some(1))],
            incomplete: false,
        };
        assert!(!requirements_held(&branch));
        branch.ingredients = vec![node(Some(2)), node(Some(2))];
        assert!(requirements_held(&branch));
        branch.ingredients[0].incomplete = true;
        assert!(!requirements_held(&branch));
        branch.ingredients[0].incomplete = false;
        branch.blueprint.held = None;
        assert!(!requirements_held(&branch));
    }
}
