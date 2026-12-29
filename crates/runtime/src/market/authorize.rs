//! What a write may send, decided before any request exists.
//!
//! Creating, editing and deleting act irreversibly on a real account, so a stale or fabricated id
//! must never reach the transport, and every value that can be checked against what this device
//! holds is. Each refusal is a fixed string safe to show.

use warframe_market::{Listing, MAX_ORDER_PLATINUM, MAX_ORDER_QUANTITY, MarketItems, OrderKind};

use super::OrderStatus;
use super::reconcile::{ReconciledOrder, at_max_rank};
use crate::collection::CollectionRow;

/// No warframe.market account is linked.
pub const NOT_LINKED: &str = "No warframe.market account is linked";

pub const ORDER_NOT_HELD: &str = "That order is not on the currently held list";
pub const INVENTORY_OUTDATED: &str =
    "Order changed after the last inventory scan. Scanning again; retry when it finishes";

/// A quantity write was asked for on an order not currently flagged as an overshoot. The only
/// quantity ever sent is the collection's own count from `OrderStatus::Overshoot { owned }`.
pub const ORDER_NOT_OVERSHOOT: &str = "That order is not currently flagged as oversold";

/// The order names no one row: a set, a sculpture, a retired item. With no holding to bound the
/// edit against there is no edit.
pub const ORDER_NOT_ON_A_ROW: &str =
    "That listing does not name one row of this device's collection";

/// Buy orders are not this application's to write.
pub const ORDER_NOT_A_SELL: &str = "Only sell listings can be edited from here";

/// A listing or edit that listed more than is held would be the overshoot flag's own condition,
/// created by hand.
pub const ORDER_EXCEEDS_HOLDING: &str = "That is more than this device's collection holds";

/// Another change to this order is still in flight.
pub const ORDER_BUSY: &str = "Another change to that order is still in progress";

/// A sell was asked for on something this device does not hold.
pub const ITEM_NOT_OWNED: &str = "This device's collection does not hold that item";

/// A sell was asked for on a row whose listing cannot be named honestly: a copy held part-way up
/// its ranks (the market quotes a card at rank 0 and at its ceiling only), a sculpture whose
/// socketed stars no row knows, a set whose entry names the built item.
pub const ITEM_NOT_LISTABLE: &str = "That item cannot be listed from Voidview: warframe.market needs details this app does not ask for";

/// The item table has not been fetched yet, so no row can be resolved to a listing.
pub const ITEMS_NOT_LOADED: &str =
    "Order details have not been loaded yet; refresh the orders first";

/// The price or the count is outside what warframe.market accepts.
pub const OUT_OF_BOUNDS: &str = "Price must be 1 to 900000 and the count 1 to 9999";

/// Ownership-dependent writes are judged against inventory evidence only Full access provides.
pub const NEEDS_FULL_ACCESS: &str = "ownership-dependent market changes require Full access";

/// A buy named an item the loaded table does not know.
pub const BAD_ITEM: &str = "That item is not in the loaded market item table";

/// A buy needs star counts or charges this app never asks for.
pub const ITEM_NOT_ORDERABLE: &str =
    "That item needs details Voidview does not ask for; use warframe.market";

/// A rank was missing, given for an unranked item, or above the item's maximum.
pub const BAD_RANK: &str = "That rank does not fit the item";

/// A subtype was missing, given for an item without subtypes, or not one of the item's own.
pub const BAD_SUBTYPE: &str = "That variant does not fit the item";

/// A per-trade size was missing for a bulk item, given for another, or not a whole lot of the count.
pub const BAD_TRADE_SIZE: &str = "That lot size does not fit the item";

/// The orders the runtime holds, reconciled.
type Held = [ReconciledOrder];

fn find<'a>(held: &'a Held, order_id: &str) -> Option<&'a ReconciledOrder> {
    held.iter().find(|entry| entry.order.id == order_id)
}

/// The price and the count against the API's own bounds, so a bad value is refused without
/// spending a request.
pub(crate) fn check_bounds(platinum: u32, quantity: u32) -> Result<(), &'static str> {
    if (1..=MAX_ORDER_PLATINUM).contains(&platinum) && (1..=MAX_ORDER_QUANTITY).contains(&quantity)
    {
        Ok(())
    } else {
        Err(OUT_OF_BOUNDS)
    }
}

/// A delete may proceed only for an id the held list actually shows.
pub(crate) fn authorize_removal(held: &Held, order_id: &str) -> Result<(), &'static str> {
    find(held, order_id).map(|_| ()).ok_or(ORDER_NOT_HELD)
}

/// The quantity a quantity write may send: the collection's own count, and only for an order
/// currently flagged as overselling it. Anything else has no quantity to derive and must be
/// refused rather than filled in from a caller's number.
pub(crate) fn authorize_quantity_write(held: &Held, order_id: &str) -> Result<u32, &'static str> {
    match find(held, order_id).ok_or(ORDER_NOT_HELD)?.status {
        OrderStatus::Overshoot { owned } => Ok(owned),
        _ => Err(ORDER_NOT_OVERSHOOT),
    }
}

/// An edit bounded by the holding of the row the order names. The price is the player's alone to
/// choose and is left to the market crate's bounds; the count may not exceed the row's holding.
pub(crate) fn authorize_update(
    held: &Held,
    rows: &[CollectionRow],
    order_id: &str,
    quantity: u32,
) -> Result<(), &'static str> {
    let entry = find(held, order_id).ok_or(ORDER_NOT_HELD)?;
    if entry.order.kind != OrderKind::Sell {
        return Err(ORDER_NOT_A_SELL);
    }
    let row_id = entry.row_id.as_deref().ok_or(ORDER_NOT_ON_A_ROW)?;
    let holding = rows
        .iter()
        .find(|row| row.id == row_id)
        .map(CollectionRow::market_quantity)
        .filter(|quantity| *quantity > 0)
        .ok_or(ITEM_NOT_OWNED)?;
    if quantity > holding {
        return Err(ORDER_EXCEEDS_HOLDING);
    }
    Ok(())
}

/// The listing a sell may publish. Takes a row id, never a market id: the row is checked against
/// the collection, resolved through the item table to the rank, subtype and per-trade size its own
/// identity implies, and bounded by the row's holding. No contextual field of the create body comes
/// from the caller.
pub(crate) fn authorize_sell<'a>(
    items: &'a MarketItems,
    rows: &[CollectionRow],
    row_id: &str,
    quantity: u32,
) -> Result<(Listing<'a>, bool), &'static str> {
    let row = rows
        .iter()
        .find(|row| row.id == row_id && row.market_quantity() > 0)
        .ok_or(ITEM_NOT_OWNED)?;
    let at_max = at_max_rank(items, row);
    let listing = items.listing_for(row_id, at_max).ok_or(ITEM_NOT_LISTABLE)?;
    if quantity > row.market_quantity() {
        return Err(ORDER_EXCEEDS_HOLDING);
    }
    Ok((listing, at_max))
}

/// An explicit order's identity against the item table: the item must exist and be orderable, and each
/// contextual field must be present exactly when the item has that dimension. Nothing is taken on
/// the caller's word beyond the values themselves.
pub(crate) fn authorize_manual_order(
    items: &MarketItems,
    item_id: &str,
    rank: Option<u32>,
    subtype: Option<&str>,
    per_trade: Option<u32>,
    quantity: u32,
) -> Result<(), &'static str> {
    let shape = items.shape(item_id).ok_or(BAD_ITEM)?;
    if shape.star_counted {
        return Err(ITEM_NOT_ORDERABLE);
    }
    match (shape.max_rank, rank) {
        (None, None) => {}
        (Some(max), Some(rank)) if rank <= max => {}
        _ => return Err(BAD_RANK),
    }
    match (shape.subtypes.is_empty(), subtype) {
        (true, None) => {}
        (false, Some(subtype))
            if shape.subtypes.iter().any(|own| own == subtype)
                && items.actionable_subtype(item_id, subtype) => {}
        _ => return Err(BAD_SUBTYPE),
    }
    match (shape.bulk_tradable, per_trade) {
        (false, None) => {}
        (true, Some(lot)) if (1..=MAX_PER_TRADE).contains(&lot) && quantity.is_multiple_of(lot) => {
        }
        _ => return Err(BAD_TRADE_SIZE),
    }
    Ok(())
}

/// The largest lot a public book accepts.
const MAX_PER_TRADE: u32 = 6;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_riven_sell_is_limited_to_verified_veiled_stack() {
        let items = MarketItems::from_response(br#"{"data":[
            {"id":"riven","slug":"rifle_riven_mod_veiled","gameRef":"/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare","tags":["mod","riven_mod","veiled_riven"],"subtypes":["unrevealed","revealed"],"i18n":{"en":{"name":"Rifle Riven Mod (Veiled)"}}}
        ]}"#).unwrap();
        let path = "/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod";
        let mut row = CollectionRow {
            id: path.into(),
            quantity: 5,
            tradable_copies: Some(2),
            ..Default::default()
        };
        assert!(authorize_sell(&items, &[row.clone()], path, 2).is_ok());
        assert!(matches!(
            authorize_sell(&items, &[row.clone()], path, 3),
            Err(ORDER_EXCEEDS_HOLDING)
        ));
        let held = ReconciledOrder {
            order: warframe_market::MarketOrder {
                id: "order".into(),
                item_id: "riven".into(),
                kind: OrderKind::Sell,
                platinum: 10,
                quantity: 1,
                per_trade: 1,
                rank: None,
                subtype: Some("unrevealed".into()),
                visible: true,
                charges: None,
                amber_stars: None,
                cyan_stars: None,
                comparison_supported: true,
                updated_at: None,
            },
            name: Some("Rifle Riven Mod (Veiled)".into()),
            row_id: Some(path.into()),
            status: OrderStatus::Unverifiable,
        };
        assert!(authorize_update(std::slice::from_ref(&held), &[row.clone()], "order", 2).is_ok());
        assert!(matches!(
            authorize_update(std::slice::from_ref(&held), &[row.clone()], "order", 3),
            Err(ORDER_EXCEEDS_HOLDING)
        ));
        row.tradable_copies = None;
        assert!(matches!(
            authorize_update(&[held], &[row.clone()], "order", 1),
            Err(ITEM_NOT_OWNED)
        ));
        assert!(matches!(
            authorize_sell(&items, &[row], path, 1),
            Err(ITEM_NOT_OWNED)
        ));
    }
}
