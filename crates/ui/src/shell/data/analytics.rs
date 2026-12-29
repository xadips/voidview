use crate::DataAnalysisRow;
use runtime::data::{DataSlice, Trade, TradeKind};
use runtime::market::{likely_trade_gift as gift, sized_fish as fish};
use std::collections::BTreeMap;

#[derive(Default)]
struct Totals {
    income: u128,
    expense: u128,
    quantity: u64,
    count: u64,
}
fn signed(value: i128) -> String {
    format!(
        "{}{}p",
        if value >= 0 { "+" } else { "" },
        super::number(value)
    )
}
impl Totals {
    fn add(&mut self, kind: TradeKind, platinum: u64, quantity: u32) {
        match kind {
            TradeKind::Sale => self.income += u128::from(platinum),
            TradeKind::Purchase => self.expense += u128::from(platinum),
            TradeKind::Exchange => {}
        }
        self.quantity += u64::from(quantity);
        self.count += 1;
    }
    fn row(self, name: &str, count: bool, max_flow: u128) -> DataAnalysisRow {
        DataAnalysisRow {
            name: name.into(),
            icon: Default::default(),
            image: Default::default(),
            has_image: false,
            share: if max_flow == 0 {
                0.0
            } else {
                (self.income + self.expense) as f32 / max_flow as f32
            },
            quantity: if count {
                self.count.to_string()
            } else {
                self.quantity.to_string()
            }
            .into(),
            income: format!("{}p", super::number(self.income as i128)).into(),
            expense: format!("{}p", super::number(self.expense as i128)).into(),
            net: signed(self.income as i128 - self.expense as i128).into(),
        }
    }
}
fn rows(map: BTreeMap<String, Totals>, count: bool) -> Vec<DataAnalysisRow> {
    let mut entries: Vec<_> = map.into_iter().collect();
    entries.sort_by(|a, b| {
        (b.1.income + b.1.expense)
            .cmp(&(a.1.income + a.1.expense))
            .then_with(|| a.0.cmp(&b.0))
    });
    let max_flow = entries.first().map_or(0, |(_, t)| t.income + t.expense);
    entries
        .into_iter()
        .map(|(name, total)| total.row(&name, count, max_flow))
        .collect()
}
pub(super) fn category_index(name: &str) -> usize {
    match name.trim().to_ascii_lowercase().as_str() {
        "set" | "bundle" => 0,
        "relic" | "relics" => 1,
        "sculpture" | "sculptures" => 2,
        "arcane" | "arcanes" => 3,
        "prime" | "prime part" => 4,
        "mod" | "mods" => 5,
        _ => 6,
    }
}
fn item_count(part: &str) -> Option<(&str, u32)> {
    let part = part.trim();
    if let Some((name, count)) = part.rsplit_once(" x ") {
        let count = count.parse::<u32>().ok()?;
        if count == 0 || name.trim().is_empty() {
            return None;
        }
        Some((name.trim(), count))
    } else if part.is_empty() {
        None
    } else {
        Some((part, 1))
    }
}

fn grouped_ranks(items: &[(&str, u32)], single_quantity: u32) -> Option<(String, u32)> {
    let mut name = None;
    let mut counts = BTreeMap::<usize, u32>::new();
    for (item, count) in items {
        let (base, rank) = super::art::marked_rank(item)?;
        if name.is_some_and(|existing| existing != base) {
            return None;
        }
        name = Some(base);
        let count = if items.len() == 1 && *count == 1 {
            single_quantity
        } else {
            *count
        };
        let sum = counts.get(&rank).copied().unwrap_or(0).checked_add(count)?;
        counts.insert(rank, sum);
    }
    let total = counts.values().try_fold(0u32, |a, b| a.checked_add(*b))?;
    let breakdown = counts
        .iter()
        .rev()
        .map(|(rank, count)| {
            if counts.len() == 1 {
                format!("Rank {rank}")
            } else {
                format!("Rank {rank} ×{count}")
            }
        })
        .collect::<Vec<_>>()
        .join(" · ");
    Some((format!("{} · {breakdown}", name?), total))
}

fn analytics_item(t: &Trade, gifts_excluded: &mut bool) -> (String, u32, String) {
    let fallback = || {
        let offer = super::ranked_offer(t);
        let category = super::display_category(t, offer.is_some()).to_owned();
        let quantity = offer.as_ref().map_or(t.quantity, |(_, count)| *count);
        (
            offer.map_or_else(|| super::art::clean_name(&t.item), |(name, _)| name),
            quantity,
            category,
        )
    };
    if !t.source.eq_ignore_ascii_case("EE.log") || t.kind == TradeKind::Exchange {
        return fallback();
    }
    let side = match t.item.split_once('→') {
        Some((offered, received)) => match t.kind {
            TradeKind::Sale => offered,
            TradeKind::Purchase => received,
            TradeKind::Exchange => unreachable!(),
        },
        None => t.item.as_str(),
    };
    let Some(parts) = side.split(", ").map(item_count).collect::<Option<Vec<_>>>() else {
        return fallback();
    };
    let parts: Vec<_> = parts
        .into_iter()
        .filter(|(name, _)| !name.eq_ignore_ascii_case("platinum"))
        .collect();
    if parts.is_empty() {
        return ("Unknown item".into(), t.quantity, "Other".into());
    }
    let non_gifts: Vec<_> = parts
        .iter()
        .copied()
        .filter(|(name, _)| !gift(name))
        .collect();
    let non_fish: Vec<_> = parts
        .iter()
        .copied()
        .filter(|(name, _)| !fish(name))
        .collect();
    // A common mod alongside fish may be the item being sold. If every item
    // is fish or every item is a gem, retain them as a possible real sale.
    let original_count = parts.len();
    let items = if !non_gifts.is_empty() {
        non_gifts
    } else if !non_fish.is_empty() {
        non_fish
    } else {
        parts
    };
    *gifts_excluded |= items.len() < original_count;
    let bundle_label = items
        .iter()
        .map(|(name, count)| {
            if *count == 1 {
                (*name).to_owned()
            } else {
                format!("{name} x {count}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut projected = t.clone();
    projected.item = items
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(", ");
    projected.quantity =
        if items.len() == 1 && !t.item.contains('→') && !t.item.contains(", ") && items[0].1 == 1
        {
            t.quantity
        } else {
            1
        };
    let ranked = grouped_ranks(&items, projected.quantity);
    let (name, quantity) = if let Some(result) = ranked.clone() {
        result
    } else if items.iter().all(|(name, _)| *name == items[0].0) {
        let Some(total) = items.iter().try_fold(0u32, |a, (_, n)| a.checked_add(*n)) else {
            return fallback();
        };
        (
            super::art::clean_name(items[0].0),
            if items.len() == 1 && total == 1 {
                projected.quantity
            } else {
                total
            },
        )
    } else {
        return (
            super::art::clean_name(&bundle_label),
            t.quantity,
            "Bundle".to_owned(),
        );
    };
    let lower = items[0].0.to_ascii_lowercase();
    let category = if lower.ends_with(" blueprint") && !lower.contains(" prime") {
        "Blueprint"
    } else if !t.category.eq_ignore_ascii_case("bundle") {
        super::display_category(t, ranked.is_some())
    } else if lower.contains(" relic") {
        "Relic"
    } else if lower.contains(" arcane") || lower.starts_with("arcane ") {
        "Arcane"
    } else if lower.ends_with(" set") {
        "Set"
    } else if lower.contains(" prime") {
        "Prime"
    } else {
        projected.category = "Other".into();
        super::display_category(&projected, false)
    };
    (name, quantity, category.to_owned())
}

pub(super) struct Projection {
    pub gifts_excluded: bool,
    pub count: i32,
    pub income: String,
    pub expense: String,
    pub net: String,
    pub categories: Vec<DataAnalysisRow>,
    pub sales: Vec<DataAnalysisRow>,
    pub purchases: Vec<DataAnalysisRow>,
    pub partners: Vec<DataAnalysisRow>,
}
pub(super) fn project(slice: &DataSlice, partners: bool) -> Projection {
    let mut total = Totals::default();
    let mut categories = BTreeMap::<String, Totals>::new();
    let mut sales = BTreeMap::<String, Totals>::new();
    let mut purchases = BTreeMap::<String, Totals>::new();
    let mut people = BTreeMap::<String, Totals>::new();
    let mut gifts_excluded = false;
    for t in &slice.trades {
        let (name, quantity, category) = analytics_item(t, &mut gifts_excluded);
        total.add(t.kind, t.platinum, quantity);
        categories
            .entry(category)
            .or_default()
            .add(t.kind, t.platinum, quantity);
        match t.kind {
            TradeKind::Sale => sales
                .entry(name)
                .or_default()
                .add(t.kind, t.platinum, quantity),
            TradeKind::Purchase => purchases
                .entry(name)
                .or_default()
                .add(t.kind, t.platinum, quantity),
            TradeKind::Exchange => {}
        }
        if partners && let Some(partner) = t.partner.as_deref() {
            people
                .entry(partner.to_owned())
                .or_default()
                .add(t.kind, t.platinum, quantity);
        }
    }
    let mut category_rows: Vec<_> = rows(categories, false).into_iter().take(50).collect();
    for row in &mut category_rows {
        row.icon = crate::shell::turnover::category_icon(category_index(row.name.as_str())).into();
    }
    let mut partner_rows: Vec<_> = rows(people, true).into_iter().take(20).collect();
    for row in &mut partner_rows {
        row.name = super::display_partner(row.name.as_str()).to_owned().into();
    }
    Projection {
        gifts_excluded,
        count: i32::try_from(total.count).unwrap_or(i32::MAX),
        income: format!("{}p", super::number(total.income as i128)),
        expense: format!("{}p", super::number(total.expense as i128)),
        net: signed(total.income as i128 - total.expense as i128),
        categories: category_rows,
        sales: rows(sales, false).into_iter().take(10).collect(),
        purchases: rows(purchases, false).into_iter().take(10).collect(),
        partners: partner_rows,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::data::Trade;
    fn analytics_item(t: &Trade) -> (String, u32, String) {
        super::analytics_item(t, &mut false)
    }

    #[test]
    fn logged_cash_projects_main_item_without_changing_history() {
        let trade = |kind, item: &str, quantity, category: &str| Trade {
            id: String::new(),
            at: 1,
            kind,
            item: item.into(),
            quantity,
            platinum: 45,
            partner: Some("Example".into()),
            source: "EE.log".into(),
            category: category.into(),
        };
        let cases = [
            (
                TradeKind::Sale,
                "Boar Prime Barrel, Goopolla (S)",
                "Boar Prime Barrel",
                1,
                "Prime",
            ),
            (
                TradeKind::Sale,
                "Goopolla (L), Cinta String Blueprint",
                "Cinta String Blueprint",
                1,
                "Blueprint",
            ),
            (
                TradeKind::Sale,
                "Spring-Loaded Blade (RARE RANK 0), Goopolla (S), Heart Nyth",
                "Spring-Loaded Blade · Rank 0",
                1,
                "Mod",
            ),
            (
                TradeKind::Purchase,
                "Platinum x 45, Goopolla (S) → Cunning Drift (RARE RANK 0)",
                "Cunning Drift · Rank 0",
                1,
                "Mod",
            ),
            (
                TradeKind::Sale,
                "Goopolla (S), Arcane Grace \u{e0aa}\u{e0a8} x 2, Arcane Grace \u{e0aa}\u{e0a8} → Platinum x 45",
                "Arcane Grace · Rank 1",
                3,
                "Arcane",
            ),
            (
                TradeKind::Sale,
                "Goopolla (S) x 4",
                "Goopolla (S)",
                4,
                "Other",
            ),
            (TradeKind::Sale, "Heart Nyth x 6", "Heart Nyth", 6, "Other"),
            (
                TradeKind::Sale,
                "Boar Prime Barrel, Cinta String Blueprint, Goopolla (S)",
                "Boar Prime Barrel, Cinta String Blueprint",
                1,
                "Bundle",
            ),
        ];
        for (kind, item, name, quantity, category) in cases {
            let t = trade(kind, item, 1, "Bundle");
            assert_eq!(
                analytics_item(&t),
                (name.into(), quantity, category.into()),
                "{item}"
            );
            assert_eq!(t.item, item);
        }
        for (kind, raw, expected, category) in [
            (
                TradeKind::Sale,
                "Mortus Lungfish (M), Lethal Momentum (RARE RANK 0), Kymaeros (S)",
                "Lethal Momentum · Rank 0",
                "Mod",
            ),
            (
                TradeKind::Purchase,
                "Platinum x 45, Goopolla (S) → Mortus Lungfish (M), Lethal Momentum (RARE RANK 0), Kymaeros (S)",
                "Lethal Momentum · Rank 0",
                "Mod",
            ),
            (
                TradeKind::Sale,
                "Mortus Lungfish (M), Vitality (COMMON RANK 0), Kymaeros (S)",
                "Vitality · Rank 0",
                "Mod",
            ),
            (
                TradeKind::Sale,
                "Vitality (COMMON RANK 5), Cinta String Blueprint",
                "Vitality · Rank 5, Cinta String Blueprint",
                "Bundle",
            ),
            (
                TradeKind::Sale,
                "Platinum x 1, Goopolla (S) → Platinum x 46",
                "Goopolla (S)",
                "Other",
            ),
            (
                TradeKind::Sale,
                "Platinum x 1, Goopolla (S), Kymaeros (S) → Platinum x 46",
                "Goopolla (S), Kymaeros (S)",
                "Bundle",
            ),
            (
                TradeKind::Sale,
                "Cinta String Blueprint",
                "Cinta String Blueprint",
                "Blueprint",
            ),
        ] {
            let t = trade(kind, raw, 1, "Bundle");
            let (name, _, actual_category) = analytics_item(&t);
            assert_eq!(
                (name.as_str(), actual_category.as_str()),
                (expected, category),
                "{raw}"
            );
        }
        assert!(!gift("Michael"));
        assert!(!gift("Mortar Lungfish"));
        assert!(!gift("Vitality (COMMON RANK 5)"));
        assert!(gift("Radian Sentirum"));
        let a = trade(TradeKind::Sale, "Boar Prime Barrel", 1, "Prime");
        let b = trade(
            TradeKind::Sale,
            "Boar Prime Barrel, Goopolla (S)",
            1,
            "Bundle",
        );
        let slice = DataSlice {
            trades: vec![a, b],
            ..Default::default()
        };
        let result = project(&slice, true);
        assert!(result.gifts_excluded);
        assert!(
            !project(
                &DataSlice {
                    trades: vec![trade(TradeKind::Sale, "Goopolla (S)", 1, "Other")],
                    ..Default::default()
                },
                false
            )
            .gifts_excluded
        );
        assert_eq!(result.sales.len(), 1);
        assert_eq!(result.sales[0].quantity, "2");
        assert_eq!(result.income, "90p");
        assert_eq!(result.partners[0].quantity, "2");
        let mut manual = trade(
            TradeKind::Sale,
            "Goopolla (S), Boar Prime Barrel",
            1,
            "Bundle",
        );
        manual.source = "manual".into();
        assert_eq!(analytics_item(&manual).0, manual.item);
        manual.source = "EE.log".into();
        manual.kind = TradeKind::Exchange;
        assert_eq!(analytics_item(&manual).0, manual.item);
    }

    #[test]
    fn categories_items_and_partners_sum_both_flows() {
        let trade = |kind, platinum, quantity| Trade {
            id: String::new(),
            at: 1,
            kind,
            item: "Item".into(),
            quantity,
            platinum,
            partner: Some("Private".into()),
            source: "manual".into(),
            category: "Mods".into(),
        };
        let slice = DataSlice {
            trades: vec![
                trade(TradeKind::Sale, 100, 2),
                trade(TradeKind::Purchase, 30, 1),
            ],
            ..Default::default()
        };
        let result = project(&slice, false);
        assert_eq!(result.net, "+70p");
        assert_eq!(signed(2136), "+2,136p");
        assert_eq!(signed(-2236), "-2,236p");
        assert_eq!(signed(0), "+0p");
        assert_eq!(category_index("Bundle"), 0);
        assert_eq!(category_index("Prime"), 4);
        assert_eq!(category_index("Prime part"), 4);
        assert_eq!(category_index("Mods"), 5);
        assert_eq!(category_index("other"), 6);
        assert_eq!(result.categories[0].income, "100p");
        assert_eq!(result.categories[0].expense, "30p");
        assert_eq!(result.sales[0].quantity, "2");
        assert_eq!(result.purchases[0].quantity, "1");
        assert!(result.partners.is_empty());
        let partners = project(&slice, true).partners;
        assert_eq!(partners[0].quantity, "2");
        assert_eq!(partners[0].net, "+70p");
        let mut platform = slice.clone();
        platform.trades[0].partner = Some("Private\u{e000}".into());
        assert!(
            project(&platform, true)
                .partners
                .iter()
                .all(|row| row.name == "Private")
        );
    }
}
