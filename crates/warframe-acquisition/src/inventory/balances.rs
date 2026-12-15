use super::model::{InventoryBalances, RawInventory};

pub(super) fn inventory_balances(raw: &RawInventory) -> InventoryBalances {
    // Missing or malformed sections do not establish an absent balance.
    let misc = |path: &str| {
        if !raw.misc_items.valid_stack_counts() {
            return None;
        }
        raw.misc_items
            .rows
            .iter()
            .filter(|row| row.get("ItemType").and_then(serde_json::Value::as_str) == Some(path))
            .try_fold(0_u64, |sum, row| {
                sum.checked_add(row.get("ItemCount")?.as_u64()?)
            })
    };
    InventoryBalances {
        platinum: raw.premium_credits.as_u64(),
        credits: raw.regular_credits.as_u64(),
        endo: raw.fusion_points.as_u64(),
        trades_remaining: raw.trades_remaining.as_u64(),
        ducats: misc("/Lotus/Types/Items/MiscItems/PrimeBucks"),
        aya: misc("/Lotus/Types/Items/MiscItems/SchismKey"),
        vitus: misc("/Lotus/Types/Items/MiscItems/Elitium"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balances_preserve_missing_and_malformed_fields() {
        let raw: RawInventory = serde_json::from_str(
            r#"{
            "LastInventorySync": {}, "PremiumCredits": 120, "RegularCredits": -1,
            "FusionPoints": 42, "TradesRemaining": "3",
            "MiscItems": [{"ItemType":"/Lotus/Types/Items/MiscItems/PrimeBucks","ItemCount": 5},
                          {"ItemType":"/Lotus/Types/Items/MiscItems/SchismKey","ItemCount": 2}]
        }"#,
        )
        .unwrap();
        let b = inventory_balances(&raw);
        assert_eq!(
            (b.platinum, b.credits, b.endo, b.trades_remaining),
            (Some(120), None, Some(42), None)
        );
        assert_eq!((b.ducats, b.aya, b.vitus), (Some(5), Some(2), Some(0)));
        let partial: RawInventory = serde_json::from_str(r#"{"LastInventorySync":{},"MiscItems":[{"ItemType":"/Lotus/Types/Items/MiscItems/PrimeBucks","ItemCount":7},{}]}"#).unwrap();
        assert_eq!(inventory_balances(&partial).ducats, None);
        let absent: RawInventory = serde_json::from_str(r#"{"LastInventorySync":{}}"#).unwrap();
        assert_eq!(inventory_balances(&absent).aya, None);
    }
}
