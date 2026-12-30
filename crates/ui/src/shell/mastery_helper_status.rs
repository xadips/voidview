use runtime::Slices;

pub(super) fn helper_status(slices: &Slices, view: i32, count: usize, now: u64) -> String {
    let collection = &slices.collection;
    if crate::collection::helper_holdings(collection).is_none() || !slices.mastery.available {
        if super::super::freshness::inventory_updating(slices) {
            "Updating inventory…".to_owned()
        } else {
            "Live mastery evidence unavailable. Select Full access and refresh inventory and item data".to_owned()
        }
    } else {
        let item_label = if count == 1 { "item" } else { "items" };
        let evidence = match view {
            1 => {
                "Owned relic routes use observed drops. Each opening selects one reward. Missing recipe or drop data can hide routes."
            }
            2 => {
                "Cached estimates cover missing tracked tradable parts. Seller stock and other costs are unknown."
            }
            _ => {
                "Actions use observed inventory, recipes, relics and prices. Recipe and cost coverage may be partial."
            }
        };
        let saved = if collection.saved_mastery_helper_holdings.is_some() {
            let notice = crate::collection::saved_notice(collection, now);
            if super::super::freshness::inventory_updating(slices)
                && collection.inventory != runtime::collection::RefreshState::Running
            {
                format!("{notice} · inventory refreshing · ")
            } else {
                format!("{notice} · ")
            }
        } else {
            String::new()
        };
        format!("{saved}{count} {item_label} · {evidence}")
    }
}
