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
    selected_listing: String,
    confirmation: RemoveConfirmation,
    editor: EditorMode,
    sold_preview: Option<(u32, u32)>,
    affected_order: String,
    focus_after: Option<(String, usize)>,
    reveal_order: bool,
    updating_row: Option<usize>,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum EditorMode {
    #[default]
    Closed,
    Edit,
    Repair,
    Sold,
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
        if !ui.get_market_show_orders() {
            self.runtime
                .dispatch(runtime::selling::SellingIntent::EnsureListings);
        }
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
            let updating_row = market.updating_row.take();
            if matches!(outcome, Outcome::Done) && market.editor == EditorMode::Sold {
                market.editor = EditorMode::Closed;
                market.sold_preview = None;
                market.selected_order.clear();
            } else if matches!(outcome, Outcome::Done)
                && market.editor == EditorMode::Edit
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
        if !slices
            .market
            .listable
            .iter()
            .any(|row| *row == market.selected_listing)
        {
            market.selected_listing.clear();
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
            (&market.selected_order, &market.selected_listing),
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
        let projection = {
            let cache = self.collection.borrow();
            let project = || {
                market_orders::project(ui, slices, (&market.affected_order, result), busy, |url| {
                    cache.cached_art(url)
                })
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

    pub(super) fn tick_market_order_art(
        &self,
        ui: &MainWindow,
        cache: &mut crate::collection::CollectionView,
    ) -> bool {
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
        if sign_out {
            state.selected_order.clear();
            state.selected_listing.clear();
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
        if action == MarketAction::SearchListings {
            state.selected_listing.clear();
            drop(state);
            drop(slices);
            self.refresh(&ui, &[]);
            return;
        }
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
                let intent = Self::update_order_intent(&ui, lot, id, &mut state);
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
            MarketAction::CreateOrder
                if slices
                    .market
                    .listable
                    .iter()
                    .any(|row| *row == state.selected_listing) =>
            {
                match (
                    crate::market::positive(&ui.get_market_create_price(), MAX_ORDER_PLATINUM),
                    crate::market::positive(&ui.get_market_create_quantity(), MAX_ORDER_QUANTITY),
                ) {
                    (Some(platinum), Some(quantity)) => Some(MarketIntent::CreateOrder {
                        row_id: state.selected_listing.clone(),
                        platinum,
                        quantity,
                        visible: ui.get_market_create_visible(),
                    }),
                    _ => {
                        state.result = format!(
                            "Price must be 1–{MAX_ORDER_PLATINUM} and quantity 1–{MAX_ORDER_QUANTITY}."
                        );
                        None
                    }
                }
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
        state: &mut MarketUiState,
    ) -> Option<MarketIntent> {
        match (
            crate::market::positive(&ui.get_market_order_price(), MAX_ORDER_PLATINUM),
            crate::market::positive(&ui.get_market_order_quantity(), MAX_ORDER_QUANTITY),
        ) {
            (Some(platinum), Some(quantity))
                if lot.is_some_and(|lot| quantity.is_multiple_of(lot)) =>
            {
                Some(MarketIntent::UpdateOrder {
                    order_id: id,
                    platinum,
                    quantity,
                })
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
            MarketRowAction::Sold if row.can_sold => {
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
            MarketRowAction::ConfirmSold if row.can_sold => {
                let state = self.market.borrow();
                if state.editor != EditorMode::Sold
                    || state.selected_order != id
                    || state.sold_preview != Some((quantity, per_trade))
                {
                    drop(state);
                    self.market_select_editor(ui, &id, EditorMode::Sold, false);
                    return;
                }
                MarketIntent::CloseOrderLot {
                    order_id: id.clone(),
                    old_quantity: quantity,
                    per_trade,
                    confirm_last: quantity == per_trade,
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
    ui.on_market_select_listing(move |index| {
        if let Some(state) = weak.upgrade() {
            if state.market.borrow().pending.is_some() {
                return;
            }
            let slices = state.slices.borrow();
            if let Some(row) = state.ui.upgrade().and_then(|ui| {
                usize::try_from(index)
                    .ok()
                    .and_then(|i| ui.get_market_listings().row_data(i))
            }) {
                let id = row.id.to_string();
                if id.is_empty() || slices.market.listable.contains(&id) {
                    state.market.borrow_mut().selected_listing = id;
                }
            }
            drop(slices);
            if let Some(ui) = state.ui.upgrade() {
                state.refresh(&ui, &[]);
            }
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
