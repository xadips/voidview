//! Admission and dispatch for market order operations.
use super::super::{BuyOrderRequest, OrderClose, OrderSide};
use super::{
    Arc, Ctx, Holdings, ITEMS_NOT_LOADED, IntentId, MarketBackend, MarketError, MarketState,
    Outcome, StockEvidence, Write, authorize, available_stock, can_add_lot, refused, set_stock,
    start_write, write_gate,
};

fn listing_key(listing: warframe_market::Listing<'_>) -> crate::mastery_prices::BookKey {
    crate::mastery_prices::BookKey {
        item_id: listing.item_id.to_owned(),
        rank: listing.rank,
        subtype: listing.subtype.map(str::to_owned),
        per_trade: listing.per_trade,
    }
}

fn reject_conflict(
    state: &MarketState,
    key: &crate::mastery_prices::BookKey,
    side: OrderSide,
    platinum: u32,
) -> Option<Outcome> {
    super::super::new_order_conflict(&state.rows, key, side, platinum).map(refused)
}

pub(super) struct PriceMatch {
    pub(super) order_id: String,
    pub(super) old_platinum: u32,
    pub(super) old_quantity: u32,
    pub(super) old_visible: bool,
    pub(super) side: OrderSide,
    pub(super) per_trade: u32,
    pub(super) target_platinum: u32,
    pub(super) benchmark_id: String,
    pub(super) book_key: crate::mastery_prices::BookKey,
}

pub(super) fn match_order_price(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    verified: bool,
    books: &[crate::mastery_prices::PublicBook],
    id: IntentId,
    price: PriceMatch,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    let PriceMatch {
        order_id,
        old_platinum,
        old_quantity,
        old_visible,
        side,
        per_trade,
        target_platinum,
        benchmark_id,
        book_key,
    } = price;
    if let Some(refusal) = write_gate(state, false, verified, ctx) {
        return refusal;
    }
    let Some(row) = state.rows.iter().find(|row| row.order_id == order_id) else {
        return refused("Order no longer available");
    };
    if !row.comparison_supported
        || state.rows.iter().any(|r| r.order_id.is_empty())
        || benchmark_id.is_empty()
        || row.platinum != old_platinum
        || row.quantity != old_quantity
        || row.visible != old_visible
        || row.side != side
        || row.per_trade != per_trade
        || old_platinum == target_platinum
        || per_trade == 0
    {
        return refused("Order terms changed; compare again");
    }
    let key = row.book_key();
    if key != book_key {
        return refused("Order variant changed; compare again");
    }
    let Some(book) = books
        .iter()
        .find(|book| {
            book.key == key && book.status == crate::mastery_prices::QuoteStatus::Available
        })
        .and_then(|book| book.book.as_ref())
    else {
        return refused("A fresh comparison is required");
    };
    let offer = book.competitor(row.side == OrderSide::Sell, |id| {
        state.rows.iter().any(|row| row.order_id == id)
    });
    let Some((offer_id, quote)) = offer else {
        return refused("No identifiable competitor");
    };
    if offer_id != benchmark_id || quote.price_for_lot(per_trade) != Some(target_platinum) {
        return refused("Comparison changed; compare again");
    }
    start_write(
        state,
        backend,
        id,
        order_id.clone(),
        Write::Price {
            order_id,
            platinum: target_platinum,
        },
        ctx,
    )
}

pub(super) fn set_order_price(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    verified: bool,
    id: IntentId,
    (order_id, old_platinum, platinum): (String, u32, u32),
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if let Some(refusal) = write_gate(state, false, verified, ctx) {
        return refusal;
    }
    let Some(row) = state.rows.iter().find(|row| row.order_id == order_id) else {
        return refused("Order no longer available");
    };
    if row.platinum != old_platinum {
        return refused("Order price changed; review the current price");
    }
    if !(1..=warframe_market::MAX_ORDER_PLATINUM).contains(&platinum) {
        return refused(super::super::OUT_OF_BOUNDS);
    }
    if platinum == old_platinum {
        return refused("Order price is unchanged");
    }
    start_write(
        state,
        backend,
        id,
        order_id.clone(),
        Write::Price { order_id, platinum },
        ctx,
    )
}

pub(super) fn set_order_visibility(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    verified: bool,
    id: IntentId,
    (order_id, old_visible): (String, bool),
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if let Some(refusal) = write_gate(state, false, verified, ctx) {
        return refusal;
    }
    if !state
        .rows
        .iter()
        .any(|row| row.order_id == order_id && row.visible == old_visible)
    {
        return refused("Order terms changed; refresh the order");
    }
    start_write(
        state,
        backend,
        id,
        order_id.clone(),
        Write::Visibility {
            order_id,
            visible: !old_visible,
        },
        ctx,
    )
}

pub(super) fn add_order_lot(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    holdings: Holdings<'_>,
    sets: &std::collections::HashMap<String, Result<warframe_market::MarketSet, MarketError>>,
    id: IntentId,
    (order_id, old_quantity, per_trade): (String, u32, u32),
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if let Some(refusal) = write_gate(state, true, holdings.verified, ctx) {
        return refusal;
    }
    let Some(row) = state.rows.iter().find(|row| row.order_id == order_id) else {
        return refused("Order no longer available");
    };
    if row.owned.is_none()
        || row.side != OrderSide::Sell
        || row.quantity != old_quantity
        || row.per_trade != per_trade
        || per_trade == 0
        || !old_quantity.is_multiple_of(per_trade)
    {
        return refused("Order terms changed; refresh the order");
    }
    let Some(quantity) = old_quantity
        .checked_add(per_trade)
        .filter(|q| *q <= warframe_market::MAX_ORDER_QUANTITY)
    else {
        return refused("Quantity is out of bounds");
    };
    let Some(items) = state.shared.items() else {
        return refused(ITEMS_NOT_LOADED);
    };
    if !can_add_lot(
        row,
        &state.rows,
        holdings.rows,
        &items,
        sets,
        holdings.snapshot.map(|s| s.observed_at().unix_seconds()),
    ) {
        return refused("Not enough verified unreserved inventory");
    }
    start_write(
        state,
        backend,
        id,
        order_id.clone(),
        Write::Quantity { order_id, quantity },
        ctx,
    )
}

pub(super) fn close_order_lot(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    verified: bool,
    id: IntentId,
    (order_id, old_quantity, per_trade, confirm_last): (String, u32, u32, bool),
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if let Some(refusal) = write_gate(state, false, verified, ctx) {
        return refusal;
    }
    let Some(row) = state.rows.iter().find(|row| row.order_id == order_id) else {
        return refused("Order no longer available");
    };
    if row.quantity != old_quantity
        || row.per_trade != per_trade
        || per_trade == 0
        || old_quantity < per_trade
        || !old_quantity.is_multiple_of(per_trade)
        || (old_quantity == per_trade && !confirm_last)
    {
        return refused("Order terms changed or final lot requires confirmation");
    }
    start_write(
        state,
        backend,
        id,
        order_id.clone(),
        Write::Close {
            order_id,
            quantity: per_trade,
        },
        ctx,
    )
}

pub(super) fn close_order_lots(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    verified: bool,
    id: IntentId,
    lots: Vec<OrderClose>,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if let Some(refusal) = write_gate(state, false, verified, ctx) {
        return refusal;
    }
    let mut ids = std::collections::HashSet::new();
    if lots.is_empty()
        || lots.iter().any(|lot| {
            lot.order_id.is_empty()
                || !lot.order_id.bytes().all(|byte| byte.is_ascii_hexdigit())
                || !ids.insert(&lot.order_id)
                || !state.rows.iter().any(|row| {
                    row.order_id == lot.order_id
                        && row.sale_terms() == lot.terms
                        && row.side == OrderSide::Sell
                        && row.quantity == lot.old_quantity
                        && row.per_trade == lot.per_trade
                        && (lot.per_trade == 1 || row.listing_per_trade.is_some())
                })
                || !(1..=6).contains(&lot.per_trade)
                || lot.quantity > warframe_market::MAX_ORDER_QUANTITY
                || lot.old_quantity > warframe_market::MAX_ORDER_QUANTITY
                || lot.quantity == 0
                || lot.quantity > lot.old_quantity
                || !lot.quantity.is_multiple_of(lot.per_trade)
                || !lot.old_quantity.is_multiple_of(lot.per_trade)
                || (lot.quantity == lot.old_quantity && !lot.confirm_last)
        })
    {
        return refused("Order terms changed or final lot requires confirmation");
    }
    let order_ids: Vec<_> = lots.iter().map(|lot| lot.order_id.clone()).collect();
    let Some(expected) = state.orders.as_ref().and_then(|orders| {
        lots.iter()
            .map(|lot| {
                orders
                    .iter()
                    .find(|order| order.id == lot.order_id)
                    .cloned()
            })
            .collect::<Option<Vec<_>>>()
    }) else {
        return refused("Refresh orders before making changes");
    };
    let outcome = start_write(
        state,
        backend,
        id,
        "__batch__".into(),
        Write::CloseBatch { lots, expected },
        ctx,
    );
    if outcome == Outcome::Accepted {
        state.writing_batch.insert(id, order_ids);
    }
    outcome
}

pub(super) fn remove_order(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    verified: bool,
    id: IntentId,
    order_id: String,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if let Some(refusal) = write_gate(state, false, verified, ctx) {
        return refusal;
    }
    if let Err(reason) = authorize::authorize_removal(&state.reconciled, &order_id) {
        return refused(reason);
    }
    start_write(
        state,
        backend,
        id,
        order_id.clone(),
        Write::Delete { order_id },
        ctx,
    )
}

pub(super) fn set_order_quantity(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    verified: bool,
    id: IntentId,
    order_id: String,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if let Some(refusal) = write_gate(state, true, verified, ctx) {
        return refusal;
    }
    match authorize::authorize_quantity_write(&state.reconciled, &order_id) {
        Ok(quantity) => start_write(
            state,
            backend,
            id,
            order_id.clone(),
            Write::Quantity { order_id, quantity },
            ctx,
        ),
        Err(reason) => refused(reason),
    }
}

fn check_set_update(
    state: &MarketState,
    entry: &super::super::OrderRow,
    items: &warframe_market::MarketItems,
    holdings: Holdings<'_>,
    sets: &crate::selling::SetDetails,
    quantity: u32,
    ctx: &Ctx<'_>,
) -> Option<Outcome> {
    if !super::set_listing_matches(entry, items) {
        return Some(refused("Set listing variant cannot be verified"));
    }
    if quantity > entry.quantity {
        if let Some(refusal) = write_gate(state, true, holdings.verified, ctx) {
            return Some(refusal);
        }
        let Some(Ok(details)) = sets.get(&entry.item_id) else {
            return Some(refused("Set components are not verified"));
        };
        if !super::set_order_matches(entry, details, items, None) {
            return Some(refused("Set listing variant cannot be verified"));
        }
        let other_orders: Vec<_> = state
            .rows
            .iter()
            .filter(|row| row.order_id != entry.order_id)
            .cloned()
            .collect();
        let Some((available, _)) = set_stock(
            &entry.item_id,
            details,
            holdings.rows,
            &other_orders,
            items,
            sets,
            holdings.snapshot.map(|s| s.observed_at().unix_seconds()),
        ) else {
            return Some(refused("Set components or commitments cannot be verified"));
        };
        if quantity > available {
            return Some(refused("Not enough verified unreserved inventory"));
        }
    }
    None
}

fn update_preview_order(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    id: IntentId,
    (order_id, platinum, quantity): (String, u32, u32),
    ctx: &mut Ctx<'_>,
) -> Outcome {
    let Some(entry) = state.rows.iter().find(|row| row.order_id == order_id) else {
        return refused(super::super::ORDER_NOT_HELD);
    };
    if quantity == entry.quantity {
        return start_write(
            state,
            backend,
            id,
            order_id.clone(),
            Write::Price { order_id, platinum },
            ctx,
        );
    }
    if !(1..=6).contains(&entry.per_trade)
        || !entry.quantity.is_multiple_of(entry.per_trade)
        || !quantity.is_multiple_of(entry.per_trade)
    {
        return refused("Order lot size cannot be verified");
    }
    let Some(expected) = state
        .orders
        .as_ref()
        .and_then(|orders| orders.iter().find(|order| order.id == order_id).cloned())
    else {
        return refused("Refresh orders before making changes");
    };
    start_write(
        state,
        backend,
        id,
        order_id.clone(),
        Write::Reduce((order_id, platinum, quantity, expected)),
        ctx,
    )
}

pub(super) fn update_order(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    holdings: Holdings<'_>,
    sets: &std::collections::HashMap<String, Result<warframe_market::MarketSet, MarketError>>,
    id: IntentId,
    (order_id, platinum, quantity): (String, u32, u32),
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if let Some(refusal) = write_gate(state, false, holdings.verified, ctx) {
        return refusal;
    }
    if let Err(reason) = authorize::check_bounds(platinum, quantity) {
        return refused(reason);
    }
    let Some(entry) = state.rows.iter().find(|row| row.order_id == order_id) else {
        return refused(super::super::ORDER_NOT_HELD);
    };
    if entry.side != OrderSide::Sell {
        return refused(super::super::ORDER_NOT_A_SELL);
    }
    let items = state.shared.items();
    let set = items
        .as_ref()
        .is_some_and(|items| items.set_slug(&entry.item_id).is_some());
    let non_increasing_preview = !holdings.verified
        && ctx.policy().acquire_inventory
        && holdings.snapshot.is_some()
        && quantity <= entry.quantity;
    if non_increasing_preview {
        return update_preview_order(state, backend, id, (order_id, platinum, quantity), ctx);
    } else if set {
        let items = items.as_ref().expect("identified set has a catalogue");
        if let Some(refusal) = check_set_update(state, entry, items, holdings, sets, quantity, ctx)
        {
            return refusal;
        }
    } else {
        if let Some(refusal) = write_gate(state, true, holdings.verified, ctx) {
            return refusal;
        }
        if let Err(reason) =
            authorize::authorize_update(&state.reconciled, holdings.rows, &order_id, quantity)
        {
            return refused(reason);
        }
        if quantity > entry.quantity {
            if entry.owned.is_none() {
                let outdated = holdings
                    .snapshot
                    .zip(entry.updated_at)
                    .is_some_and(|(s, updated)| s.observed_at().unix_seconds() <= updated);
                if outdated {
                    state.mark_stock_changed();
                    return refused(super::super::INVENTORY_OUTDATED);
                }
                return refused("Ownership cannot be verified");
            }
            let Some(items) = state.shared.items() else {
                return refused(ITEMS_NOT_LOADED);
            };
            let Some(row_id) = entry.row_id.as_deref() else {
                return refused("Ownership cannot be verified");
            };
            let Some(available) = available_stock(
                row_id,
                &entry.item_id,
                Some(&order_id),
                StockEvidence {
                    rows: holdings.rows,
                    orders: &state.rows,
                    items: &items,
                    sets,
                    observed_at: holdings.snapshot.map(|s| s.observed_at().unix_seconds()),
                },
            ) else {
                return refused("Existing order commitments cannot be verified");
            };
            if quantity > available {
                return refused("Not enough verified unreserved inventory");
            }
        }
    }
    start_write(
        state,
        backend,
        id,
        order_id.clone(),
        Write::Update {
            order_id,
            platinum,
            quantity,
        },
        ctx,
    )
}

pub(super) fn create_set_order(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    holdings: Holdings<'_>,
    sets: &std::collections::HashMap<String, Result<warframe_market::MarketSet, MarketError>>,
    id: IntentId,
    (row_id, platinum, quantity, visible): (String, u32, u32, bool),
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if let Some(refusal) = write_gate(state, true, holdings.verified, ctx) {
        return refusal;
    }
    if let Err(reason) = authorize::check_bounds(platinum, quantity) {
        return refused(reason);
    }
    let Some(items) = state.shared.items() else {
        return refused(ITEMS_NOT_LOADED);
    };
    let Some(path) = row_id.strip_suffix("#set") else {
        return refused("Invalid set identity");
    };
    let Some(listing) = items.set_listing(path) else {
        return refused("Invalid set identity");
    };
    if let Some(refusal) = reject_conflict(state, &listing_key(listing), OrderSide::Sell, platinum)
    {
        return refusal;
    }
    let Some(Ok(set)) = sets.get(listing.item_id) else {
        return refused("Set components are not verified");
    };
    let Some((available, _)) = set_stock(
        listing.item_id,
        set,
        holdings.rows,
        &state.rows,
        &items,
        sets,
        holdings.snapshot.map(|s| s.observed_at().unix_seconds()),
    ) else {
        return refused("Set components or commitments cannot be verified");
    };
    if quantity > available {
        return refused("Not enough verified unreserved inventory");
    }
    let write = Write::CreateSet {
        path: path.to_owned(),
        platinum,
        quantity,
        visible,
        items,
    };
    start_write(state, backend, id, String::new(), write, ctx)
}

pub(super) fn create_order(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    holdings: Holdings<'_>,
    sets: &std::collections::HashMap<String, Result<warframe_market::MarketSet, MarketError>>,
    id: IntentId,
    (row_id, platinum, quantity, visible): (String, u32, u32, bool),
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if let Some(refusal) = write_gate(state, true, holdings.verified, ctx) {
        return refusal;
    }
    if let Err(reason) = authorize::check_bounds(platinum, quantity) {
        return refused(reason);
    }
    let Some(items) = state.shared.items() else {
        return refused(ITEMS_NOT_LOADED);
    };
    let (listing, at_max) =
        match authorize::authorize_sell(&items, holdings.rows, &row_id, quantity) {
            Ok(result) => result,
            Err(reason) => return refused(reason),
        };
    if let Some(refusal) = reject_conflict(state, &listing_key(listing), OrderSide::Sell, platinum)
    {
        return refusal;
    }
    let item_id = listing.item_id.to_owned();
    let Some(available) = available_stock(
        &row_id,
        &item_id,
        None,
        StockEvidence {
            rows: holdings.rows,
            orders: &state.rows,
            items: &items,
            sets,
            observed_at: holdings.snapshot.map(|s| s.observed_at().unix_seconds()),
        },
    ) else {
        return refused("Existing order commitments cannot be verified");
    };
    if quantity > available {
        return refused("Not enough verified unreserved inventory");
    }
    let write = Write::Create {
        row_id,
        at_max,
        platinum,
        quantity,
        visible,
        items,
    };
    start_write(state, backend, id, String::new(), write, ctx)
}

/// Explicit orders do not depend on owned inventory; the item table vets their identity.
pub(super) fn create_manual_order(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    id: IntentId,
    order: BuyOrderRequest,
    side: OrderSide,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if let Some(refusal) = write_gate(state, false, false, ctx) {
        return refusal;
    }
    if let Err(reason) = authorize::check_bounds(order.platinum, order.quantity) {
        return refused(reason);
    }
    let Some(items) = state.shared.items() else {
        return refused(ITEMS_NOT_LOADED);
    };
    if let Err(reason) = authorize::authorize_manual_order(
        &items,
        &order.item_id,
        order.rank,
        order.subtype.as_deref(),
        order.per_trade,
        order.quantity,
    ) {
        return refused(reason);
    }
    let key = crate::mastery_prices::BookKey {
        item_id: order.item_id.clone(),
        rank: order.rank,
        subtype: order.subtype.clone(),
        per_trade: order.per_trade,
    };
    if let Some(refusal) = reject_conflict(state, &key, side, order.platinum) {
        return refusal;
    }
    let write = Write::CreateManual {
        side,
        item_id: order.item_id,
        rank: order.rank,
        subtype: order.subtype,
        per_trade: order.per_trade,
        platinum: order.platinum,
        quantity: order.quantity,
        visible: order.visible,
    };
    start_write(state, backend, id, String::new(), write, ctx)
}
