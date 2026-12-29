//! Market intent admission and worker dispatch.
mod orders;

use super::{
    Arc, BackendHealth, Ctx, Failure, Finished, HealthState, Holdings, ITEMS_NOT_LOADED,
    IntentError, IntentId, LinkState, MarketBackend, MarketError, MarketIntent, MarketState,
    MarketToken, NEEDS_FULL_ACCESS, NEEDS_VERIFIED_INVENTORY, NO_ACCOUNT, NOT_LINKED, ORDER_BUSY,
    OrderSide, Outcome, PanicDetails, Secret, Ticket, Write, authorize, market_failure, refused,
    set_presence, sign_in, verify_token,
};
use orders::{
    PriceMatch, add_order_lot, close_order_lot, close_order_lots, create_manual_order,
    create_order, create_set_order, match_order_price, remove_order, set_order_price,
    set_order_quantity, set_order_visibility, update_order,
};

pub(crate) fn handle(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    holdings: Holdings<'_>,
    public: (
        &[crate::mastery_prices::PublicBook],
        &std::collections::HashMap<String, Result<warframe_market::MarketSet, MarketError>>,
    ),
    id: IntentId,
    intent: MarketIntent,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    let (books, sets) = public;
    let verified = holdings.verified;
    match intent {
        intent @ (MarketIntent::RefreshStatus
        | MarketIntent::SignIn { .. }
        | MarketIntent::LinkToken { .. }
        | MarketIntent::SignOut
        | MarketIntent::RefreshOrders
        | MarketIntent::SetPresence { .. }) => account_intent(state, backend, id, intent, ctx),
        MarketIntent::MatchOrderPrice {
            order_id,
            old_platinum,
            old_quantity,
            old_visible,
            side,
            per_trade,
            target_platinum,
            benchmark_id,
            book_key,
        } => match_order_price(
            state,
            backend,
            verified,
            books,
            id,
            PriceMatch {
                order_id,
                old_platinum,
                old_quantity,
                old_visible,
                side,
                per_trade,
                target_platinum,
                benchmark_id,
                book_key,
            },
            ctx,
        ),
        intent @ (MarketIntent::SetOrderPrice { .. }
        | MarketIntent::SetOrderVisibility { .. }
        | MarketIntent::SetOrderQuantity { .. }) => {
            direct_order_intent(state, backend, verified, id, intent, ctx)
        }
        MarketIntent::AddOrderLot {
            order_id,
            old_quantity,
            per_trade,
        } => add_order_lot(
            state,
            backend,
            holdings,
            sets,
            id,
            (order_id, old_quantity, per_trade),
            ctx,
        ),
        intent @ (MarketIntent::CloseOrderLot { .. } | MarketIntent::CloseOrderLots { .. }) => {
            close_intent(state, backend, verified, id, intent, ctx)
        }
        MarketIntent::RemoveOrder { order_id } => {
            remove_order(state, backend, verified, id, order_id, ctx)
        }
        MarketIntent::UpdateOrder {
            order_id,
            platinum,
            quantity,
        } => update_order(
            state,
            backend,
            holdings,
            sets,
            id,
            (order_id, platinum, quantity),
            ctx,
        ),
        MarketIntent::CreateSetOrder {
            row_id,
            platinum,
            quantity,
            visible,
        } => create_set_order(
            state,
            backend,
            holdings,
            sets,
            id,
            (row_id, platinum, quantity, visible),
            ctx,
        ),
        MarketIntent::CreateBuyOrder(order) => {
            create_manual_order(state, backend, id, order, OrderSide::Buy, ctx)
        }
        MarketIntent::CreateManualSellOrder(order) => {
            create_manual_order(state, backend, id, order, OrderSide::Sell, ctx)
        }
        MarketIntent::CreateOrder {
            row_id,
            platinum,
            quantity,
            visible,
        } => create_order(
            state,
            backend,
            holdings,
            sets,
            id,
            (row_id, platinum, quantity, visible),
            ctx,
        ),
    }
}

fn close_intent(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    verified: bool,
    id: IntentId,
    intent: MarketIntent,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    match intent {
        MarketIntent::CloseOrderLot {
            order_id,
            old_quantity,
            per_trade,
            confirm_last,
        } => close_order_lot(
            state,
            backend,
            verified,
            id,
            (order_id, old_quantity, per_trade, confirm_last),
            ctx,
        ),
        MarketIntent::CloseOrderLots { lots } => {
            close_order_lots(state, backend, verified, id, lots, ctx)
        }
        _ => unreachable!("only close intents are dispatched here"),
    }
}

/// Dispatches direct edits to the terms of an existing order.
fn direct_order_intent(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    verified: bool,
    id: IntentId,
    intent: MarketIntent,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    match intent {
        MarketIntent::SetOrderPrice {
            order_id,
            old_platinum,
            platinum,
        } => set_order_price(
            state,
            backend,
            verified,
            id,
            (order_id, old_platinum, platinum),
            ctx,
        ),
        MarketIntent::SetOrderVisibility {
            order_id,
            old_visible,
        } => set_order_visibility(state, backend, verified, id, (order_id, old_visible), ctx),
        MarketIntent::SetOrderQuantity { order_id } => {
            set_order_quantity(state, backend, verified, id, order_id, ctx)
        }
        _ => unreachable!("only direct order edits are routed here"),
    }
}

/// Runs the intents that concern the account and its connection rather than a particular order.
fn account_intent(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    id: IntentId,
    intent: MarketIntent,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    match intent {
        MarketIntent::RefreshStatus => refresh_status(state, backend, id, ctx),
        MarketIntent::SignIn { email, password } => {
            sign_in_account(state, backend, id, ctx, email, password)
        }
        MarketIntent::LinkToken { token } => link_token(state, backend, id, ctx, token),
        MarketIntent::SignOut => sign_out(state, backend, id, ctx),
        MarketIntent::RefreshOrders => refresh_orders(state, backend, id, ctx),
        MarketIntent::SetPresence { status, auto } => {
            set_presence(state, backend, id, status, auto, ctx)
        }
        _ => unreachable!("only account intents are routed here"),
    }
}

fn refresh_status(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    id: IntentId,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if state.signed_out || state.is_clearing() {
        return Outcome::Done;
    }
    let Some(generation) = state.account_generation else {
        return market_failure(MarketError::Unauthorized);
    };
    state.spawn(
        backend,
        ctx,
        "market-status",
        id,
        PanicDetails {
            generation: Some(generation),
            ..PanicDetails::default()
        },
        move |work| Finished::Status {
            intent: id,
            generation: work.generation,
            result: work.token().map(|token| token.is_some()),
        },
    )
}

fn sign_in_account(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    id: IntentId,
    ctx: &mut Ctx<'_>,
    email: Secret,
    password: Secret,
) -> Outcome {
    if email.expose().trim().is_empty() || password.expose().is_empty() {
        return market_failure(MarketError::Rejected);
    }
    state.spawn(
        backend,
        ctx,
        "market-sign-in",
        id,
        PanicDetails::default(),
        move |work| {
            let initial_generation = work.generation;
            let attempted_generation = Arc::clone(&work.panic_generation);
            let signed = sign_in(&work.unbound_transport(), email.expose(), password.expose());
            let result = signed
                .map_err(Failure::from)
                .and_then(|token| work.link(&token));
            Finished::Linked {
                intent: id,
                result,
                initial_generation,
                attempted_generation,
            }
        },
    )
}

fn link_token(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    id: IntentId,
    ctx: &mut Ctx<'_>,
    token: Secret,
) -> Outcome {
    if token.expose().trim().is_empty() {
        return market_failure(MarketError::Rejected);
    }
    state.spawn(
        backend,
        ctx,
        "market-link",
        id,
        PanicDetails::default(),
        move |work| {
            let initial_generation = work.generation;
            let attempted_generation = Arc::clone(&work.panic_generation);
            let pasted = MarketToken::new(token.expose().to_owned());
            let verified = verify_token(&work.unbound_transport(), &pasted);
            let result = verified
                .map_err(Failure::from)
                .and_then(|verified| work.link(&verified));
            Finished::Linked {
                intent: id,
                result,
                initial_generation,
                attempted_generation,
            }
        },
    )
}

fn refresh_orders(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    id: IntentId,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if state.signed_out || state.is_clearing() {
        return Outcome::Done;
    }
    let Some(generation) = state.account_generation else {
        return market_failure(MarketError::Unauthorized);
    };
    let recover_identity = backend.recover_account_identity() && !state.identity_recovery_attempted;
    state.identity_recovery_attempted = true;
    let ticket = state.ticket(generation);
    state.spawn(
        backend,
        ctx,
        "market-orders",
        id,
        PanicDetails {
            read_seq: Some(ticket.seq),
            generation: Some(generation),
            ..PanicDetails::default()
        },
        move |work| Finished::Read {
            intent: id,
            recover_identity,
            ticket: Ticket {
                generation: work.generation,
                ..ticket
            },
            result: work.read(recover_identity),
        },
    )
}

pub(super) fn set_listing_matches(
    row: &super::OrderRow,
    items: &warframe_market::MarketItems,
) -> bool {
    row.comparison_supported
        && row.per_trade == 1
        && items
            .catalog_path(&row.item_id)
            .and_then(|path| items.set_listing(path))
            .is_some_and(|listing| {
                listing.item_id == row.item_id
                    && listing.rank == row.rank
                    && listing.subtype == row.subtype.as_deref()
                    && listing.per_trade == row.listing_per_trade
            })
}

type SetStock = (u32, Vec<(String, u32, u32)>);

pub(super) fn set_stock(
    set_id: &str,
    set: &warframe_market::MarketSet,
    rows: &[crate::collection::CollectionRow],
    orders: &[super::OrderRow],
    items: &warframe_market::MarketItems,
    sets: &std::collections::HashMap<String, Result<warframe_market::MarketSet, MarketError>>,
    observed_at: Option<i64>,
) -> Option<SetStock> {
    if set.members.is_empty() {
        return None;
    }
    let ambassador = items.set_slug(set_id) == Some("ambassador_set")
        && items.catalog_path(set_id)
            == Some("/Lotus/Weapons/Corpus/LongGuns/CrpArSniper/CrpArSniperRifle");
    if ambassador && !items.ambassador_blueprint_members(set) {
        return None;
    }
    let mut copies = u32::MAX;
    let mut components = Vec::new();
    for member in &set.members {
        if member.quantity == 0 {
            return None;
        }
        let mut matching = rows.iter().filter(|row| {
            items
                .listing_for(&row.id, super::reconcile::at_max_rank(items, row))
                .is_some_and(|listing| {
                    listing.item_id == member.item_id
                        && listing.rank.is_none()
                        && (listing.subtype.is_none()
                            || (ambassador && listing.subtype == Some("blueprint")))
                })
        });
        let row = matching.next()?;
        if matching.next().is_some() {
            return None;
        }
        let available = available_stock(
            &row.id,
            &member.item_id,
            None,
            StockEvidence {
                rows,
                orders,
                items,
                sets,
                observed_at,
            },
        )?;
        copies = copies.min(available / member.quantity);
        components.push((row.id.clone(), member.quantity, available));
    }
    Some((copies, components))
}

pub(super) fn set_commitment(
    row: &crate::collection::CollectionRow,
    rows: &[crate::collection::CollectionRow],
    orders: &[super::OrderRow],
    items: &warframe_market::MarketItems,
    sets: &std::collections::HashMap<String, Result<warframe_market::MarketSet, MarketError>>,
    observed_at: Option<i64>,
) -> Option<u64> {
    let observed_at = observed_at?;
    let listing = items.holding_listing(&row.id)?;
    if rows
        .iter()
        .filter(|other| {
            items.holding_listing(&other.id).is_some_and(|candidate| {
                candidate.item_id == listing.item_id
                    && candidate.rank == listing.rank
                    && candidate.subtype == listing.subtype
            })
        })
        .count()
        != 1
    {
        return None;
    }
    let mut reserved = 0u64;
    for order in orders
        .iter()
        .filter(|order| order.side == super::OrderSide::Sell)
    {
        if order.order_id.is_empty() || items.name(&order.item_id).is_none() {
            return None;
        }
        if items.set_slug(&order.item_id).is_some() {
            let set = sets.get(&order.item_id)?.as_ref().ok()?;
            if listing.rank.is_none()
                && let Some(member) = set
                    .members
                    .iter()
                    .find(|member| member.item_id == listing.item_id)
            {
                if !set_order_matches(order, set, items, listing.subtype) {
                    return None;
                }
                if !order.comparison_supported
                    || order
                        .updated_at
                        .is_none_or(|updated| observed_at <= updated)
                {
                    return None;
                }
                reserved = reserved.checked_add(
                    u64::from(order.quantity).checked_mul(u64::from(member.quantity))?,
                )?;
            }
        }
    }
    Some(reserved)
}

// Only the explicitly verified Ambassador set admits typed component commitments.
// A different or missing order dimension is unknown, never free stock.
pub(super) fn set_order_matches(
    order: &super::OrderRow,
    set: &warframe_market::MarketSet,
    items: &warframe_market::MarketItems,
    component_subtype: Option<&str>,
) -> bool {
    if items.ambassador_blueprint_members(set) {
        let Some(path) = items.catalog_path(&order.item_id) else {
            return false;
        };
        return items.set_listing(path).is_some_and(|listing| {
            listing.item_id == order.item_id
                && listing.subtype == Some("blueprint")
                && order.subtype.as_deref() == Some("blueprint")
                && (component_subtype.is_none() || component_subtype == Some("blueprint"))
        });
    }
    order.subtype.is_none() && component_subtype.is_none()
}

struct StockEvidence<'a> {
    rows: &'a [crate::collection::CollectionRow],
    orders: &'a [super::OrderRow],
    items: &'a warframe_market::MarketItems,
    sets: &'a std::collections::HashMap<String, Result<warframe_market::MarketSet, MarketError>>,
    observed_at: Option<i64>,
}

fn available_stock(
    row_id: &str,
    item_id: &str,
    exclude: Option<&str>,
    evidence: StockEvidence<'_>,
) -> Option<u32> {
    let StockEvidence {
        rows,
        orders,
        items,
        sets,
        observed_at,
    } = evidence;
    let observed_at = observed_at?;
    let mut available = listable_count(rows.iter().find(|row| row.id == row_id)?)?;
    for order in orders
        .iter()
        .filter(|o| o.side == super::OrderSide::Sell && Some(o.order_id.as_str()) != exclude)
    {
        if order.order_id.is_empty() || items.name(&order.item_id).is_none() {
            return None;
        }
        if items.set_slug(&order.item_id).is_some() {
            let set = sets.get(&order.item_id)?.as_ref().ok()?;
            if let Some(member) = set.members.iter().find(|member| member.item_id == item_id) {
                let subtype = items.holding_listing(row_id)?.subtype;
                if !set_order_matches(order, set, items, subtype) {
                    return None;
                }
                if !order.comparison_supported
                    || order
                        .updated_at
                        .is_none_or(|updated| observed_at <= updated)
                {
                    return None;
                }
                available = available.saturating_sub(order.quantity.checked_mul(member.quantity)?);
            }
        } else if order.item_id == item_id {
            if !order.comparison_supported {
                return None;
            }
            if order.row_id.as_deref()? != row_id {
                continue;
            }
            if order
                .updated_at
                .is_none_or(|updated| observed_at <= updated)
            {
                return None;
            }
            available = available.saturating_sub(order.quantity);
        }
    }
    Some(available)
}

pub(super) fn can_add_lot(
    row: &super::OrderRow,
    orders: &[super::OrderRow],
    rows: &[crate::collection::CollectionRow],
    items: &warframe_market::MarketItems,
    sets: &std::collections::HashMap<String, Result<warframe_market::MarketSet, MarketError>>,
    observed_at: Option<i64>,
) -> bool {
    if row.side != super::OrderSide::Sell
        || row.owned.is_none()
        || !row.comparison_supported
        || row.per_trade == 0
        || !row.quantity.is_multiple_of(row.per_trade)
    {
        return false;
    }
    let Some(quantity) = row
        .quantity
        .checked_add(row.per_trade)
        .filter(|q| *q <= warframe_market::MAX_ORDER_QUANTITY)
    else {
        return false;
    };
    let Some(row_id) = row.row_id.as_deref() else {
        return false;
    };
    available_stock(
        row_id,
        &row.item_id,
        Some(&row.order_id),
        StockEvidence {
            rows,
            orders,
            items,
            sets,
            observed_at,
        },
    )
    .is_some_and(|available| quantity <= available)
}

fn listable_count(row: &crate::collection::CollectionRow) -> Option<u32> {
    use warframe_domain::Category;
    if matches!(row.category, Some(Category::Mod | Category::Arcane)) {
        row.equipped
            .map(|equipped| row.market_quantity().saturating_sub(equipped))
    } else {
        Some(
            row.market_quantity()
                .saturating_sub(row.equipped.unwrap_or(0)),
        )
    }
}

/// What every write needs before its own checks: a linked account, and Full access when the write
/// depends on what is owned.
fn write_gate(
    state: &MarketState,
    needs_ownership: bool,
    verified: bool,
    ctx: &Ctx<'_>,
) -> Option<Outcome> {
    match state.link {
        LinkState::Unlinked => return Some(refused(NOT_LINKED)),
        LinkState::NeedsRelink => return Some(market_failure(MarketError::Unauthorized)),
        LinkState::Linked => {}
    }
    if state.orders.is_none() && state.shared.items().is_some() {
        return Some(refused("Refresh orders before making changes"));
    }
    if needs_ownership && !ctx.policy().acquire_inventory {
        return Some(Outcome::Failed(IntentError::Denied(NEEDS_FULL_ACCESS)));
    }
    (needs_ownership && !verified).then_some(Outcome::Failed(IntentError::Denied(
        NEEDS_VERIFIED_INVENTORY,
    )))
}

/// `order_id` is empty for a create, which has no order to guard.
fn start_write(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    id: IntentId,
    order_id: String,
    write: Write,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    let order_id_for_evidence = order_id.clone();
    let guarded = Some(if order_id.is_empty() {
        "__create__".to_owned()
    } else {
        order_id
    });
    if !state.writing.is_empty() {
        return refused(ORDER_BUSY);
    }
    let Some(generation) = state.account_generation else {
        return market_failure(MarketError::Unauthorized);
    };
    let is_sale = matches!(write, Write::Close { .. } | Write::CloseBatch { .. });
    let preserves_stock = matches!(
        write,
        Write::Price { .. }
            | Write::Visibility { .. }
            | Write::Quantity { .. }
            | Write::Update { .. }
    ) && state.order_covered(&order_id_for_evidence)
        || matches!(
            write,
            Write::Create { .. }
                | Write::CreateSet { .. }
                | Write::CreateManual {
                    side: OrderSide::Sell,
                    ..
                }
        );
    let ownership_dependent = match &write {
        Write::Quantity { .. }
        | Write::Create { .. }
        | Write::CreateSet { .. }
        | Write::CloseBatch { .. } => true,
        Write::Update {
            order_id, quantity, ..
        } => state
            .rows
            .iter()
            .find(|row| row.order_id == *order_id)
            .is_none_or(|row| {
                let is_set = state
                    .shared
                    .items()
                    .is_some_and(|items| items.set_slug(&row.item_id).is_some());
                !is_set || *quantity > row.quantity
            }),
        _ => false,
    };
    let profile_cancel = ownership_dependent.then(|| state.profile_writes.clone());
    let order = guarded.clone();
    let outcome = state.spawn(
        backend,
        ctx,
        "market-write",
        id,
        PanicDetails {
            order: guarded.clone(),
            generation: Some(generation),
            ..PanicDetails::default()
        },
        move |work| {
            let work = match profile_cancel {
                Some(cancel) => work.with_secondary_cancel(&cancel),
                None => work,
            };
            Finished::Written {
                intent: id,
                generation: work.generation,
                order,
                result: work.write(id, write),
            }
        },
    );
    if let (Outcome::Accepted, Some(order_id)) = (&outcome, guarded) {
        state.writing.insert(order_id, id);
        state.writing_stock.insert(id, preserves_stock);
        if is_sale {
            state.writing_sales.insert(id);
        }
    }
    outcome
}

fn sign_out(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    id: IntentId,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    // Advanced before the store is touched and whether or not it cooperates: the account is gone
    // either way, and nothing from before this point may publish over it.
    let forgotten = state.shared.forget();
    state.account_generation = None;
    state.signed_out = true;
    // Remain conservative until a successful keyring clear has been observed.
    state.clear_failed = true;
    state.clear_account();
    ctx.update_health(|health| {
        health.market = BackendHealth::new(HealthState::Idle, NO_ACCOUNT);
    });
    state.clearing = Some(forgotten);
    let outcome = state.spawn(
        backend,
        ctx,
        "market-sign-out",
        id,
        PanicDetails {
            generation: Some(forgotten),
            ..PanicDetails::default()
        },
        move |work| Finished::SignedOut {
            intent: id,
            generation: forgotten,
            result: work.clear(forgotten),
        },
    );
    if !matches!(outcome, Outcome::Accepted) {
        state.clearing = None;
    }
    outcome
}

#[cfg(test)]
mod stock_tests {
    use super::*;
    use crate::collection::CollectionRow;
    use crate::market::{OrderRow, OrderSide};
    use warframe_market::{MarketItems, MarketSet, SetMember};

    #[test]
    fn ambassador_blueprints_share_set_commitments_without_accepting_crafted_parts() {
        let data = br#"{"data":[
          {"id":"set","slug":"ambassador_set","gameRef":"/Lotus/Weapons/Corpus/LongGuns/CrpArSniper/CrpArSniperRifle","tags":["set"],"subtypes":["blueprint","crafted"],"i18n":{"en":{"name":"Ambassador Set"}}},
          {"id":"main","slug":"ambassador_blueprint","gameRef":"/Lotus/Types/Recipes/Weapons/CrpArSniperBlueprint","i18n":{"en":{"name":"Blueprint"}}},
          {"id":"barrel","slug":"ambassador_barrel","gameRef":"/Lotus/Types/Recipes/Weapons/WeaponParts/CrpArSniperBarrel","subtypes":["blueprint","crafted"],"i18n":{"en":{"name":"Barrel"}}},
          {"id":"receiver","slug":"ambassador_receiver","gameRef":"/Lotus/Types/Recipes/Weapons/WeaponParts/CrpArSniperReceiver","subtypes":["blueprint","crafted"],"i18n":{"en":{"name":"Receiver"}}},
          {"id":"stock","slug":"ambassador_stock","gameRef":"/Lotus/Types/Recipes/Weapons/WeaponParts/CrpArSniperStock","subtypes":["blueprint","crafted"],"i18n":{"en":{"name":"Stock"}}}
        ]}"#;
        let items = MarketItems::from_response(data).unwrap();
        let set = MarketSet {
            members: ["main", "barrel", "receiver", "stock"]
                .into_iter()
                .map(|id| SetMember {
                    item_id: id.into(),
                    quantity: 1,
                })
                .collect(),
        };
        let sets = [("set".into(), Ok(set.clone()))].into_iter().collect();
        let paths = [
            "/Lotus/Types/Recipes/Weapons/CrpArSniperBlueprint",
            "/Lotus/Types/Recipes/Weapons/WeaponParts/AmbassadorBarrelBlueprint",
            "/Lotus/Types/Recipes/Weapons/WeaponParts/AmbassadorReceiverBlueprint",
            "/Lotus/Types/Recipes/Weapons/WeaponParts/AmbassadorStockBlueprint",
        ];
        let rows: Vec<_> = paths
            .iter()
            .map(|path| CollectionRow {
                id: (*path).into(),
                quantity: 3,
                ..Default::default()
            })
            .collect();
        let order = OrderRow {
            order_id: "order".into(),
            item_id: "set".into(),
            side: OrderSide::Sell,
            subtype: Some("blueprint".into()),
            quantity: 1,
            updated_at: Some(1),
            comparison_supported: true,
            ..Default::default()
        };
        assert_eq!(
            items
                .set_listing("/Lotus/Weapons/Corpus/LongGuns/CrpArSniper/CrpArSniperRifle")
                .unwrap()
                .subtype,
            Some("blueprint")
        );
        assert_eq!(
            items.row_of("barrel", None, Some("blueprint")).as_deref(),
            Some(paths[1])
        );
        assert!(items.row_of("barrel", None, Some("crafted")).is_none());
        assert_eq!(
            set_stock(
                "set",
                &set,
                &rows,
                std::slice::from_ref(&order),
                &items,
                &sets,
                Some(2)
            )
            .unwrap()
            .0,
            2
        );
        for row in &rows {
            assert_eq!(
                set_commitment(
                    row,
                    &rows,
                    std::slice::from_ref(&order),
                    &items,
                    &sets,
                    Some(2)
                ),
                Some(1)
            );
        }
        let wrong_set = MarketSet {
            members: vec![SetMember {
                item_id: "main".into(),
                quantity: 1,
            }],
        };
        assert!(set_stock("set", &wrong_set, &rows, &[], &items, &sets, Some(2)).is_none());
        let unknown = OrderRow {
            subtype: Some("crafted".into()),
            ..order
        };
        assert!(set_stock("set", &set, &rows, &[unknown], &items, &sets, Some(2)).is_none());
    }

    #[test]
    fn newer_distinct_variant_does_not_block_stock_but_unknown_or_matching_does() {
        let items = MarketItems::from_response(br#"{"data":[{"id":"mod","gameRef":"/Lotus/Mod","maxRank":3,"i18n":{"en":{"name":"Mod"}}}]}"#).unwrap();
        let rows = vec![CollectionRow {
            id: "/Lotus/Mod".into(),
            quantity: 3,
            ..Default::default()
        }];
        let mut order = OrderRow {
            order_id: "1".into(),
            item_id: "mod".into(),
            row_id: Some("/Lotus/Mod#3".into()),
            quantity: 1,
            updated_at: Some(3),
            comparison_supported: true,
            side: OrderSide::Sell,
            ..Default::default()
        };
        let sets = Default::default();
        let stock = |order: &OrderRow| {
            available_stock(
                "/Lotus/Mod",
                "mod",
                None,
                StockEvidence {
                    rows: &rows,
                    orders: std::slice::from_ref(order),
                    items: &items,
                    sets: &sets,
                    observed_at: Some(2),
                },
            )
        };
        assert_eq!(stock(&order), Some(3));
        order.row_id = None;
        assert_eq!(stock(&order), None);
        order.row_id = Some("/Lotus/Mod".into());
        assert_eq!(stock(&order), None);
        order.updated_at = Some(1);
        assert_eq!(stock(&order), Some(2));
    }

    #[test]
    fn set_stock_accounts_for_component_and_set_commitments_and_missing_parts() {
        let items = MarketItems::from_response(br#"{"data":[{"id":"set","slug":"prime_set","gameRef":"/Lotus/Weapon","tags":["set"],"i18n":{"en":{"name":"Prime Set"}}},{"id":"a","gameRef":"/Lotus/A","i18n":{"en":{"name":"Part A"}}},{"id":"b","gameRef":"/Lotus/B","i18n":{"en":{"name":"Part B"}}}]}"#).unwrap();
        let set = MarketSet {
            members: vec![
                SetMember {
                    item_id: "a".into(),
                    quantity: 1,
                },
                SetMember {
                    item_id: "b".into(),
                    quantity: 2,
                },
            ],
        };
        let sets = [("set".into(), Ok(set.clone()))].into_iter().collect();
        let row = |id: &str, quantity| CollectionRow {
            id: id.into(),
            quantity,
            ..Default::default()
        };
        let rows = vec![row("/Lotus/A", 5), row("/Lotus/B", 6)];
        let order = |id: &str, item: &str, row: Option<&str>, quantity| OrderRow {
            order_id: id.into(),
            item_id: item.into(),
            row_id: row.map(str::to_owned),
            quantity,
            updated_at: Some(1),
            comparison_supported: true,
            side: OrderSide::Sell,
            ..Default::default()
        };
        let orders = vec![
            order("1", "a", Some("/Lotus/A"), 1),
            order("2", "set", None, 1),
        ];
        assert_eq!(
            set_stock("set", &set, &rows, &orders, &items, &sets, Some(2))
                .unwrap()
                .0,
            2
        );
        assert!(set_stock("set", &set, &rows[..1], &orders, &items, &sets, Some(2)).is_none());
        let zero = vec![row("/Lotus/A", 0), row("/Lotus/B", 6)];
        assert_eq!(
            set_stock("set", &set, &zero, &orders, &items, &sets, Some(2))
                .unwrap()
                .0,
            0
        );
        let over = vec![order("1", "a", Some("/Lotus/A"), 6)];
        assert_eq!(
            set_stock("set", &set, &rows, &over, &items, &sets, Some(2))
                .unwrap()
                .0,
            0
        );
        assert!(
            set_stock(
                "set",
                &set,
                &rows,
                &orders,
                &items,
                &Default::default(),
                Some(2)
            )
            .is_none()
        );
    }
    #[test]
    fn add_lot_and_set_commitments_use_exact_set_members() {
        let items = MarketItems::from_response(br#"{"data":[{"id":"set","slug":"prime_set","gameRef":"/Lotus/Weapon","tags":["set"],"i18n":{"en":{"name":"Prime Set"}}},{"id":"a","gameRef":"/Lotus/A","i18n":{"en":{"name":"A"}}},{"id":"b","gameRef":"/Lotus/B","i18n":{"en":{"name":"B"}}}]}"#).unwrap();
        let set = MarketSet {
            members: vec![SetMember {
                item_id: "a".into(),
                quantity: 2,
            }],
        };
        let sets = [("set".into(), Ok(set))].into_iter().collect();
        let held = |id: &str| CollectionRow {
            id: id.into(),
            quantity: 5,
            ..Default::default()
        };
        let rows = vec![held("/Lotus/A"), held("/Lotus/B")];
        let set_order = OrderRow {
            order_id: "1".into(),
            item_id: "set".into(),
            side: OrderSide::Sell,
            quantity: 2,
            updated_at: Some(1),
            comparison_supported: true,
            ..Default::default()
        };
        let make = |id: &str, path: &str| OrderRow {
            order_id: "2".into(),
            item_id: id.into(),
            side: OrderSide::Sell,
            row_id: Some(path.into()),
            quantity: 1,
            per_trade: 1,
            owned: Some(5),
            updated_at: Some(1),
            comparison_supported: true,
            ..Default::default()
        };
        let unrelated = make("b", "/Lotus/B");
        let orders = vec![unrelated.clone(), set_order.clone()];
        assert!(can_add_lot(
            &unrelated,
            &orders,
            &rows,
            &items,
            &sets,
            Some(2)
        ));
        assert_eq!(
            set_commitment(&rows[1], &rows, &orders, &items, &sets, Some(2)),
            Some(0)
        );
        let related = make("a", "/Lotus/A");
        let orders = vec![related.clone(), set_order];
        assert!(!can_add_lot(
            &related,
            &orders,
            &rows,
            &items,
            &sets,
            Some(2)
        ));
        assert_eq!(
            set_commitment(&rows[0], &rows, &orders, &items, &sets, Some(2)),
            Some(4)
        );
        assert_eq!(
            set_commitment(
                &rows[0],
                &rows,
                &orders,
                &items,
                &Default::default(),
                Some(2)
            ),
            None
        );
        assert!(!can_add_lot(
            &related,
            &orders,
            &rows,
            &items,
            &Default::default(),
            Some(2)
        ));
    }
}
