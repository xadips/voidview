//! How many copies of a row can be listed, and the reason when the answer is none.

use runtime::market::LinkState;
use runtime::selling::SetEvidence;

use super::{InventoryState, inventory_inputs};
use crate::selling::inventory::Stock;

/// The lot size and either the listable units (whole lots, at least one) or why there are none.
pub(super) fn evaluate(
    slices: &runtime::Slices,
    inventory: &InventoryState,
    row_id: &str,
) -> (u32, Result<u32, String>) {
    let Some(row) = slices.selling.rows.iter().find(|row| row.item.id == row_id) else {
        return (
            1,
            Err("This device's collection does not hold that item.".into()),
        );
    };
    let lot = row.listing_per_trade.unwrap_or(1).max(1);
    if row.set != SetEvidence::None
        && row.listing_subtype.is_some()
        && !row.item.id.ends_with("#set")
    {
        return (
            lot,
            Err("You can compare offers for this exact set variant here. List it on warframe.market.".into()),
        );
    }
    if !slices.selling.inventory_verified {
        return (
            lot,
            Err("Stock is not verified: refresh the inventory first.".into()),
        );
    }
    if slices.market.link != LinkState::Linked {
        return (
            lot,
            Err("Link a warframe.market account to list this item.".into()),
        );
    }
    let spare = match row.set {
        SetEvidence::Complete(_) => match crate::selling::inventory::set_limit(
            &slices.selling,
            &slices.market,
            slices
                .collection
                .mastery_helper_holdings
                .as_ref()
                .map(|holdings| holdings.rows.as_ref()),
            &inventory.evidence,
            inventory.crafting,
            row_id,
        )
        .unwrap_or(0)
        {
            0 => Err(
                "No complete set can be listed: its parts are listed, reserved or unverified."
                    .to_owned(),
            ),
            n => Ok(n),
        },
        SetEvidence::None if slices.market.listable.iter().any(|id| id == row_id) => {
            spare_copies(slices, inventory, row_id)
        }
        SetEvidence::None => Err(
            "warframe.market does not take this exact copy (its rank or variant), so it cannot be \
             listed from here."
                .to_owned(),
        ),
        _ => Err("This set is not complete, so it cannot be listed.".to_owned()),
    };
    let allowed = spare.and_then(|spare| match spare / lot * lot {
        0 => Err(format!(
            "This item trades in lots of {lot} and only {spare} {} spare.",
            if spare == 1 { "copy is" } else { "copies are" }
        )),
        units => Ok(units),
    });
    (lot, allowed)
}

fn spare_copies(
    slices: &runtime::Slices,
    inventory: &InventoryState,
    row_id: &str,
) -> Result<u32, String> {
    let inputs = inventory_inputs(slices, inventory, platform::unix_now().unwrap_or_default());
    let filters = crate::selling::inventory::Filters {
        crafting: inventory.crafting,
        ..Default::default()
    };
    let (entries, _, _) = crate::selling::inventory::build(inputs, filters);
    let Some(entry) = entries.iter().find(|entry| entry.row.item.id == row_id) else {
        return Err("No copy of this item is held.".into());
    };
    explain_stock(entry.stock, entry.row.item.quantity)
}

/// The spare copies a stock leaves, or the specific reason there are none.
fn explain_stock(stock: Stock, held: u32) -> Result<u32, String> {
    if let Some(remainder) = stock.remainder() {
        if let Ok(spare @ 1..) = u32::try_from(remainder) {
            return Ok(spare);
        }
        let count = |n: Option<u64>| n.unwrap_or(0);
        return Err(format!(
            "Nothing left to list: of {held} held, {} are equipped, {} are in sell orders and {} \
             are reserved for crafting.",
            u64::from(held.saturating_sub(stock.eligible.unwrap_or(held))),
            count(
                stock
                    .commitments
                    .zip(stock.set_commitments)
                    .map(|(a, b)| a + b)
            ),
            u64::from(stock.reserved.unwrap_or(0)),
        ));
    }
    Err(if stock.eligible.is_none() {
        "Equipped copies are unknown for this item, so spare copies cannot be verified."
    } else if stock.commitments.is_none() {
        "Account orders have not been read: refresh them to verify what is already listed."
    } else if stock.set_commitments.is_none() {
        "Set orders that use this item are unverified: refresh account orders."
    } else {
        "The crafting reserve for this item is unknown: turn the reserve off or select recipes."
    }
    .to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::collection::CollectionRow;
    use runtime::selling::SellingRow;
    use std::sync::Arc;

    #[test]
    fn typed_sets_explain_the_quote_only_boundary() {
        let mut slices = runtime::Slices::default();
        Arc::make_mut(&mut slices.selling).rows = Arc::from([SellingRow {
            item: CollectionRow {
                id: "test-set".into(),
                quantity: 1,
                ..Default::default()
            },
            set: SetEvidence::Complete(1),
            listing_subtype: Some("blueprint".into()),
            ..Default::default()
        }]);
        let inventory = InventoryState::load(None);
        let (_, reason) = evaluate(&slices, &inventory, "test-set");
        let reason = reason.unwrap_err();
        assert!(reason.contains("compare offers"));
        assert!(reason.contains("List it on warframe.market"));
        Arc::make_mut(&mut slices.selling).rows = Arc::from([SellingRow {
            item: CollectionRow {
                id: "part".into(),
                quantity: 1,
                ..Default::default()
            },
            ..Default::default()
        }]);
        let (_, reason) = evaluate(&slices, &inventory, "part");
        assert!(reason.unwrap_err().contains("Stock is not verified"));
        Arc::make_mut(&mut slices.selling).inventory_verified = true;
        Arc::make_mut(&mut slices.selling).rows = Arc::from([SellingRow {
            item: CollectionRow {
                id: "parent#set".into(),
                quantity: 1,
                ..Default::default()
            },
            set: SetEvidence::Complete(1),
            listing_subtype: Some("blueprint".into()),
            ..Default::default()
        }]);
        let market = Arc::make_mut(&mut slices.market);
        market.link = LinkState::Linked;
        market.listable_sets = Arc::from([runtime::market::ListableSet {
            row_id: "parent#set".into(),
            quantity: 1,
            components: vec![],
        }]);
        assert_eq!(evaluate(&slices, &inventory, "parent#set").1, Ok(1));
    }
}
