use runtime::Slices;
use runtime::market::MarketIntent;

/// A temporary presentation of a write. Runtime snapshots remain authoritative for validation.
pub(super) struct OptimisticOrder {
    pub(super) id: String,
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
    pub(super) fn from_intent(intent: &MarketIntent, slices: &Slices) -> Option<Self> {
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

    pub(super) fn apply(&self, slices: &mut Slices) {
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
