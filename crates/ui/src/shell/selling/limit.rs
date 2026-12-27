//! Advisory inventory context for an explicit market listing.

use runtime::mastery_prices::BookKey;
use runtime::selling::SetEvidence;

use super::{InventoryState, inventory_inputs};

pub(super) fn hint(
    slices: &runtime::Slices,
    inventory: &InventoryState,
    key: &BookKey,
    quantity: u32,
) -> String {
    let selling = &slices.selling;
    if !selling.inventory_verified && selling.inventory_saved_at.is_none() {
        return String::new();
    }
    // Multiple rows for one key cannot safely be combined: their stock may overlap.
    let mut matching = selling.rows.iter().filter(|row| {
        !row.listing_id.is_empty()
            && row.listing_id == key.item_id
            && row.listing_rank == key.rank
            && row.listing_subtype.as_deref() == key.subtype.as_deref()
            && row.listing_per_trade == key.per_trade
    });
    let Some(row) = matching.next() else {
        return String::new();
    };
    if matching.next().is_some() {
        return String::new();
    }
    if !matches!(row.set, SetEvidence::None | SetEvidence::Complete(_)) {
        return "Set stock unknown".into();
    }
    if !selling.inventory_verified {
        let count = if row.set == SetEvidence::None {
            match row.item.equipped {
                Some(equipped) => {
                    format!("{} unequipped", row.item.quantity.saturating_sub(equipped))
                }
                None => format!("{} owned", row.item.quantity),
            }
        } else {
            format!("{} owned", row.item.quantity)
        };
        return format!("Last scan · {count}. May be outdated.");
    }
    let inputs = inventory_inputs(slices, inventory, platform::unix_now().unwrap_or_default());
    let spare = if matches!(row.set, SetEvidence::Complete(_)) {
        crate::selling::inventory::set_limit(
            inputs.slice,
            inputs.market,
            inputs.holdings,
            inputs.evidence,
            inventory.crafting,
            &row.item.id,
        )
        .map(i64::from)
    } else {
        let filters = crate::selling::inventory::Filters {
            crafting: inventory.crafting,
            ..Default::default()
        };
        let (entries, _, _) = crate::selling::inventory::build(inputs, filters);
        entries
            .iter()
            .find(|entry| entry.row.item.id == row.item.id)
            .and_then(|entry| entry.stock.remainder())
    };
    match spare {
        Some(spare) => {
            let spare = spare.max(0) as u64;
            if u64::from(quantity) > spare {
                format!("{spare} spare · quantity exceeds stock")
            } else {
                format!("{spare} spare after reserves")
            }
        }
        None => format!("{} owned · spare unknown", row.item.quantity),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::collection::CollectionRow;
    use runtime::selling::SellingRow;
    use std::sync::Arc;

    fn key(rank: Option<u32>) -> BookKey {
        BookKey {
            item_id: "item".into(),
            rank,
            subtype: None,
            per_trade: None,
        }
    }

    fn row(rank: Option<u32>, quantity: u32, equipped: Option<u32>) -> SellingRow {
        SellingRow {
            item: CollectionRow {
                id: format!("item#{rank:?}"),
                quantity,
                equipped,
                ..Default::default()
            },
            listing_id: "item".into(),
            listing_rank: rank,
            ..Default::default()
        }
    }

    #[test]
    fn saved_hint_is_exact_variant_and_caveated() {
        let mut slices = runtime::Slices::default();
        let selling = Arc::make_mut(&mut slices.selling);
        selling.inventory_saved_at = Some(1);
        selling.rows = Arc::from([row(Some(0), 3, Some(1)), row(Some(5), 9, None)]);
        let inventory = InventoryState::default();
        assert_eq!(
            hint(&slices, &inventory, &key(Some(0)), 4),
            "Last scan · 2 unequipped. May be outdated."
        );
        assert_eq!(
            hint(&slices, &inventory, &key(Some(5)), 1),
            "Last scan · 9 owned. May be outdated."
        );
        assert_eq!(hint(&slices, &inventory, &key(None), 1), "");
    }

    #[test]
    fn unknown_and_absent_inventory_do_not_claim_spare() {
        let mut slices = runtime::Slices::default();
        let inventory = InventoryState::default();
        assert_eq!(hint(&slices, &inventory, &key(None), 1), "");
        let selling = Arc::make_mut(&mut slices.selling);
        selling.inventory_verified = true;
        selling.rows = Arc::from([row(None, 3, None)]);
        assert_eq!(
            hint(&slices, &inventory, &key(None), 4),
            "3 owned · spare unknown"
        );
    }

    #[test]
    fn live_spare_warns_when_quantity_exceeds_reconciled_stock() {
        let mut slices = runtime::Slices::default();
        let selling = Arc::make_mut(&mut slices.selling);
        selling.inventory_verified = true;
        let mut set = row(None, 5, None);
        set.set = SetEvidence::Complete(5);
        selling.rows = Arc::from([set.clone()]);
        let market = Arc::make_mut(&mut slices.market);
        market.link = runtime::market::LinkState::Linked;
        market.listable_sets = Arc::from([runtime::market::ListableSet {
            row_id: set.item.id,
            quantity: 2,
            components: vec![],
        }]);
        let inventory = InventoryState::default();
        assert_eq!(
            hint(&slices, &inventory, &key(None), 2),
            "2 spare after reserves"
        );
        assert_eq!(
            hint(&slices, &inventory, &key(None), 3),
            "2 spare · quantity exceeds stock"
        );
    }

    #[test]
    fn unresolved_set_evidence_does_not_claim_zero_owned() {
        for evidence in [
            SetEvidence::Pending,
            SetEvidence::Unavailable,
            SetEvidence::Incomplete,
            SetEvidence::Insufficient,
        ] {
            for verified in [false, true] {
                let mut slices = runtime::Slices::default();
                let selling = Arc::make_mut(&mut slices.selling);
                selling.inventory_verified = verified;
                selling.inventory_saved_at = Some(1);
                let mut set = row(None, 0, None);
                set.set = evidence;
                selling.rows = Arc::from([set]);
                assert_eq!(
                    hint(&slices, &InventoryState::default(), &key(None), 1),
                    "Set stock unknown"
                );
            }
        }
    }

    #[test]
    fn ambiguous_rows_are_not_pooled() {
        let mut slices = runtime::Slices::default();
        let selling = Arc::make_mut(&mut slices.selling);
        selling.inventory_saved_at = Some(1);
        selling.rows = Arc::from([row(None, 3, None), row(None, 4, None)]);
        assert_eq!(hint(&slices, &InventoryState::default(), &key(None), 1), "");
    }
}
