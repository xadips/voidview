mod limit;
mod wire;

pub(super) use wire::wire;

use std::rc::Rc;

use runtime::collection::CollectionIntent;
use runtime::market::{LinkState, MarketError, MarketIntent};
use runtime::selling::{Equipped, SellingIntent, SellingQuery};
use runtime::{BackendError, IntentError, IntentId, Outcome, Slices};
use slint::Model;

use super::{Page, State};
use crate::{EquippedFilter, MainWindow};

const FAVORITES_FILE: &str = "market-favorites.json";

#[derive(Default)]
pub(super) struct InventoryState {
    chips: [i32; 11],
    sort: i32,
    reverse: bool,
    crafting: bool,
    favorites: std::collections::HashSet<String>,
    recipes: std::collections::HashSet<String>,
    evidence: crate::selling::evidence::Evidence,
    evidence_epochs: Option<(u64, u64)>,
    orders_request: Option<IntentId>,
    orders_error: Option<String>,
    needs_reconciliation: bool,
    visible_keys: Vec<Option<runtime::mastery_prices::BookKey>>,
    scan_keys: Vec<runtime::mastery_prices::BookKey>,
    quotes: crate::selling::inventory::QuoteCache,
}

pub(super) fn market_failure_text(error: &IntentError) -> String {
    match error {
        IntentError::Backend(BackendError::Market(error)) => {
            runtime::market::failure_message(*error).to_owned()
        }
        error => error.to_string(),
    }
}

pub(super) fn publish_outcome_uncertain(error: &IntentError) -> bool {
    matches!(
        error,
        IntentError::Backend(BackendError::Market(
            MarketError::Unreachable | MarketError::Malformed
        )) | IntentError::Cancelled
            | IntentError::WorkerPanicked
            | IntentError::CorePanicked
            | IntentError::Shutdown
    )
}

impl InventoryState {
    pub(super) fn load(paths: Option<&platform::paths::Paths>) -> Self {
        let favorites = paths
            .and_then(|paths| std::fs::read(paths.config.join(FAVORITES_FILE)).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            favorites,
            ..Default::default()
        }
    }

    fn filters(&self, category: i32) -> crate::selling::inventory::Filters {
        let [
            stock,
            parent,
            copies,
            vault,
            listed,
            prime,
            favorite,
            ask,
            complete,
            refinement,
            ducats,
        ] = self.chips;
        crate::selling::inventory::Filters {
            category,
            stock,
            crafting: self.crafting,
            parent,
            copies,
            vault,
            listed,
            prime,
            favorite,
            ask,
            complete,
            refinement,
            ducats,
            sort: self.sort,
            reverse: self.reverse,
        }
    }

    fn publish_controls(&self, ui: &MainWindow) {
        use slint::{ModelRc, VecModel};
        if ui.get_selling_inventory_filters().iter().ne(self.chips) {
            ui.set_selling_inventory_filters(ModelRc::new(VecModel::from(self.chips.to_vec())));
        }
        ui.set_selling_inventory_filter_count(self.chips.iter().filter(|n| **n != 0).count() as i32);
        ui.set_selling_sort_index(self.sort);
        ui.set_selling_reverse(self.reverse);
        ui.set_selling_crafting(self.crafting);
    }

    fn save_favorites(&self, paths: Option<&platform::paths::Paths>) -> std::io::Result<()> {
        if let Some(paths) = paths {
            let sorted: std::collections::BTreeSet<_> = self.favorites.iter().collect();
            let stored = serde_json::to_string(&sorted)?;
            super::column_preferences::save_at(&paths.config, FAVORITES_FILE, stored)?;
        }
        Ok(())
    }
}

impl State {
    fn inventory_active(ui: &MainWindow) -> bool {
        ui.get_page() == Page::Market.index() as i32 && !ui.get_market_show_orders()
    }

    pub(super) fn reset_inventory_account(&self) {
        let mut inventory = self.inventory.borrow_mut();
        inventory.orders_request = None;
        inventory.orders_error = None;
        inventory.needs_reconciliation = false;
    }

    /// Takes the outcome of the account order read this page asked for; every other intent is
    /// the composer's or the order list's.
    pub(super) fn absorb_inventory_market_outcome(&self, id: IntentId, outcome: &Outcome) -> bool {
        if !outcome.is_final() {
            return false;
        }
        let mut inventory = self.inventory.borrow_mut();
        if inventory.orders_request != Some(id) {
            return false;
        }
        inventory.orders_request = None;
        let has_orders = self.slices.borrow().market.fetched_at.is_some();
        inventory.orders_error = match outcome {
            Outcome::Failed(error) => Some(market_failure_text(error)),
            _ if !has_orders => Some("The account orders are unavailable.".into()),
            _ => {
                inventory.needs_reconciliation = false;
                None
            }
        };
        true
    }

    pub(super) fn inventory_order_request_pending(&self) -> bool {
        self.inventory.borrow().orders_request.is_some()
    }

    fn request_inventory_orders(&self, inventory: &mut InventoryState) {
        if inventory.orders_request.is_none() && !self.market_request_pending() {
            inventory.orders_request = Some(self.runtime.dispatch(MarketIntent::RefreshOrders));
            inventory.orders_error = None;
        }
    }

    fn refresh_inventory_orders(
        &self,
        ui: &MainWindow,
        slices: &Slices,
        inventory: &mut InventoryState,
        stock_filtered: bool,
        unknown_stock: bool,
    ) {
        let account = &slices.market;
        let linked = account.link == LinkState::Linked;
        if !linked {
            inventory.orders_request = None;
            inventory.orders_error = None;
            inventory.needs_reconciliation = false;
        } else if account.fetched_at.is_some()
            && inventory.orders_request.is_none()
            && !inventory.needs_reconciliation
        {
            inventory.orders_error = None;
        } else if inventory.orders_error.is_none()
            && !inventory.needs_reconciliation
            && !ui.get_market_account_open()
        {
            self.request_inventory_orders(inventory);
        }

        let (status, retry) = if inventory.orders_request.is_some() {
            ("Loading account orders to verify stock…".to_owned(), false)
        } else if let Some(error) = &inventory.orders_error {
            (format!("Stock unknown · {error}"), linked)
        } else if stock_filtered && !linked {
            (
                "Stock unknown · Link a market account to verify committed stock.".to_owned(),
                false,
            )
        } else if stock_filtered && account.fetched_at.is_none() {
            (
                "Waiting for account orders to verify stock…".to_owned(),
                false,
            )
        } else if stock_filtered && !slices.selling.inventory_verified {
            (
                "Stock unknown · Refresh inventory to verify available holdings.".to_owned(),
                false,
            )
        } else if stock_filtered && unknown_stock {
            (
                "Stock could not be verified for some matching items.".to_owned(),
                false,
            )
        } else {
            (String::new(), false)
        };
        ui.set_selling_stock_status(status.into());
        ui.set_selling_can_retry_orders(retry && !self.market_request_pending());
    }

    pub(super) fn refresh_selling_page(&self, ui: &MainWindow, slices: &runtime::Slices, now: u64) {
        ui.set_selling_can_refresh_inventory(slices.setup.mode == runtime::AccessMode::Full);
        let active = Self::inventory_active(ui);
        let withdrawn =
            !slices.selling.inventory_verified && slices.selling.inventory_saved_at.is_none();
        if !active && !withdrawn {
            return;
        }
        if withdrawn && ui.get_selling_rows().row_count() == 0 && !active {
            return;
        }
        let mut inventory = self.inventory.borrow_mut();
        let epochs = self.epochs.get();
        let current = (
            epochs.get(runtime::SliceId::Collection),
            epochs.get(runtime::SliceId::Mastery),
        );
        if inventory.evidence_epochs != Some(current) {
            inventory.evidence = crate::selling::evidence::project(slices, &inventory.recipes);
            inventory.evidence_epochs = Some(current);
            use slint::{ModelRc, VecModel};
            ui.set_selling_recipes(ModelRc::new(VecModel::from(
                inventory
                    .evidence
                    .recipes
                    .iter()
                    .map(|recipe| recipe.name.clone().into())
                    .collect::<Vec<_>>(),
            )));
            ui.set_selling_recipe_selected(ModelRc::new(VecModel::from(
                inventory
                    .evidence
                    .recipes
                    .iter()
                    .map(|recipe| inventory.recipes.contains(&recipe.id))
                    .collect::<Vec<_>>(),
            )));
        }
        ui.set_selling_craft_status(if inventory.recipes.is_empty() {
            "Select outstanding recipes to preview the reserve.".into()
        } else {
            let reserve = if inventory.evidence.reserve_complete {
                format!(
                    "{} outstanding ingredients before holding limits",
                    inventory.evidence.reserve_known
                )
            } else if inventory.evidence.reserve_known > 0 {
                format!(
                    "{} confirmed outstanding ingredients · remaining requirements unknown",
                    inventory.evidence.reserve_known
                )
            } else {
                "Ingredient requirements unknown".to_owned()
            };
            format!(
                "{} recipes selected · {reserve}{}",
                inventory.recipes.len(),
                if inventory.crafting {
                    " · reserve applied where known"
                } else {
                    ""
                }
            )
            .into()
        });
        inventory.publish_controls(ui);
        let filters = inventory.filters(ui.get_selling_category());
        let mut page = self.selling_page.get();
        crate::selling::update_status(ui, &slices.selling, now);
        inventory.quotes.absorb(&slices.selling.public_books, now);
        let projection = crate::selling::update(
            ui,
            inventory_inputs(slices, &inventory, now),
            filters,
            &mut page,
            slices.collection.overlay_data.catalog.as_deref(),
        );
        self.selling_page.set(page);
        if active {
            self.refresh_inventory_orders(
                ui,
                slices,
                &mut inventory,
                filters.stock != 0,
                projection.unknown_stock,
            );
        }
        inventory.visible_keys = projection.keys;
        inventory.scan_keys = projection.extra_keys;
        drop(inventory);
        if active {
            self.publish_inventory_books(ui);
            self.invalidate_artwork();
        }
    }

    fn publish_inventory_books(&self, ui: &MainWindow) {
        if !Self::inventory_active(ui) {
            return;
        }
        let inventory = self.inventory.borrow();
        let start = usize::try_from(ui.get_selling_viewport_start()).unwrap_or_default();
        let size = usize::try_from(ui.get_selling_viewport_size())
            .unwrap_or_default()
            .max(8);
        let mut seen = std::collections::BTreeSet::new();
        let keys = if ui.get_market_account_open() {
            Vec::new()
        } else {
            inventory
                .visible_keys
                .iter()
                .skip(start)
                .take(size)
                .filter_map(Clone::clone)
                .chain(inventory.scan_keys.iter().cloned())
                .filter(|key| seen.insert(key.clone()))
                .take(runtime::mastery_prices::MAX_VISIBLE)
                .collect()
        };
        self.set_market_visible_books(keys);
    }

    pub(super) fn tick_inventory_art(
        &self,
        ui: &MainWindow,
        collection: &mut crate::collection::CollectionView,
    ) -> bool {
        self.publish_inventory_books(ui);
        if ui.get_market_account_open() {
            collection.set_relic_wanted(Default::default());
            collection.pause_warm();
            return false;
        }
        drive_inventory_art(
            &ui.get_selling_rows(),
            usize::try_from(ui.get_selling_viewport_start()).unwrap_or_default(),
            usize::try_from(ui.get_selling_viewport_size())
                .unwrap_or_default()
                .max(8),
            collection,
        )
    }

    fn edit_selling_query(&self, edit: impl FnOnce(&mut SellingQuery)) {
        let mut query = self.selling_query.borrow().clone();
        edit(&mut query);
        *self.selling_query.borrow_mut() = query.clone();
        self.selling_page.set(1);
        if let Some(ui) = self.ui.upgrade() {
            ui.set_selling_scroll_offset(0.0);
            ui.set_selling_duplicate_index(i32::from(query.duplicates_only));
            ui.set_selling_rank_index(query.rank.map_or(0, |rank| rank as i32 + 1));
            ui.set_selling_price_index(
                runtime::collection::MIN_PRICE_STEPS
                    .iter()
                    .position(|p| *p == query.min_platinum)
                    .unwrap_or(0) as i32,
            );
            ui.set_selling_equipped_index(match query.equipped {
                Equipped::Any => 0,
                Equipped::Equipped => 1,
                Equipped::Unequipped => 2,
            });
        }
        self.runtime.dispatch(SellingIntent::SetQuery(query));
    }
}

fn inventory_inputs<'a>(
    slices: &'a runtime::Slices,
    inventory: &'a InventoryState,
    now: u64,
) -> crate::selling::inventory::Inputs<'a> {
    let collection = &slices.collection;
    let holdings = if slices.selling.inventory_verified {
        &collection.mastery_helper_holdings
    } else {
        &collection.saved_mastery_helper_holdings
    };
    crate::selling::inventory::Inputs {
        slice: &slices.selling,
        market: &slices.market,
        evidence: &inventory.evidence,
        favorites: &inventory.favorites,
        holdings: holdings.as_ref().map(|holdings| holdings.rows.as_ref()),
        quotes: &inventory.quotes,
        now,
    }
}
/// Why a sell's price and quantity cannot be published as typed.
pub(super) enum PublishIssue {
    Invalid,
    Limit { allowed: u32, lot: u32 },
    Adjusted(u32),
}

impl PublishIssue {
    pub(super) fn message(&self) -> String {
        match self {
            Self::Invalid => "Enter a positive price and quantity within market limits.".into(),
            Self::Limit { allowed, lot } => {
                format!("Up to {allowed} verified units can be listed in lots of {lot}.")
            }
            Self::Adjusted(rounded) => {
                format!("Adjusted to {rounded} units. Review the lot and publish again.")
            }
        }
    }
}

/// Applies the lot rounding and the holding limit to a typed price and quantity. The order
/// composer publishes through this one check.
pub(super) fn check_publish(
    (lot, allowed): (u32, u32),
    price: Option<u32>,
    quantity: Option<u32>,
) -> Result<(u32, u32), PublishIssue> {
    let (Some(platinum), Some(quantity)) = (price, quantity) else {
        return Err(PublishIssue::Invalid);
    };
    let rounded = quantity / lot * lot;
    if rounded == 0 || rounded > allowed {
        return Err(PublishIssue::Limit { allowed, lot });
    }
    if rounded != quantity {
        return Err(PublishIssue::Adjusted(rounded));
    }
    Ok((platinum, rounded))
}

/// The authorized create for a collection row: a set from its components, anything else as one
/// listing. The runtime re-checks all of it.
pub(super) fn publish_intent(
    slices: &runtime::Slices,
    row_id: String,
    platinum: u32,
    quantity: u32,
    visible: bool,
) -> MarketIntent {
    if slices
        .market
        .listable_sets
        .iter()
        .any(|set| set.row_id == row_id)
    {
        MarketIntent::CreateSetOrder {
            row_id,
            platinum,
            quantity,
            visible,
        }
    } else {
        MarketIntent::CreateOrder {
            row_id,
            platinum,
            quantity,
            visible,
        }
    }
}

impl State {
    /// The lot size and holding limit for a row, or why a publish is refused right now.
    pub(super) fn sell_limit(
        &self,
        slices: &runtime::Slices,
        row_id: &str,
    ) -> Result<(u32, u32), String> {
        let inventory = self.inventory.borrow();
        if inventory.needs_reconciliation {
            return Err("Refresh account orders before posting another order.".into());
        }
        match limit::evaluate(slices, &inventory, row_id) {
            (lot, Ok(allowed)) => Ok((lot, allowed)),
            (_, Err(reason)) => Err(reason),
        }
    }

    /// After a publish whose outcome is unknown, no further order is created until the account's
    /// orders have been read again.
    pub(super) fn mark_publish_uncertain(&self) {
        let mut inventory = self.inventory.borrow_mut();
        inventory.needs_reconciliation = true;
        inventory.orders_error =
            Some("Refresh account orders to check whether the listing was created.".into());
    }
}

/// Request the rows in view in the foreground and the viewports on either side in the background.
fn drive_inventory_art(
    model: &slint::ModelRc<crate::SellingCard>,
    start: usize,
    limit: usize,
    collection: &mut crate::collection::CollectionView,
) -> bool {
    let visible: Vec<_> = model
        .iter()
        .enumerate()
        .skip(start)
        .take(limit)
        .filter(|(_, row)| !row.portrait_url.is_empty())
        .collect();
    collection.set_relic_wanted(
        visible
            .iter()
            .map(|(_, row)| row.portrait_url.to_string())
            .collect(),
    );
    let now = std::time::Instant::now();
    let mut pending = false;
    let mut blocked = false;
    for (index, mut row) in visible {
        if row.portrait.size().width > 0 {
            continue;
        }
        let url = row.portrait_url.as_str();
        if let Some(image) = collection.poll_relic_art(url) {
            row.portrait = image;
            model.set_row_data(index, row);
        } else {
            collection.request_relic_art(url, now);
            // Foreground work that could not be queued holds back speculative prefetch.
            blocked |= collection.art_unqueued(url);
            pending |= collection.art_pending(url);
        }
    }
    // One viewport on each side, nearest first, at background priority. Rows that finish
    // early are filled in so they are already on screen when scrolled to.
    let mut prefetch = Vec::new();
    let after = (start + limit)..(start + 2 * limit).min(model.row_count());
    let before = start.saturating_sub(limit)..start.min(model.row_count());
    for index in after.chain(before.rev()) {
        let Some(mut row) = model.row_data(index) else {
            continue;
        };
        if row.portrait_url.is_empty() || row.portrait.size().width > 0 {
            continue;
        }
        if let Some(image) = collection.cached_art(row.portrait_url.as_str()) {
            row.portrait = image;
            model.set_row_data(index, row);
        } else {
            prefetch.push(row.portrait_url.to_string());
        }
    }
    if blocked {
        collection.pause_warm();
    } else {
        collection.warm_only(prefetch);
    }
    pending
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SellingCard;
    use crate::collection::{ArtLoader, ArtTicket, CollectionView};
    use slint::{Model, ModelRc, VecModel};
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Ticket(Option<thumbnails::Outcome>);

    impl ArtTicket for Ticket {
        fn result(&self) -> Option<thumbnails::Outcome> {
            self.0.clone()
        }
    }

    /// Records `(url, prefetch)`; every image resolves immediately to a 1x1 pixel.
    #[derive(Default)]
    struct Recorder(Rc<RefCell<Vec<(String, bool)>>>);

    impl Recorder {
        fn ticket(
            &self,
            url: &str,
            prefetch: bool,
        ) -> Result<Box<dyn ArtTicket>, thumbnails::Error> {
            self.0.borrow_mut().push((url.to_owned(), prefetch));
            Ok(Box::new(Ticket(Some(Ok(std::sync::Arc::new(
                thumbnails::Thumbnail {
                    width: 1,
                    height: 1,
                    rgba: vec![1, 2, 3, 255],
                },
            ))))))
        }
    }

    struct Loader(Rc<RefCell<Vec<(String, bool)>>>);

    impl ArtLoader for Loader {
        fn request(&self, url: &str) -> Result<Box<dyn ArtTicket>, thumbnails::Error> {
            Recorder(self.0.clone()).ticket(url, false)
        }
        fn prefetch(&self, url: &str) -> Result<Box<dyn ArtTicket>, thumbnails::Error> {
            Recorder(self.0.clone()).ticket(url, true)
        }
    }

    fn rows(count: usize) -> ModelRc<SellingCard> {
        ModelRc::new(VecModel::from(
            (0..count)
                .map(|n| SellingCard {
                    portrait_url: if n == 3 {
                        "".into()
                    } else {
                        format!("https://art.test/{n}.png").into()
                    },
                    ..Default::default()
                })
                .collect::<Vec<_>>(),
        ))
    }

    fn loaded(model: &ModelRc<SellingCard>, index: usize) -> bool {
        model.row_data(index).unwrap().portrait.size().width > 0
    }

    #[test]
    fn rows_just_outside_the_viewport_are_prefetched_at_background_priority() {
        let requests = Rc::new(RefCell::new(Vec::new()));
        let mut collection = CollectionView::new(None);
        collection.set_test_loader(Box::new(Loader(requests.clone())));
        let model = rows(40);
        for _ in 0..6 {
            drive_inventory_art(&model, 10, 4, &mut collection);
        }
        let seen = requests.borrow();
        let foreground: Vec<_> = seen.iter().filter(|(_, bg)| !bg).collect();
        assert_eq!(foreground.len(), 4);
        assert!(
            foreground
                .iter()
                .all(|(url, _)| { (10..14).any(|n| *url == format!("https://art.test/{n}.png")) })
        );
        for n in [14, 15, 17, 6, 9] {
            assert!(
                seen.contains(&(format!("https://art.test/{n}.png"), true)),
                "row {n} was not prefetched"
            );
        }
        assert!(!seen.iter().any(|(url, _)| url.ends_with("/30.png")));
        // Prefetched neighbours are already on the rows when they scroll into view.
        assert!(
            (0..40)
                .filter(|n| *n != 3)
                .all(|n| !(6..18).contains(&n) || loaded(&model, n))
        );
        assert!(!loaded(&model, 25));
        // Scrolling reuses the cached art without asking the loader again.
        let before = seen.len();
        drop(seen);
        drive_inventory_art(&model, 14, 4, &mut collection);
        assert!(loaded(&model, 15) && loaded(&model, 17));
        assert!(
            !requests.borrow()[before..]
                .iter()
                .any(|(url, _)| url.ends_with("/15.png"))
        );
    }

    #[test]
    fn rows_without_a_url_are_never_requested_and_stay_unloaded() {
        let requests = Rc::new(RefCell::new(Vec::new()));
        let mut collection = CollectionView::new(None);
        collection.set_test_loader(Box::new(Loader(requests.clone())));
        let model = rows(8);
        for _ in 0..3 {
            drive_inventory_art(&model, 0, 8, &mut collection);
        }
        assert!(!loaded(&model, 3));
        assert!(loaded(&model, 2));
        assert!(requests.borrow().iter().all(|(url, _)| !url.is_empty()));
    }

    #[test]
    fn loaded_art_survives_other_pages_changing_the_wanted_set() {
        let requests = Rc::new(RefCell::new(Vec::new()));
        let mut collection = CollectionView::new(None);
        collection.set_test_loader(Box::new(Loader(requests.clone())));
        let model = rows(8);
        for _ in 0..3 {
            drive_inventory_art(&model, 0, 8, &mut collection);
        }
        let url = "https://art.test/2.png";
        assert!(collection.cached_art(url).is_some());
        // Relics, Collection and the tab switch all replace or clear the wanted set.
        collection.set_relic_wanted(["https://art.test/other.png".to_owned()].into());
        collection.set_relic_wanted(Default::default());
        assert!(collection.cached_art(url).is_some());
        let count = requests.borrow().len();
        let fresh = rows(8);
        drive_inventory_art(&fresh, 0, 8, &mut collection);
        assert!(loaded(&fresh, 2));
        assert_eq!(requests.borrow().len(), count);
    }

    #[test]
    fn market_favorites_round_trip_through_ui_settings() {
        let directory = tempfile::tempdir().unwrap();
        let paths = platform::paths::Paths::under(directory.path());
        let mut inventory = InventoryState::load(Some(&paths));
        assert!(inventory.favorites.is_empty());
        inventory.favorites.insert("market:prime_component".into());
        inventory.save_favorites(Some(&paths)).unwrap();
        let mut reloaded = InventoryState::load(Some(&paths));
        assert_eq!(reloaded.favorites, inventory.favorites);
        reloaded.favorites.clear();
        reloaded.save_favorites(Some(&paths)).unwrap();
        assert!(InventoryState::load(Some(&paths)).favorites.is_empty());
    }
}
