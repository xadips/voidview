//! Judging orders against the collection.

use std::collections::HashMap;

use local_store::SnapshotMeta;
use warframe_market::{MarketItems, MarketOrder, OrderKind};

use super::{OrderRow, OrderStatus};
use crate::collection::{CollectionRow, Holdings};

/// One order with the collection's opinion of it.
#[derive(Clone, Debug)]
pub(crate) struct ReconciledOrder {
    pub order: MarketOrder,
    /// warframe.market's English name for the item; absent only if the item table lacks it.
    pub name: Option<String>,
    /// The collection row the order's item resolves to, rank suffix or relic tier included, or
    /// `None` for an order that names no one row (a set, a sculpture, a retired item, a part-ranked
    /// copy). An order's `item_id` and a row's id share no namespace; only the item table joins
    /// them.
    pub row_id: Option<String>,
    pub status: OrderStatus,
}

/// Whether the row's copies sit at the card's ceiling. The collection's own ceiling decides when
/// it has one. Some cards (Arcane Grace) publish no fusion limit, so the market's ceiling for the
/// same item stands in for it: it names the ranked row only for the maximum. An unknown ceiling
/// anywhere is not a maximum: it is a riven, and a riven's rank is no listing's rank.
pub(crate) fn at_max_rank(items: &MarketItems, row: &CollectionRow) -> bool {
    if let Some(max) = row.max_rank {
        return row.rank.unwrap_or(0) >= max;
    }
    let Some(rank) = row.rank.filter(|rank| *rank > 0) else {
        return false;
    };
    items
        .holding_listing(&row.id)
        .and_then(|listing| items.row_of(listing.item_id, Some(rank), listing.subtype))
        .is_some_and(|ceiling_row| ceiling_row == row.id)
}

/// Judges each order against the rows.
///
/// A mismatch is claimed only when the snapshot is newer than the order; everything else is
/// `Unverifiable`, which carries no flag and no fix. A stale or absent snapshot looks exactly like
/// a current one from here, and judging against one produces confident accusations, each with a
/// delete button beside it.
pub(crate) fn reconcile_orders(
    orders: &[MarketOrder],
    items: &MarketItems,
    rows: &[CollectionRow],
    snapshot: Option<&SnapshotMeta>,
) -> Vec<ReconciledOrder> {
    // A card at two ranks is two rows and one listing, so quantity is summed per catalogue path.
    let mut owned: HashMap<&str, u32> = HashMap::new();
    for row in rows {
        let held = owned.entry(row.catalog_path()).or_default();
        *held = held.saturating_add(row.quantity);
    }
    orders
        .iter()
        .map(|order| ReconciledOrder {
            order: order.clone(),
            name: items.name(&order.item_id).map(str::to_owned),
            row_id: items.row_of(&order.item_id, order.rank, order.subtype.as_deref()),
            status: status_for(order, items, &owned, rows, snapshot),
        })
        .collect()
}

fn status_for(
    order: &MarketOrder,
    items: &MarketItems,
    owned: &HashMap<&str, u32>,
    rows: &[CollectionRow],
    snapshot: Option<&SnapshotMeta>,
) -> OrderStatus {
    // Owning none of something is the ordinary state of something being bought.
    if order.kind != OrderKind::Sell {
        return OrderStatus::Unverifiable;
    }
    // A rank names particular copies, and the collection stores each rank separately: which ones
    // the order means is not answerable from the order.
    if order.rank.is_some_and(|rank| rank > 0) {
        return OrderStatus::Unverifiable;
    }
    let (Some(snapshot), Some(updated_at)) = (snapshot, order.updated_at) else {
        return OrderStatus::Unverifiable;
    };
    if snapshot.observed_at() <= updated_at {
        return OrderStatus::Unverifiable;
    }
    let Some(path) = items.catalog_path(&order.item_id) else {
        return OrderStatus::Unverifiable;
    };
    // A relic's base path stands for four refinements stored as separate rows and a set's path
    // names the built item rather than the parts held, so asking whether either is owned always
    // answers no.
    if !items.comparable(&order.item_id) {
        return OrderStatus::Unverifiable;
    }
    let quantity = if order.rank == Some(0) {
        if !items
            .shape(&order.item_id)
            .is_some_and(|shape| shape.max_rank.is_some() && shape.subtypes.is_empty())
            || order.subtype.is_some()
        {
            return OrderStatus::Unverifiable;
        }
        let Some(row_id) = items.row_of(&order.item_id, order.rank, order.subtype.as_deref())
        else {
            return OrderStatus::Unverifiable;
        };
        if !items.holding_listing(&row_id).is_some_and(|listing| {
            listing.item_id == order.item_id
                && listing.rank == order.rank
                && listing.subtype == order.subtype.as_deref()
        }) {
            return OrderStatus::Unverifiable;
        }
        let mut matches = rows.iter().filter(|row| row.id == row_id);
        let first = matches.next();
        if matches.next().is_some()
            || first.is_some_and(|row| row.rank.is_some_and(|rank| rank != 0))
        {
            return OrderStatus::Unverifiable;
        }
        first.map_or(0, |row| row.quantity)
    } else {
        owned.get(path).copied().unwrap_or(0)
    };
    match quantity {
        0 => OrderStatus::Missing,
        held if held < order.quantity => OrderStatus::Overshoot { owned: held },
        _ => OrderStatus::Ok,
    }
}

/// Whether the available inventory covers the exact listing and proves it has no copies.
pub(super) fn zero_ownership_known(
    row: &OrderRow,
    items: &MarketItems,
    holdings: Holdings<'_>,
    can_display_inventory: bool,
) -> bool {
    let (Some(id), Some(facts), Some(catalog)) =
        (row.row_id.as_deref(), holdings.facts, holdings.catalog)
    else {
        return false;
    };
    // A blueprint's market path can name the crafted part. Check the resolved recipe.
    let path = match row.subtype.as_deref() {
        Some("blueprint") => Some(id),
        _ => items.catalog_path(&row.item_id),
    };
    can_display_inventory
        && holdings.snapshot.is_some()
        && row.comparison_supported
        && items.holding_listing(id).is_some_and(|listing| {
            listing.item_id == row.item_id
                && listing.rank == row.rank
                && listing.subtype == row.subtype.as_deref()
        })
        && path.is_some_and(|path| {
            let metadata = catalog.resolve(path);
            facts.checklist_absence_known(
                path,
                metadata.and_then(|item| item.category()),
                metadata.is_some_and(|item| item.inventory_suit()),
            ) || catalog
                .inventory_weapon_section(path)
                .is_some_and(|section| facts.weapon_absence_known(section))
                || catalog
                    .inventory_weapon_part_section(path)
                    .is_some_and(|section| facts.weapon_part_absence_known(section))
                || metadata.is_some_and(|item| {
                    item.category() == Some(crate::collection::Category::PrimePart)
                        && facts.prime_parts_complete()
                })
        })
}

/// The rows a listing can be published for, in the collection's own order.
///
/// Row ids rather than paths, because the rows are what differ: an unranked stack and a maxed copy
/// are two listings (rank 0 and the ceiling) and the copy between them has none. A row held at
/// zero is mastery bookkeeping, not stock.
pub(crate) fn listable_rows(items: &MarketItems, rows: &[CollectionRow]) -> Vec<String> {
    rows.iter()
        .filter(|row| row.market_quantity() > 0)
        .filter(|row| {
            items
                .listing_for(&row.id, at_max_rank(items, row))
                .is_some()
        })
        .map(|row| row.id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use local_store::SnapshotInstant;

    const BRATON_PATH: &str = "/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint";
    const BRATON_ID: &str = "54a73e65e779893a797fff33";
    const MOD_PATH: &str = "/Lotus/Upgrades/Mods/Pistol/DualStat/CorruptedCritChanceFireRatePistol";
    const MOD_ID: &str = "54ca39abe7798915c1c11e10";
    const RELIC_BASE: &str = "/Lotus/Types/Game/Projections/T4VoidProjectionE";
    const RELIC_ID: &str = "6054dd685221e30057500f63";
    const SET_ID: &str = "54a73e65e779893a797ffef1";
    const RETIRED_ID: &str = "5program0000000000000000";
    const SNAPSHOT_TIME: i64 = 1_785_492_000;
    const ORDER_UNIX: i64 = 1_785_405_600;

    fn sell(id: &str, item: &str, quantity: u32) -> MarketOrder {
        MarketOrder {
            id: id.to_owned(),
            item_id: item.to_owned(),
            kind: OrderKind::Sell,
            platinum: 12,
            quantity,
            per_trade: 1,
            rank: None,
            subtype: None,
            visible: true,
            charges: None,
            amber_stars: None,
            cyan_stars: None,
            comparison_supported: true,
            updated_at: Some(SnapshotInstant::parse_rfc_3339("2026-07-30T10:00:00Z").unwrap()),
        }
    }

    fn held(path: &str, quantity: u32, rank: Option<u32>) -> CollectionRow {
        let id = rank.map_or_else(|| path.to_owned(), |rank| format!("{path}#{rank}"));
        CollectionRow {
            name: "Item".into(),
            id,
            quantity,
            rank,
            max_rank: rank.map(|_| 5),
            ..CollectionRow::default()
        }
    }

    fn status_of(
        order: MarketOrder,
        rows: Vec<CollectionRow>,
        snapshot: Option<i64>,
    ) -> ReconciledOrder {
        let items =
            MarketItems::from_response(include_bytes!("../../tests/fixtures/market_items.json"))
                .unwrap();
        let snapshot = snapshot.map(|seconds| {
            SnapshotMeta::new(
                SnapshotInstant::from_unix_seconds(seconds).unwrap(),
                "build-for-test".to_owned(),
                "test-source".to_owned(),
            )
            .unwrap()
        });
        let mut result = reconcile_orders(&[order], &items, &rows, snapshot.as_ref());
        assert_eq!(result.len(), 1);
        result.remove(0)
    }

    #[test]
    fn an_order_backed_by_the_collection_is_ok() {
        let row = status_of(
            sell("000000000000000000000010", BRATON_ID, 2),
            vec![held(BRATON_PATH, 3, None)],
            Some(SNAPSHOT_TIME),
        );
        assert_eq!(row.status, OrderStatus::Ok);
    }

    #[test]
    fn an_order_for_something_unowned_is_missing() {
        let row = status_of(
            sell("000000000000000000000010", BRATON_ID, 1),
            vec![held(MOD_PATH, 4, None)],
            Some(SNAPSHOT_TIME),
        );
        assert_eq!(row.status, OrderStatus::Missing);
    }

    #[test]
    fn an_order_against_a_zero_quantity_row_is_missing() {
        let row = status_of(
            sell("000000000000000000000010", BRATON_ID, 1),
            vec![held(BRATON_PATH, 0, None)],
            Some(SNAPSHOT_TIME),
        );
        assert_eq!(row.status, OrderStatus::Missing);
    }

    #[test]
    fn an_order_listing_more_than_is_owned_overshoots() {
        let row = status_of(
            sell("000000000000000000000010", BRATON_ID, 3),
            vec![held(BRATON_PATH, 1, None)],
            Some(SNAPSHOT_TIME),
        );
        assert_eq!(row.status, OrderStatus::Overshoot { owned: 1 });
    }

    #[test]
    fn without_a_snapshot_nothing_is_claimed() {
        let row = status_of(
            sell("000000000000000000000010", BRATON_ID, 1),
            Vec::new(),
            None,
        );
        assert_eq!(row.status, OrderStatus::Unverifiable);
    }

    #[test]
    fn an_order_newer_than_the_snapshot_is_unverifiable() {
        let row = status_of(
            sell("000000000000000000000010", MOD_ID, 1),
            vec![held(MOD_PATH, 4, None)],
            Some(ORDER_UNIX),
        );
        // The order changed at 2026-07-30T10:00:00Z, exactly when this snapshot was taken.
        assert_eq!(row.status, OrderStatus::Unverifiable);
    }

    #[test]
    fn an_order_with_no_resolvable_item_is_unverifiable() {
        let row = status_of(
            sell("000000000000000000000010", RETIRED_ID, 1),
            vec![held(BRATON_PATH, 1, None)],
            Some(SNAPSHOT_TIME),
        );
        assert_eq!(row.status, OrderStatus::Unverifiable);
        // Still nameable, so the row reads as an order rather than as a blank.
        assert_eq!(row.name.as_deref(), Some("Legendary Fusion Core"));
    }

    #[test]
    fn a_ranked_order_is_unverifiable() {
        let mut order = sell("000000000000000000000010", MOD_ID, 1);
        order.rank = Some(5);
        let row = status_of(order, vec![held(MOD_PATH, 2, Some(5))], Some(SNAPSHOT_TIME));
        assert_eq!(row.status, OrderStatus::Unverifiable);
    }

    #[test]
    fn a_buy_order_is_never_reconciled() {
        let mut order = sell("000000000000000000000010", BRATON_ID, 1);
        order.kind = OrderKind::Buy;
        let row = status_of(order, Vec::new(), Some(SNAPSHOT_TIME));
        assert_eq!(row.status, OrderStatus::Unverifiable);
        assert_eq!(row.order.kind, OrderKind::Buy);
    }

    #[test]
    fn an_order_with_no_update_time_is_unverifiable() {
        let mut order = sell("000000000000000000000010", BRATON_ID, 1);
        order.updated_at = None;
        let row = status_of(order, vec![held(MOD_PATH, 1, None)], Some(SNAPSHOT_TIME));
        assert_eq!(row.status, OrderStatus::Unverifiable);
    }

    #[test]
    fn owned_quantity_sums_every_rank_of_one_card() {
        let row = status_of(
            sell("000000000000000000000010", MOD_ID, 3),
            vec![held(MOD_PATH, 2, None), held(MOD_PATH, 1, Some(5))],
            Some(SNAPSHOT_TIME),
        );
        assert_eq!(row.status, OrderStatus::Ok);
    }

    #[test]
    fn rank_zero_counts_only_its_exact_row() {
        let mut order = sell("000000000000000000000010", MOD_ID, 4);
        order.rank = Some(0);
        let row = status_of(
            order,
            vec![held(MOD_PATH, 1, None), held(MOD_PATH, 2, Some(5))],
            Some(SNAPSHOT_TIME),
        );
        assert_eq!(row.status, OrderStatus::Overshoot { owned: 1 });
    }

    #[test]
    fn rank_zero_with_ambiguous_catalog_path_is_unverifiable() {
        let mut json: serde_json::Value =
            serde_json::from_slice(include_bytes!("../../tests/fixtures/market_items.json"))
                .unwrap();
        let data = json["data"].as_array_mut().unwrap();
        let mut duplicate = data
            .iter()
            .find(|item| item["id"] == MOD_ID)
            .unwrap()
            .clone();
        duplicate["id"] = "another-item".into();
        duplicate["slug"] = "another-item".into();
        data.push(duplicate);
        let items = MarketItems::from_response(&serde_json::to_vec(&json).unwrap()).unwrap();
        let mut order = sell("000000000000000000000010", MOD_ID, 4);
        order.rank = Some(0);
        let snapshot = SnapshotMeta::new(
            SnapshotInstant::from_unix_seconds(SNAPSHOT_TIME).unwrap(),
            "build-for-test".into(),
            "test-source".into(),
        )
        .unwrap();
        let result = reconcile_orders(
            &[order],
            &items,
            &[held(MOD_PATH, 1, None)],
            Some(&snapshot),
        );
        assert_eq!(result[0].status, OrderStatus::Unverifiable);
    }

    #[test]
    fn a_maxed_copy_is_listable_when_the_collection_publishes_no_ceiling() {
        let items =
            MarketItems::from_response(include_bytes!("../../tests/fixtures/market_items.json"))
                .unwrap();
        let ceilingless = |rank| CollectionRow {
            max_rank: None,
            ..held(MOD_PATH, 1, Some(rank))
        };
        let maxed = ceilingless(5);
        assert!(at_max_rank(&items, &maxed));
        assert_eq!(
            listable_rows(&items, std::slice::from_ref(&maxed)),
            [maxed.id]
        );
        // A copy part-way up has no listing, and the bare stack lists at rank zero.
        assert!(!at_max_rank(&items, &ceilingless(3)));
        assert!(listable_rows(&items, &[ceilingless(3)]).is_empty());
        assert_eq!(
            listable_rows(&items, &[held(MOD_PATH, 1, None)]),
            [MOD_PATH]
        );
    }

    #[test]
    fn a_relic_order_is_unverifiable_rather_than_missing() {
        let row = status_of(
            sell("000000000000000000000010", RELIC_ID, 1),
            vec![held(&format!("{RELIC_BASE}Bronze"), 3, None)],
            Some(SNAPSHOT_TIME),
        );
        assert_eq!(row.status, OrderStatus::Unverifiable);
    }

    #[test]
    fn a_set_order_is_unverifiable_rather_than_missing() {
        let row = status_of(
            sell("000000000000000000000010", SET_ID, 1),
            vec![held(BRATON_PATH, 1, None)],
            Some(SNAPSHOT_TIME),
        );
        assert_eq!(row.status, OrderStatus::Unverifiable);
    }
}
