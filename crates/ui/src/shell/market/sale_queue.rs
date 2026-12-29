use runtime::Slices;
use runtime::market::{LinkState, MarketIntent, OrderRow, OrderSide};

#[derive(Default)]
pub(super) struct SaleQueue {
    pub entries: Vec<Sale>,
    pub timer: slint::Timer,
    pub account: u64,
    pub profile: u64,
    pub sending: bool,
}

pub(super) struct Sale {
    pub original: OrderRow,
    pub quantity: u32,
}

impl SaleQueue {
    pub fn valid(&self, slices: &Slices) -> bool {
        slices.market.link == LinkState::Linked
            && slices.market.account_generation == self.account
            && slices.data.profile.generation == self.profile
            && self.entries.iter().all(|sale| {
                slices.market.orders.iter().any(|row| {
                    let old = &sale.original;
                    row.order_id == old.order_id
                        && row.item_id == old.item_id
                        && row.side == OrderSide::Sell
                        && row.quantity == old.quantity
                        && row.per_trade == old.per_trade
                        && row.listing_per_trade == old.listing_per_trade
                        && row.platinum == old.platinum
                        && row.visible == old.visible
                        && row.rank == old.rank
                        && row.subtype == old.subtype
                })
            })
    }

    pub fn apply(&self, slices: &mut Slices) {
        if self.entries.is_empty() {
            return;
        }
        let market = std::sync::Arc::make_mut(&mut slices.market);
        let rows = std::sync::Arc::make_mut(&mut market.orders);
        for sale in &self.entries {
            if let Some(row) = rows
                .iter_mut()
                .find(|row| row.order_id == sale.original.order_id)
            {
                row.quantity = sale.original.quantity.saturating_sub(sale.quantity);
                if matches!(row.status, runtime::market::OrderStatus::Overshoot { owned } if row.quantity <= owned)
                {
                    row.status = runtime::market::OrderStatus::Ok;
                }
            }
        }
        market.orders = rows
            .iter()
            .filter(|row| row.quantity != 0)
            .cloned()
            .collect();
    }
}

use super::{EditorMode, State};
use crate::{MainWindow, MarketOrderCard};
use slint::Model;
use std::rc::Rc;

impl State {
    pub(super) fn queue_sale(
        self: &Rc<Self>,
        ui: &MainWindow,
        row: &MarketOrderCard,
        confirmed: bool,
    ) {
        let quantity = row.quantity.max(0) as u32;
        let lot = row.lot.max(0) as u32;
        if lot == 0 || quantity < lot || (quantity == lot && !confirmed) {
            return;
        }
        // A callback carries the exact terms shown when it was clicked. Ignore stale callbacks.
        if !ui.get_market_orders().iter().any(|current| {
            current.id == row.id
                && current.quantity == row.quantity
                && current.lot == row.lot
                && current.can_sold
        }) {
            return;
        }
        let slices = self.slices.borrow();
        let Some(original) = slices
            .market
            .orders
            .iter()
            .find(|order| order.order_id == row.id.as_str())
            .cloned()
        else {
            return;
        };
        let mut state = self.market.borrow_mut();
        if state.pending.is_some()
            || (state.selected_order == row.id.as_str() && state.editor == EditorMode::Edit)
            || (!state.sales.entries.is_empty() && !state.sales.valid(&slices))
        {
            return;
        }
        let already_queued = state
            .sales
            .entries
            .iter()
            .find(|sale| sale.original.order_id == original.order_id)
            .map_or(0, |sale| sale.quantity);
        if original.per_trade != lot
            || original.quantity.checked_sub(already_queued) != Some(quantity)
        {
            return;
        }
        if state.sales.entries.is_empty() {
            state.sales.account = slices.market.account_generation;
            state.sales.profile = slices.data.profile.generation;
        }
        if let Some(sale) = state
            .sales
            .entries
            .iter_mut()
            .find(|sale| sale.original.order_id == original.order_id)
        {
            sale.quantity += lot;
        } else {
            state.sales.entries.push(Sale {
                original,
                quantity: lot,
            });
        }
        let weak = Rc::downgrade(self);
        state.sales.timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_secs(10),
            move || {
                if let Some(state) = weak.upgrade() {
                    state.send_sales();
                }
            },
        );
        if state.selected_order == row.id.as_str() && state.editor == EditorMode::Sold {
            state.editor = EditorMode::Closed;
            state.sold_preview = None;
            state.selected_order.clear();
        }
        drop(state);
        drop(slices);
        self.refresh(ui, &[]);
    }

    pub(super) fn send_sales(&self) {
        let mut state = self.market.borrow_mut();
        if state.sales.entries.is_empty() || state.sales.sending || state.pending.is_some() {
            return;
        }
        if !state.sales.valid(&self.slices.borrow()) {
            state.sales = SaleQueue::default();
            state.result = "Queued sales cancelled because the account or order changed.".into();
            drop(state);
            if let Some(ui) = self.ui.upgrade() {
                self.refresh(&ui, &[]);
            }
            return;
        }
        let lots = state
            .sales
            .entries
            .iter()
            .map(|sale| runtime::market::OrderClose {
                order_id: sale.original.order_id.clone(),
                old_quantity: sale.original.quantity,
                per_trade: sale.original.per_trade,
                quantity: sale.quantity,
                confirm_last: sale.quantity == sale.original.quantity,
            })
            .collect();
        state.sales.timer.stop();
        state.affected_order.clear();
        state.sales.sending = true;
        drop(state);
        self.market_dispatch(MarketIntent::CloseOrderLots { lots }, false);
    }

    pub(super) fn cancel_sales(&self) {
        let mut state = self.market.borrow_mut();
        if state.sales.sending {
            return;
        }
        state.sales = SaleQueue::default();
        state.result = "Queued sales cancelled.".into();
        drop(state);
        if let Some(ui) = self.ui.upgrade() {
            self.refresh(&ui, &[]);
        }
    }
}

impl State {
    pub(in crate::shell) fn market_request_pending(&self) -> bool {
        let state = self.market.borrow();
        state.pending.is_some() || !state.sales.entries.is_empty()
    }
}

impl State {
    pub(super) fn clear_market_draft_fields(&self, ui: &MainWindow) {
        *self.public_listings.borrow_mut() = None;
        ui.set_public_listings_open(false);
        ui.set_public_listings_price("".into());
        ui.set_public_listings_quantity("".into());
        ui.set_market_order_price("".into());
        ui.set_market_order_quantity("".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::market::OrderStatus;
    use std::sync::Arc;

    #[test]
    fn queue_scope_terms_and_projection_are_checked() {
        let original = OrderRow {
            order_id: "one".into(),
            item_id: "item".into(),
            side: OrderSide::Sell,
            quantity: 3,
            per_trade: 1,
            platinum: 10,
            visible: true,
            status: OrderStatus::Overshoot { owned: 2 },
            ..Default::default()
        };
        let mut slices = Slices::default();
        let market = Arc::make_mut(&mut slices.market);
        market.link = LinkState::Linked;
        market.account_generation = 4;
        market.orders = vec![original.clone()].into();
        Arc::make_mut(&mut slices.data).profile.generation = 5;
        let queue = SaleQueue {
            entries: vec![Sale {
                original,
                quantity: 1,
            }],
            account: 4,
            profile: 5,
            ..Default::default()
        };
        assert!(queue.valid(&slices));
        let mut projected = slices.clone();
        queue.apply(&mut projected);
        assert_eq!(projected.market.orders[0].quantity, 2);
        assert_eq!(projected.market.orders[0].status, OrderStatus::Ok);
        assert_eq!(slices.market.orders[0].quantity, 3);
        Arc::make_mut(&mut slices.data).profile.generation += 1;
        assert!(!queue.valid(&slices));
        Arc::make_mut(&mut slices.data).profile.generation = 5;
        Arc::make_mut(&mut slices.market).account_generation += 1;
        assert!(!queue.valid(&slices));
        Arc::make_mut(&mut slices.market).account_generation = 4;
        Arc::make_mut(&mut Arc::make_mut(&mut slices.market).orders)[0].quantity = 2;
        assert!(!queue.valid(&slices));
    }
}
