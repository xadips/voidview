use std::rc::Rc;
use std::time::Instant;

use runtime::market::{
    LinkState, MAX_ORDER_PLATINUM, MAX_ORDER_QUANTITY, MarketIntent, RemoveConfirmation,
};
use runtime::{HealthState, IntentId, Outcome, Secret, Slices};
use slint::{ComponentHandle, Model};

use super::State;
use crate::market_orders;
use crate::view::Page;
use crate::{MainWindow, MarketAction, MarketOrderCard, MarketPresence, MarketRowAction};

#[derive(Default)]
pub(super) struct MarketUiState {
    pending: Option<IntentId>,
    signing_out: bool,
    refreshing_status: bool,
    result: String,
    selected_order: String,
    confirmation: RemoveConfirmation,
    editor: EditorMode,
    sold_preview: Option<(u32, u32)>,
    affected_order: String,
    focus_after: Option<(String, usize)>,
    reveal_order: bool,
    updating_row: Option<usize>,
    optimistic: Option<OptimisticOrder>,
    previous_editor: Option<EditorMode>,
}

/// Match only unambiguous catalogue identities. Sets use their finished item;
/// component rewards use the catalogue's unique reward-to-path index.
fn buy_artwork<'a>(catalog: &'a warframe_acquisition::CatalogIndex, name: &str) -> Option<&'a str> {
    if let Some(finished) = name.strip_suffix(" Set") {
        let mut matches = catalog
            .classified_items()
            .filter(|(_, item)| item.masterable() && item.name() == finished);
        let (path, _) = matches.next()?;
        return matches
            .next()
            .is_none()
            .then(|| catalog.artwork_name(path))
            .flatten();
    }
    if let Some(path) = catalog.unique_part_path_for_reward(name) {
        return catalog.artwork_name(path);
    }
    let mut matches = catalog.items().filter(|(_, item)| item.name() == name);
    let (path, _) = matches.next()?;
    matches
        .next()
        .is_none()
        .then(|| catalog.artwork_name(path))
        .flatten()
}

#[derive(Clone, Copy, Default, PartialEq)]
enum EditorMode {
    #[default]
    Closed,
    Edit,
    Repair,
    Sold,
}

/// A temporary presentation of a write. Runtime snapshots remain authoritative for validation.
struct OptimisticOrder {
    id: String,
    change: OrderChange,
}

enum OrderChange {
    Price(u32),
    Visibility(bool),
    Quantity(u32),
    Update { platinum: u32, quantity: u32 },
    Remove,
}

impl OptimisticOrder {
    fn from_intent(intent: &MarketIntent, slices: &Slices) -> Option<Self> {
        let (id, change) = match intent {
            MarketIntent::SetOrderPrice {
                order_id, platinum, ..
            } => (order_id, OrderChange::Price(*platinum)),
            MarketIntent::MatchOrderPrice {
                order_id,
                target_platinum,
                ..
            } => (order_id, OrderChange::Price(*target_platinum)),
            MarketIntent::SetOrderVisibility {
                order_id,
                old_visible,
            } => (order_id, OrderChange::Visibility(!old_visible)),
            MarketIntent::AddOrderLot {
                order_id,
                old_quantity,
                per_trade,
            } => (
                order_id,
                OrderChange::Quantity(old_quantity.checked_add(*per_trade)?),
            ),
            MarketIntent::CloseOrderLot {
                order_id,
                old_quantity,
                per_trade,
                ..
            } => {
                let remaining = old_quantity.checked_sub(*per_trade)?;
                (
                    order_id,
                    if remaining == 0 {
                        OrderChange::Remove
                    } else {
                        OrderChange::Quantity(remaining)
                    },
                )
            }
            MarketIntent::RemoveOrder { order_id } => (order_id, OrderChange::Remove),
            MarketIntent::SetOrderQuantity { order_id } => {
                let row = slices
                    .market
                    .orders
                    .iter()
                    .find(|row| row.order_id == *order_id)?;
                let runtime::market::OrderStatus::Overshoot { owned } = row.status else {
                    return None;
                };
                (order_id, OrderChange::Quantity(owned))
            }
            MarketIntent::UpdateOrder {
                order_id,
                platinum,
                quantity,
            } => (
                order_id,
                OrderChange::Update {
                    platinum: *platinum,
                    quantity: *quantity,
                },
            ),
            _ => return None,
        };
        slices
            .market
            .orders
            .iter()
            .find(|row| row.order_id == *id)?;
        Some(Self {
            id: id.clone(),
            change,
        })
    }

    fn apply(&self, slices: &mut Slices) {
        let market = std::sync::Arc::make_mut(&mut slices.market);
        let rows = std::sync::Arc::make_mut(&mut market.orders);
        let Some(row) = rows.iter_mut().find(|row| row.order_id == self.id) else {
            return;
        };
        match self.change {
            OrderChange::Price(platinum) => row.platinum = platinum,
            OrderChange::Visibility(visible) => row.visible = visible,
            OrderChange::Quantity(quantity) => row.quantity = quantity,
            OrderChange::Update { platinum, quantity } => {
                row.platinum = platinum;
                row.quantity = quantity;
            }
            OrderChange::Remove => {
                market.orders = rows
                    .iter()
                    .filter(|row| row.order_id != self.id)
                    .cloned()
                    .collect();
                return;
            }
        }
        if matches!(
            self.change,
            OrderChange::Quantity(_) | OrderChange::Update { .. }
        ) {
            row.status = match row.status {
                runtime::market::OrderStatus::Overshoot { owned } if row.quantity <= owned => {
                    runtime::market::OrderStatus::Ok
                }
                status => status,
            };
        }
    }
}

pub(super) fn clear_market_credentials(ui: &MainWindow) {
    ui.set_market_email("".into());
    ui.set_market_password("".into());
    ui.set_market_token("".into());
}

impl State {
    pub(super) fn open_market_view(&self, ui: &MainWindow) {
        if ui.get_page() != Page::Market.index() as i32 {
            return;
        }
        self.runtime
            .dispatch(runtime::selling::SellingIntent::EnsureListings);
        self.refresh(ui, &[]);
    }

    pub(super) fn absorb_market_outcome(&self, id: IntentId, outcome: &Outcome) -> bool {
        let inventory_handled = self.absorb_inventory_market_outcome(id, outcome)
            | self.absorb_composer_outcome(id, outcome);
        let mut market = self.market.borrow_mut();
        if market.pending != Some(id) {
            return inventory_handled;
        }
        market.result = match outcome {
            Outcome::Accepted => "Working…".to_owned(),
            Outcome::Done if market.refreshing_status => String::new(),
            Outcome::Done => "Completed.".to_owned(),
            Outcome::Failed(runtime::IntentError::Backend(runtime::BackendError::Market(
                error,
            ))) => format!("Failed: {}", runtime::market::failure_message(*error)),
            Outcome::Failed(runtime::IntentError::Backend(runtime::BackendError::Refused(
                reason,
            ))) => format!("Failed: {reason}"),
            Outcome::Failed(runtime::IntentError::Denied(reason)) => {
                format!("Failed: {reason}")
            }
            Outcome::Failed(_) => "Action failed or was cancelled. Please retry.".to_owned(),
        };
        if outcome.is_final() {
            market.pending = None;
            market.optimistic = None;
            let previous_editor = market.previous_editor.take();
            if !matches!(outcome, Outcome::Done)
                && let Some(editor) = previous_editor
            {
                market.editor = editor;
            }
            let updating_row = market.updating_row.take();
            if matches!(outcome, Outcome::Done)
                && (market.editor == EditorMode::Sold || previous_editor == Some(EditorMode::Sold))
            {
                market.editor = EditorMode::Closed;
                market.sold_preview = None;
                market.selected_order.clear();
            } else if matches!(outcome, Outcome::Done)
                && let Some(index) = updating_row
            {
                market.editor = EditorMode::Closed;
                let id = std::mem::take(&mut market.selected_order);
                market.focus_after = Some((id, index));
            }
            market.signing_out = false;
        }
        true
    }

    pub(super) fn refresh_market(&self, ui: &MainWindow, slices: &Slices, now: u64) {
        if ui.get_page() != Page::Market.index() as i32 {
            return;
        }
        let mut market = self.market.borrow_mut();
        if !slices
            .market
            .orders
            .iter()
            .any(|row| row.order_id == market.selected_order)
        {
            market.selected_order.clear();
            market.confirmation.clear();
            market.editor = EditorMode::Closed;
            market.sold_preview = None;
        }
        let confirmed = market
            .confirmation
            .valid(&market.selected_order, Instant::now());
        let health = &slices.health.market;
        let result = if matches!(health.state, HealthState::Degraded | HealthState::Failed)
            && !health.message.is_empty()
            && !market.result.contains(&health.message)
        {
            if market.result.is_empty() {
                health.message.clone()
            } else {
                format!("{} · {}", market.result, health.message)
            }
        } else {
            market.result.clone()
        };
        crate::market::update(
            ui,
            &slices.market,
            &market.selected_order,
            market.pending.is_some(),
            confirmed,
            &result,
        );
        let active = ui.get_page() == Page::Market.index() as i32
            && ui.get_market_show_orders()
            && !ui.get_market_account_open();
        if !active {
            return;
        }
        self.refresh_market_orders(ui, slices, now, &mut market, &result);
    }

    fn refresh_market_orders(
        &self,
        ui: &MainWindow,
        slices: &Slices,
        now: u64,
        market: &mut MarketUiState,
        result: &str,
    ) {
        let busy = market.pending.is_some();
        let mut displayed = slices.clone();
        if let Some(optimistic) = &market.optimistic {
            optimistic.apply(&mut displayed);
        }
        let projection = {
            let cache = self.collection.borrow();
            let project = || {
                market_orders::project(
                    ui,
                    &displayed,
                    (&market.affected_order, result),
                    busy,
                    |url| cache.cached_art(url),
                )
            };
            let projection = project();
            if market.reveal_order
                && let Some(page) = projection.selected_page
                && page as i32 != ui.get_market_order_page()
            {
                ui.set_market_order_page(page as i32);
                project()
            } else {
                projection
            }
        };
        market.reveal_order = false;
        let page_size = market_orders::ORDER_PAGE_SIZE;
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
        ui.set_market_order_mode(market.editor as i32);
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
        let focus_rows = projection
            .orders
            .iter()
            .map(|row| row.id.clone())
            .collect::<Vec<_>>();
        market_orders::publish(ui, projection.orders);
        if !busy && let Some((id, previous_index)) = market.focus_after.take() {
            let same = focus_rows.iter().find(|row| row.as_str() == id);
            let target = same
                .or_else(|| focus_rows.get(previous_index.min(focus_rows.len().saturating_sub(1))))
                .cloned()
                .unwrap_or_else(|| "@search".into());
            ui.set_market_order_focus_revision(0);
            ui.set_market_order_focus_id(target.clone());
            // Repeated rows are instantiated after their model is published. Request focus on
            // the next event-loop turn so the destination exists, including after a reorder.
            let weak = ui.as_weak();
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade()
                    && ui.get_market_order_focus_id() == target
                {
                    ui.set_market_order_focus_revision(
                        ui.get_market_order_focus_revision().wrapping_add(1),
                    );
                }
            });
            if same.is_none() && result == "Completed." {
                market.result = "Order updated. It left the current results.".to_owned();
                ui.set_market_result(market.result.as_str().into());
            }
        }
        self.set_market_visible_books(projection.books);
        self.invalidate_artwork();
    }

    /// Resolve once when the selected Buy item changes; artwork loading stays on the
    /// collection loader and is polled by the normal artwork timer.
    pub(in crate::shell) fn prepare_buy_art(&self, ui: &MainWindow, item_id: &str, name: &str) {
        self.clear_buy_art(ui);
        let slices = self.slices.borrow();
        let Some(catalog) = slices.collection.overlay_data.catalog.as_deref() else {
            return;
        };
        let artwork = slices
            .selling
            .rows
            .iter()
            .find_map(|row| {
                (!item_id.is_empty() && row.listing_id == item_id)
                    .then(|| catalog.artwork_name(row.item.catalog_path()))
                    .flatten()
            })
            .or_else(|| buy_artwork(catalog, name));
        if let Some(artwork) = artwork {
            ui.set_public_listings_image_url(crate::present::artwork_url(artwork).into());
            self.invalidate_artwork();
        }
    }

    pub(in crate::shell) fn clear_buy_art(&self, ui: &MainWindow) {
        ui.set_public_listings_image_url("".into());
        ui.set_public_listings_has_image(false);
        ui.set_public_listings_image(Default::default());
        self.invalidate_artwork();
    }

    pub(super) fn tick_market_order_art(
        &self,
        ui: &MainWindow,
        cache: &mut crate::collection::CollectionView,
    ) -> bool {
        if ui.get_market_show_buy() {
            let url = ui.get_public_listings_image_url();
            cache.set_relic_wanted(
                (!url.is_empty())
                    .then(|| url.to_string())
                    .into_iter()
                    .collect(),
            );
            if url.is_empty() || ui.get_public_listings_has_image() {
                return false;
            }
            if let Some(image) = cache.poll_relic_art(url.as_str()) {
                ui.set_public_listings_image(image);
                ui.set_public_listings_has_image(true);
                return false;
            }
            cache.request_relic_art(url.as_str(), Instant::now());
            return cache.art_pending(url.as_str());
        }
        let model = ui.get_market_orders();
        cache.set_relic_wanted(
            model
                .iter()
                .filter(|row| !row.image_url.is_empty())
                .map(|row| row.image_url.to_string())
                .collect(),
        );
        let now = Instant::now();
        let mut pending = false;
        for (index, mut row) in model.iter().enumerate() {
            if row.image_url.is_empty() || row.has_image {
                continue;
            }
            let url = row.image_url.as_str();
            if let Some(image) = cache.poll_relic_art(url) {
                row.has_image = true;
                row.image = image;
                model.set_row_data(index, row);
            } else {
                cache.request_relic_art(url, now);
                pending |= cache.art_pending(url);
            }
        }
        pending
    }

    pub(super) fn market_request_pending(&self) -> bool {
        self.market.borrow().pending.is_some()
    }

    pub(super) fn market_dispatch(&self, intent: MarketIntent, sign_out: bool) -> Option<IntentId> {
        if matches!(intent, MarketIntent::RefreshOrders) && self.inventory_order_request_pending() {
            return None;
        }
        let mut state = self.market.borrow_mut();
        if state.pending.is_some() && (!sign_out || state.signing_out) {
            return None;
        }
        let changes_account = matches!(
            intent,
            MarketIntent::SignIn { .. } | MarketIntent::LinkToken { .. } | MarketIntent::SignOut
        );
        state.confirmation.clear();
        state.optimistic = if sign_out {
            None
        } else {
            OptimisticOrder::from_intent(&intent, &self.slices.borrow())
        };
        if let Some(optimistic) = &state.optimistic {
            state.affected_order = optimistic.id.clone();
            if state.editor != EditorMode::Closed {
                state.previous_editor = Some(state.editor);
                state.editor = EditorMode::Closed;
            }
        }
        if sign_out {
            state.selected_order.clear();
            state.editor = EditorMode::Closed;
            state.previous_editor = None;
            state.sold_preview = None;
            state.updating_row = None;
            state.focus_after = None;
        }
        state.refreshing_status = matches!(intent, MarketIntent::RefreshStatus);
        let id = self.runtime.dispatch(intent);
        state.pending = Some(id);
        state.signing_out = sign_out;
        state.result = "Working…".to_owned();
        drop(state);
        if let Some(ui) = self.ui.upgrade() {
            if changes_account {
                self.reset_inventory_account();
            }
            self.refresh(&ui, &[]);
        }
        Some(id)
    }

    pub(super) fn market_action(&self, action: MarketAction) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.market_credential_action(&ui, action) {
            return;
        }
        if self.market.borrow().pending.is_some() {
            return;
        }
        let slices = self.slices.borrow();
        if action == MarketAction::RefreshStatus {
            drop(slices);
            self.market_dispatch(MarketIntent::RefreshStatus, false);
            return;
        }
        if slices.market.link != LinkState::Linked {
            return;
        }
        let mut state = self.market.borrow_mut();
        let order = slices
            .market
            .orders
            .iter()
            .find(|row| row.order_id == state.selected_order);
        let id = state.selected_order.clone();
        let lot = order.and_then(market_orders::valid_lot);
        let intent = match action {
            MarketAction::RefreshOrders => Some(MarketIntent::RefreshOrders),
            MarketAction::UpdateOrder if lot.is_some() => {
                let row = ui
                    .get_market_orders()
                    .iter()
                    .position(|row| row.id.as_str() == id);
                let intent = Self::update_order_intent(&ui, lot, id, order, &mut state);
                if intent.is_some() {
                    state.updating_row = row;
                }
                intent
            }
            MarketAction::LowerOrder if order.is_some_and(market_orders::can_lower) => {
                Some(MarketIntent::SetOrderQuantity { order_id: id })
            }
            MarketAction::RemoveOrder if order.is_some() => {
                state.confirmation.begin(id, Instant::now());
                None
            }
            MarketAction::ConfirmRemove
                if order.is_some() && state.confirmation.valid(&id, Instant::now()) =>
            {
                Some(MarketIntent::RemoveOrder { order_id: id })
            }
            MarketAction::ConfirmRemove => {
                state.confirmation.clear();
                state.result = "Confirmation expired. Select remove again.".into();
                None
            }
            MarketAction::CancelRemove => {
                if state.confirmation.valid(&id, Instant::now()) {
                    state.confirmation.clear();
                } else {
                    state.selected_order.clear();
                    state.editor = EditorMode::Closed;
                    state.sold_preview = None;
                }
                None
            }
            _ => None,
        };
        drop(state);
        drop(slices);
        if let Some(intent) = intent {
            if action == MarketAction::RefreshOrders {
                self.market.borrow_mut().affected_order.clear();
            }
            self.market_dispatch(intent, false);
        } else {
            self.refresh(&ui, &[]);
        }
    }

    fn update_order_intent(
        ui: &MainWindow,
        lot: Option<u32>,
        id: String,
        order: Option<&runtime::market::OrderRow>,
        state: &mut MarketUiState,
    ) -> Option<MarketIntent> {
        match (
            crate::market::positive(&ui.get_market_order_price(), MAX_ORDER_PLATINUM),
            crate::market::positive(&ui.get_market_order_quantity(), MAX_ORDER_QUANTITY),
        ) {
            (Some(platinum), Some(quantity))
                if lot.is_some_and(|lot| quantity.is_multiple_of(lot)) =>
            {
                if let Some(order) = order.filter(|order| order.quantity == quantity) {
                    if order.platinum == platinum {
                        return None;
                    }
                    Some(MarketIntent::SetOrderPrice {
                        order_id: id,
                        old_platinum: order.platinum,
                        platinum,
                    })
                } else {
                    Some(MarketIntent::UpdateOrder {
                        order_id: id,
                        platinum,
                        quantity,
                    })
                }
            }
            (Some(_), Some(_)) => {
                state.result = format!(
                    "Quantity must be a multiple of the {}-unit lot.",
                    lot.unwrap_or_default()
                );
                None
            }
            _ => {
                state.result = format!(
                    "Price must be 1–{MAX_ORDER_PLATINUM} and quantity 1–{MAX_ORDER_QUANTITY}."
                );
                None
            }
        }
    }

    fn market_select_editor(&self, ui: &MainWindow, id: &str, mode: EditorMode, reveal: bool) {
        if self.market.borrow().pending.is_some() {
            return;
        }
        {
            let slices = self.slices.borrow();
            let Some(order) = slices.market.orders.iter().find(|row| row.order_id == id) else {
                return;
            };
            let mut state = self.market.borrow_mut();
            if state.result == "Order updated. It left the current results." {
                state.result.clear();
                state.affected_order.clear();
            }
            let mode = if matches!(mode, EditorMode::Edit | EditorMode::Sold)
                && (order.side == runtime::market::OrderSide::Buy
                    || market_orders::valid_lot(order).is_none())
            {
                if !reveal {
                    return;
                }
                state.result = if market_orders::valid_lot(order).is_none() {
                    "This order has invalid lot terms. Visibility and removal are available.".into()
                } else {
                    "Buy orders can be shown, hidden or removed here.".into()
                };
                state.affected_order = id.into();
                state.focus_after = Some((id.into(), 0));
                EditorMode::Closed
            } else {
                mode
            };
            if state.selected_order != id || state.editor != mode {
                ui.set_market_order_price(order.platinum.to_string().into());
                ui.set_market_order_quantity(order.quantity.to_string().into());
            }
            state.selected_order = id.into();
            state.reveal_order = reveal;
            state.editor = mode;
            state.sold_preview =
                (mode == EditorMode::Sold).then_some((order.quantity, order.per_trade));
            state.confirmation.clear();
        }
        if reveal
            && !ui
                .get_market_orders()
                .iter()
                .any(|row| row.id.as_str() == id)
        {
            ui.set_market_order_search("".into());
            ui.set_market_order_side(0);
            ui.set_market_order_category(0);
            ui.set_market_order_visibility(0);
            ui.set_market_order_position(0);
            ui.set_market_order_shortage(false);
            ui.set_market_order_page(0);
        }
        self.refresh(ui, &[]);
    }

    fn market_row_action(&self, ui: &MainWindow, action: MarketRowAction, row: MarketOrderCard) {
        if ui.get_page() != Page::Market.index() as i32
            || !ui.get_market_show_orders()
            || !ui.get_market_linked()
            || ui.get_market_account_open()
            || self.market.borrow().pending.is_some()
        {
            return;
        }
        let id = row.id.to_string();
        let quantity = row.quantity.max(0) as u32;
        let per_trade = row.lot.max(0) as u32;
        match action {
            MarketRowAction::Edit if !row.buy => {
                self.market_select_editor(ui, &id, EditorMode::Edit, false);
                return;
            }
            MarketRowAction::Repair if row.shortage => {
                self.market_select_editor(ui, &id, EditorMode::Repair, false);
                return;
            }
            MarketRowAction::Sold if row.can_sold && (per_trade != 1 || quantity <= 1) => {
                self.market_select_editor(ui, &id, EditorMode::Sold, false);
                return;
            }
            MarketRowAction::Remove => {
                let editing = {
                    let state = self.market.borrow();
                    state.selected_order == id && state.editor == EditorMode::Edit
                };
                // Keep the inline draft so cancelling the removal returns to it.
                if !editing {
                    self.market_select_editor(ui, &id, EditorMode::Repair, false);
                }
                if self.market.borrow().selected_order == id {
                    self.market_action(MarketAction::RemoveOrder);
                }
                return;
            }
            _ => {}
        }
        let intent = match action {
            MarketRowAction::MatchPrice if row.can_match => MarketIntent::MatchOrderPrice {
                order_id: id.clone(),
                old_platinum: row.platinum.max(0) as u32,
                old_quantity: quantity,
                old_visible: row.visible,
                side: if row.buy {
                    runtime::market::OrderSide::Buy
                } else {
                    runtime::market::OrderSide::Sell
                },
                per_trade,
                target_platinum: row.target_price.max(0) as u32,
                benchmark_id: row.benchmark_id.to_string(),
                book_key: runtime::mastery_prices::BookKey {
                    item_id: row.item_id.to_string(),
                    rank: u32::try_from(row.key_rank).ok(),
                    subtype: (!row.key_subtype.is_empty()).then(|| row.key_subtype.to_string()),
                    per_trade: u32::try_from(row.key_lot).ok(),
                },
            },
            MarketRowAction::Visibility => MarketIntent::SetOrderVisibility {
                order_id: id.clone(),
                old_visible: row.visible,
            },
            MarketRowAction::Add if row.can_add => MarketIntent::AddOrderLot {
                order_id: id.clone(),
                old_quantity: quantity,
                per_trade,
            },
            MarketRowAction::Sold | MarketRowAction::ConfirmSold if row.can_sold => {
                if action == MarketRowAction::ConfirmSold {
                    let state = self.market.borrow();
                    if state.editor != EditorMode::Sold
                        || state.selected_order != id
                        || state.sold_preview != Some((quantity, per_trade))
                    {
                        drop(state);
                        self.market_select_editor(ui, &id, EditorMode::Sold, false);
                        return;
                    }
                }
                MarketIntent::CloseOrderLot {
                    order_id: id.clone(),
                    old_quantity: quantity,
                    per_trade,
                    confirm_last: action == MarketRowAction::ConfirmSold && quantity == per_trade,
                }
            }
            _ => return,
        };
        let index = ui
            .get_market_orders()
            .iter()
            .position(|entry| entry.id == row.id);
        let Some(index) = index else { return };
        {
            let mut state = self.market.borrow_mut();
            state.affected_order = id.clone();
            state.focus_after = Some((id, index));
        }
        self.market_dispatch(intent, false);
    }

    fn market_credential_action(&self, ui: &MainWindow, action: MarketAction) -> bool {
        let missing = match action {
            MarketAction::SignIn if ui.get_market_email().trim().is_empty() => {
                Some("Enter your email.")
            }
            MarketAction::SignIn if ui.get_market_password().is_empty() => {
                Some("Enter your password.")
            }
            MarketAction::LinkToken if ui.get_market_token().trim().is_empty() => {
                Some("Enter your market token.")
            }
            _ => None,
        };
        if let Some(message) = missing
            && self.market.borrow().pending.is_none()
        {
            clear_market_credentials(ui);
            self.market.borrow_mut().result = message.to_owned();
            self.refresh(ui, &[]);
            return true;
        }
        let intent = match action {
            MarketAction::SignIn => MarketIntent::SignIn {
                email: Secret::new(ui.get_market_email().to_string()),
                password: Secret::new(ui.get_market_password().to_string()),
            },
            MarketAction::LinkToken => MarketIntent::LinkToken {
                token: Secret::new(ui.get_market_token().to_string()),
            },
            MarketAction::SignOut => MarketIntent::SignOut,
            _ => return false,
        };
        clear_market_credentials(ui);
        self.market_dispatch(intent, action == MarketAction::SignOut);
        true
    }
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_market_view_changed(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.set_market_visible_books(Vec::new());
            state.close_public_listings(&ui);
            state.open_market_view(&ui);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_market_action(move |action| {
        if let Some(state) = weak.upgrade() {
            state.market_action(action);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_market_select_order(move |id| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.market_select_editor(&ui, &id, EditorMode::Edit, true);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_market_order_query(move |reset| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            if reset {
                ui.set_market_order_page(0);
            }
            {
                let mut market = state.market.borrow_mut();
                if market.result == "Order updated. It left the current results." {
                    market.result.clear();
                    market.affected_order.clear();
                }
            }
            state.refresh(&ui, &[]);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_market_row_action(move |action, row| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.market_row_action(&ui, action, row);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_market_set_presence(move |index| {
        if let Some(state) = weak.upgrade()
            && state.slices.borrow().market.link == LinkState::Linked
        {
            let (status, auto) = match index {
                MarketPresence::Offline => (None, false),
                MarketPresence::Online => (Some(warframe_status::Presence::Online), false),
                MarketPresence::InGame => (Some(warframe_status::Presence::Ingame), false),
                MarketPresence::Invisible => (Some(warframe_status::Presence::Invisible), false),
                MarketPresence::FollowGame => (None, true),
            };
            state.market_dispatch(MarketIntent::SetPresence { status, auto }, false);
        }
    });
}

#[cfg(test)]
mod optimistic_tests {
    #[test]
    fn buy_art_resolves_sets_and_rejects_ambiguous_names() {
        let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Frame/AshPrime","name":"Ash Prime","type":"Warframe","category":"Warframes","masterable":true,"imageName":"ash.png"},
          {"uniqueName":"/Lotus/Frame/Other","name":"Duplicate","type":"Warframe","category":"Warframes","masterable":true,"imageName":"one.png"},
          {"uniqueName":"/Lotus/Frame/Another","name":"Duplicate","type":"Warframe","category":"Warframes","masterable":true,"imageName":"two.png"}
        ]"#).unwrap();
        assert_eq!(
            super::buy_artwork(&catalog, "Ash Prime Set"),
            Some("ash.png")
        );
        assert_eq!(super::buy_artwork(&catalog, "Duplicate"), None);
        assert_eq!(super::buy_artwork(&catalog, "Duplicate Set"), None);
        assert_eq!(super::buy_artwork(&catalog, "Missing"), None);
    }

    use super::*;
    use runtime::market::{OrderRow, OrderStatus};
    use std::sync::Arc;

    #[test]
    fn order_changes_project_only_the_target_and_preserve_the_snapshot() {
        let mut original = Slices::default();
        Arc::make_mut(&mut original.market).orders = vec![
            OrderRow {
                order_id: "target".into(),
                quantity: 3,
                platinum: 9,
                per_trade: 1,
                visible: true,
                status: OrderStatus::Overshoot { owned: 2 },
                ..Default::default()
            },
            OrderRow {
                order_id: "neighbour".into(),
                quantity: 4,
                platinum: 12,
                visible: true,
                ..Default::default()
            },
        ]
        .into();
        let intents = [
            (
                MarketIntent::SetOrderVisibility {
                    order_id: "target".into(),
                    old_visible: true,
                },
                Some((9, 3, false)),
            ),
            (
                MarketIntent::AddOrderLot {
                    order_id: "target".into(),
                    old_quantity: 3,
                    per_trade: 1,
                },
                Some((9, 4, true)),
            ),
            (
                MarketIntent::CloseOrderLot {
                    order_id: "target".into(),
                    old_quantity: 3,
                    per_trade: 1,
                    confirm_last: false,
                },
                Some((9, 2, true)),
            ),
            (
                MarketIntent::CloseOrderLot {
                    order_id: "target".into(),
                    old_quantity: 1,
                    per_trade: 1,
                    confirm_last: true,
                },
                None,
            ),
            (
                MarketIntent::RemoveOrder {
                    order_id: "target".into(),
                },
                None,
            ),
            (
                MarketIntent::SetOrderQuantity {
                    order_id: "target".into(),
                },
                Some((9, 2, true)),
            ),
            (
                MarketIntent::UpdateOrder {
                    order_id: "target".into(),
                    platinum: 7,
                    quantity: 2,
                },
                Some((7, 2, true)),
            ),
        ];
        for (intent, expected) in intents {
            let optimistic = OptimisticOrder::from_intent(&intent, &original).unwrap();
            let mut projected = original.clone();
            optimistic.apply(&mut projected);
            let row = projected
                .market
                .orders
                .iter()
                .find(|row| row.order_id == "target");
            assert_eq!(
                row.map(|row| (row.platinum, row.quantity, row.visible)),
                expected
            );
            assert_eq!(
                projected
                    .market
                    .orders
                    .iter()
                    .find(|row| row.order_id == "neighbour"),
                Some(&original.market.orders[1])
            );
            assert_eq!(original.market.orders[0].quantity, 3);
        }
    }
}
