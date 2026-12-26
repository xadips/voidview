use crate::DataAnalysisRow;
use runtime::data::{DataSlice, TradeKind};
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
pub(super) struct Projection {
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
    for t in &slice.trades {
        let offer = super::ranked_offer(t);
        let category = super::display_category(t, offer.is_some());
        let quantity = offer.as_ref().map_or(t.quantity, |(_, count)| *count);
        let name = offer.map_or_else(|| super::art::clean_name(&t.item), |(name, _)| name);
        total.add(t.kind, t.platinum, quantity);
        categories
            .entry(category.to_owned())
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
