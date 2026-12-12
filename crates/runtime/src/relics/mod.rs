//! Relic reward value queries over the public drop tables and verified holdings.

mod browser;
mod picker;
mod rarity;

pub use browser::{BrowseDrop, BrowseRow, browse, browse_with_catalog};
pub use picker::{Recommendation, Recommendations, recommend};
pub use rarity::Rarity;

use crate::collection::RelicHoldings;
use std::collections::{BTreeMap, BTreeSet};
use warframe_acquisition::{
    CatalogIndex, PriceTable, RelicDropTable, RelicRewardIndex, RewardCatalogEntry,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Currency {
    #[default]
    Platinum,
    Ducats,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VaultFilter {
    #[default]
    All,
    Available,
    Vaulted,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Sort {
    #[default]
    Name,
    Owned,
    Intact,
    Exceptional,
    Flawless,
    Radiant,
}

#[derive(Clone, Debug, Default)]
pub struct Query {
    pub era: Option<String>,
    pub owned_only: bool,
    pub vault: VaultFilter,
    pub currency: Currency,
    /// One selected relic and up to three other Radiant copies of the same relic.
    pub players: u8,
    pub sort: Sort,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OwnedCount {
    pub count: u32,
    pub complete: bool,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub name: String,
    pub vaulted: Option<bool>,
    pub unrefinable: bool,
    /// Counts by refinement, unknown until a verified live inventory read.
    pub owned: Option<[Option<OwnedCount>; 4]>,
    /// Expected best selectable reward, by refinement.
    pub values: [Option<f64>; 4],
    /// Gain against Intact for the same squad size and currency.
    pub gains: [Option<f64>; 4],
}

fn tier(name: &str) -> Option<(&str, usize)> {
    ["Intact", "Exceptional", "Flawless", "Radiant"]
        .iter()
        .enumerate()
        .find_map(|(i, tier)| {
            name.strip_suffix(tier)
                .and_then(|base| base.strip_suffix(' '))
                .map(|base| (base, i))
        })
}

type TableGroups<'a> = BTreeMap<(&'a str, &'a str), [Vec<&'a RelicDropTable>; 4]>;

fn group_tables<'a>(tables: impl IntoIterator<Item = &'a RelicDropTable>) -> TableGroups<'a> {
    let mut grouped = TableGroups::new();
    for table in tables {
        let group = tier(&table.name).or_else(|| {
            (!table.rewards.is_empty())
                .then(|| table.name.strip_suffix(" Relic"))
                .flatten()
                .map(|base| (base, 0))
        });
        if let Some((base, refinement)) = group {
            let family = ["Bronze", "Silver", "Gold", "Platinum"]
                .iter()
                .find_map(|suffix| table.path.strip_suffix(suffix))
                .unwrap_or(base);
            grouped.entry((base, family)).or_default()[refinement].push(table);
        }
    }
    grouped
}

fn quantity(name: &str) -> (u32, &str) {
    name.split_once("X ")
        .and_then(|(count, rest)| {
            count
                .parse::<u32>()
                .ok()
                .filter(|n| *n > 0)
                .map(|n| (n, rest))
        })
        .unwrap_or((1, name))
}

fn ducat_index(entries: &[RewardCatalogEntry]) -> BTreeMap<&str, Option<u32>> {
    let mut values = BTreeMap::new();
    for entry in entries {
        let value = (entry.ducats > 0).then_some(entry.ducats);
        values
            .entry(entry.name.as_str())
            .and_modify(|current| {
                if *current != value {
                    *current = None;
                }
            })
            .or_insert(value);
    }
    values
}

fn ducats(entries: &BTreeMap<&str, Option<u32>>, name: &str) -> Option<u32> {
    let (count, item) = quantity(name);
    let value = entries.get(item).or_else(|| {
        item.strip_suffix(" Blueprint")
            .and_then(|base| entries.get(base))
    })?;
    (*value)?.checked_mul(count)
}

fn reward_value(
    name: &str,
    currency: Currency,
    prices: Option<&PriceTable>,
    entries: Option<&BTreeMap<&str, Option<u32>>>,
) -> Option<f64> {
    let (count, item) = quantity(name);
    if matches!(
        item,
        "Forma Blueprint" | "Kuva" | "Riven Sliver" | "Exilus Weapon Adapter Blueprint"
    ) {
        return Some(0.0);
    }
    if currency == Currency::Ducats
        && matches!(
            item,
            "Ayatan Amber Star"
                | "Lohk"
                | "Xata"
                | "Jahu"
                | "Vome"
                | "Fass"
                | "Ris"
                | "Netra"
                | "Khra"
        )
    {
        return Some(0.0);
    }
    match currency {
        Currency::Platinum => prices?.price_for(item)?.checked_mul(count).map(f64::from),
        Currency::Ducats => ducats(entries?, name).map(f64::from),
    }
}

/// A rounded source table is normalized only when its mass is within 0.05 percentage points of 100.
fn distribution(
    table: &RelicDropTable,
    currency: Currency,
    prices: Option<&PriceTable>,
    entries: Option<&BTreeMap<&str, Option<u32>>>,
    values: &mut BTreeMap<String, Option<f64>>,
) -> Option<Vec<(f64, f64)>> {
    if table.rewards.is_empty() {
        return None;
    }
    let mut outcomes = Vec::with_capacity(table.rewards.len());
    let mut sum = 0.0;
    for reward in &table.rewards {
        let chance = reward.chance_percent?;
        if !chance.is_finite() || chance <= 0.0 || chance > 100.0 {
            return None;
        }
        let value = *values
            .entry(reward.name.clone())
            .or_insert_with(|| reward_value(&reward.name, currency, prices, entries));
        let value = value?;
        outcomes.push((value, chance));
        sum += chance;
    }
    if (sum - 100.0_f64).abs() > 0.05 {
        return None;
    }
    for outcome in &mut outcomes {
        outcome.1 /= sum;
    }
    Some(outcomes)
}

fn expected(selected: &[(f64, f64)], radiant: &[(f64, f64)], players: u8) -> f64 {
    let mut values: Vec<f64> = selected.iter().chain(radiant).map(|item| item.0).collect();
    values.sort_by(f64::total_cmp);
    values.dedup_by(|a, b| a.total_cmp(b).is_eq());
    let mut previous_cdf = 0.0;
    let mut result = 0.0;
    let last = values.len().saturating_sub(1);
    for (index, value) in values.into_iter().enumerate() {
        let cdf = |dist: &[(f64, f64)]| {
            dist.iter()
                .filter(|(v, _)| *v <= value)
                .map(|(_, p)| p)
                .sum::<f64>()
                .clamp(0.0, 1.0)
        };
        let current_cdf = if index == last {
            1.0
        } else {
            cdf(selected) * cdf(radiant).powi(i32::from(players.saturating_sub(1)))
        };
        result += value * (current_cdf - previous_cdf).max(0.0);
        previous_cdf = current_cdf;
    }
    result
}

/// Query all relics. Missing input produces unknown values rather than a partial estimate.
pub fn query(
    index: &RelicRewardIndex,
    catalog: Option<&CatalogIndex>,
    prices: Option<&PriceTable>,
    holdings: Option<&RelicHoldings>,
    query: &Query,
) -> Vec<Row> {
    let grouped = group_tables(index.tables());
    let reward_entries = catalog.map(CatalogIndex::reward_entries);
    let entries = reward_entries.as_deref().map(ducat_index);
    let mut reward_values = BTreeMap::new();
    let holdings_by_path = holdings.map(|items| {
        let mut counts = BTreeMap::new();
        for item in items.rows.iter() {
            let value = counts.entry(item.catalog_path()).or_insert(0_u32);
            *value = value.saturating_add(item.quantity);
        }
        counts
    });
    let mut rows = Vec::new();
    for ((name, _family), tables) in grouped {
        if query
            .era
            .as_deref()
            .is_some_and(|era| name.split_whitespace().next() != Some(era))
        {
            continue;
        }
        let mut vaults = tables.iter().flatten().map(|table| table.vaulted);
        let vaulted = vaults
            .next()
            .flatten()
            .filter(|value| vaults.all(|other| other == Some(*value)));
        if matches!(query.vault, VaultFilter::Available) && vaulted != Some(false)
            || matches!(query.vault, VaultFilter::Vaulted) && vaulted != Some(true)
        {
            continue;
        }
        let owned = holdings_by_path.as_ref().map(|counts| {
            std::array::from_fn(|i| {
                if tables[i].is_empty() {
                    return None;
                }
                let paths: BTreeSet<_> =
                    tables[i].iter().map(|table| table.path.as_str()).collect();
                let mut total = 0_u32;
                let complete = holdings.is_some_and(|items| items.absence_known);
                for path in paths {
                    if let Some(count) = counts.get(path) {
                        total = total.saturating_add(*count);
                    }
                }
                Some(OwnedCount {
                    count: total,
                    complete,
                })
            })
        });
        if query.owned_only
            && !owned.is_some_and(|counts| counts.iter().flatten().any(|n| n.count > 0))
        {
            continue;
        }
        let distributions: [Option<Vec<(f64, f64)>>; 4] = std::array::from_fn(|i| {
            let (table, rest) = tables[i].split_first()?;
            if rest.iter().any(|other| other.rewards != table.rewards) {
                return None;
            }
            distribution(
                table,
                query.currency,
                prices,
                entries.as_ref(),
                &mut reward_values,
            )
        });
        let players = query.players.clamp(1, 4);
        let values = std::array::from_fn(|i| {
            distributions[i].as_deref().and_then(|selected| {
                let radiant = if players == 1 {
                    selected
                } else {
                    distributions[3].as_deref()?
                };
                Some(expected(selected, radiant, players))
            })
        });
        let gains = std::array::from_fn(|i| Some(values[i]? - values[0]?));
        rows.push(Row {
            name: name.to_owned(),
            vaulted,
            unrefinable: tables[0].iter().any(|table| table.name.ends_with(" Relic")),
            owned,
            values,
            gains,
        });
    }
    sort_rows(&mut rows, query.sort);
    rows
}

fn sort_rows(rows: &mut [Row], sort: Sort) {
    rows.sort_by(|a, b| {
        let ordering = match sort {
            Sort::Name => a.name.cmp(&b.name),
            Sort::Owned => b
                .owned
                .map(|c| c.iter().flatten().map(|v| u64::from(v.count)).sum::<u64>())
                .cmp(
                    &a.owned
                        .map(|c| c.iter().flatten().map(|v| u64::from(v.count)).sum::<u64>()),
                ),
            sort => {
                let i = match sort {
                    Sort::Intact => 0,
                    Sort::Exceptional => 1,
                    Sort::Flawless => 2,
                    Sort::Radiant => 3,
                    _ => unreachable!(),
                };
                match (a.values[i], b.values[i]) {
                    (Some(a), Some(b)) => b.total_cmp(&a),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                }
            }
        };
        ordering.then_with(|| a.name.cmp(&b.name))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::CollectionRow;
    use std::sync::Arc;
    use warframe_acquisition::{RelicDrop, RelicDropTable};

    fn drop(name: &str, chance: f64) -> RelicDrop {
        RelicDrop {
            name: name.to_owned(),
            chance_percent: Some(chance),
        }
    }
    fn table(name: &str, rewards: Vec<RelicDrop>) -> RelicDropTable {
        RelicDropTable {
            name: name.to_owned(),
            path: format!("/Lotus/Types/Game/Projections/{name}"),
            vaulted: Some(false),
            image_name: None,
            rewards,
        }
    }
    fn prices() -> PriceTable {
        PriceTable::from_dump_json(
            br#"{
            "Expensive Prime Blueprint": [{"order_type":"sell","median":20,"volume":4}],
            "Cheap Prime Part": [{"order_type":"sell","median":5,"volume":4}]
        }"#,
            "2026-07-27",
        )
        .unwrap()
    }
    #[test]
    fn exact_best_of_squad_and_refinement_gain() {
        let selected = [(0.0, 0.75), (20.0, 0.25)];
        let radiant = [(0.0, 0.5), (20.0, 0.5)];
        assert!((expected(&selected, &radiant, 1) - 5.0).abs() < 1e-10);
        assert!((expected(&selected, &radiant, 2) - 12.5).abs() < 1e-10);
        assert!((expected(&selected, &radiant, 4) - 18.125).abs() < 1e-10);
    }
    #[test]
    fn rounded_mass_and_known_forma_are_handled_without_inventing_prices() {
        let good = table(
            "Lith A1 Intact",
            vec![
                drop("Cheap Prime Part", 25.33),
                drop("2X Forma Blueprint", 25.33),
                drop("Expensive Prime Blueprint", 49.33),
            ],
        );
        let outcomes = distribution(
            &good,
            Currency::Platinum,
            Some(&prices()),
            None,
            &mut BTreeMap::new(),
        )
        .unwrap();
        assert!((outcomes.iter().map(|(_, p)| p).sum::<f64>() - 1.0).abs() < 1e-12);
        assert_eq!(outcomes[1].0, 0.0);
        let incomplete = table("Lith A1 Intact", vec![drop("Cheap Prime Part", 76.0)]);
        assert!(distribution_fn(&incomplete, &prices()).is_none());
        let unknown = table("Lith A1 Intact", vec![drop("Unknown Reward", 100.0)]);
        assert!(distribution_fn(&unknown, &prices()).is_none());
        let forma = table("Lith A1 Intact", vec![drop("Forma Blueprint", 100.0)]);
        assert_eq!(
            distribution(&forma, Currency::Ducats, None, None, &mut BTreeMap::new()),
            Some(vec![(0.0, 1.0)])
        );
    }
    fn distribution_fn(table: &RelicDropTable, prices: &PriceTable) -> Option<Vec<(f64, f64)>> {
        super::distribution(
            table,
            Currency::Platinum,
            Some(prices),
            None,
            &mut BTreeMap::new(),
        )
    }
    #[test]
    fn conflicting_ducats_and_blueprint_aliases_remain_unknown() {
        let entries = vec![
            RewardCatalogEntry {
                name: "Prime Blade".into(),
                ducats: 45,
            },
            RewardCatalogEntry {
                name: "Prime Blade".into(),
                ducats: 65,
            },
            RewardCatalogEntry {
                name: "Prime Chassis".into(),
                ducats: 15,
            },
        ];
        let lookup = ducat_index(&entries);
        assert_eq!(ducats(&lookup, "Prime Blade Blueprint"), None);
        assert_eq!(ducats(&lookup, "Prime Chassis Blueprint"), Some(15));
        assert_eq!(ducats(&lookup, "2X Prime Chassis Blueprint"), Some(30));
        assert_eq!(ducats(&lookup, "Unknown Blueprint"), None);
    }
    #[test]
    fn requiem_table_values_nonmarket_drops_and_requires_tradeable_quotes() {
        let table = table(
            "Requiem I Intact",
            vec![
                drop("Exilus Weapon Adapter Blueprint", 2.0),
                drop("Lohk", 11.0),
                drop("Xata", 11.0),
                drop("1200X Kuva", 25.33),
                drop("Ayatan Amber Star", 25.33),
                drop("Riven Sliver", 25.33),
            ],
        );
        let prices = PriceTable::from_dump_json(
            br#"{
            "Lohk": [{"order_type":"sell","median":10,"volume":4}],
            "Xata": [{"order_type":"sell","median":20,"volume":4}],
            "Ayatan Amber Star": [{"order_type":"sell","median":4,"volume":4}]
        }"#,
            "2026-07-27",
        )
        .unwrap();
        let values = distribution(
            &table,
            Currency::Platinum,
            Some(&prices),
            None,
            &mut BTreeMap::new(),
        )
        .unwrap();
        assert!(
            (expected(&values, &values, 1) - (11.0 * 10.0 + 11.0 * 20.0 + 25.33 * 4.0) / 99.99)
                .abs()
                < 1e-10
        );
        let ducats =
            distribution(&table, Currency::Ducats, None, None, &mut BTreeMap::new()).unwrap();
        assert_eq!(expected(&ducats, &ducats, 1), 0.0);
        let empty = PriceTable::default();
        assert!(
            distribution(
                &table,
                Currency::Platinum,
                Some(&empty),
                None,
                &mut BTreeMap::new()
            )
            .is_none()
        );
        assert_eq!(reward_value("Unknown", Currency::Ducats, None, None), None);
    }

    #[test]
    fn observed_single_path_is_lower_bound_with_partial_coverage() {
        let index = RelicRewardIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/A","name":"Lith D1 Intact","rewards":[{"chance":100,"item":{"name":"Cheap Prime Part"}}]}
        ]"#).unwrap();
        let holdings = RelicHoldings {
            absence_known: false,
            rows: Arc::from([CollectionRow {
                id: "/Lotus/Types/Game/Projections/A".into(),
                quantity: 2,
                ..Default::default()
            }]),
        };
        let rows = super::query(
            &index,
            None,
            Some(&prices()),
            Some(&holdings),
            &Query::default(),
        );
        assert_eq!(
            rows[0].owned.unwrap()[0],
            Some(OwnedCount {
                count: 2,
                complete: false
            })
        );
    }
    #[test]
    fn unrefinable_relic_remains_visible_with_incomplete_drop_table() {
        let index = RelicRewardIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/Eterna","name":"Requiem Eterna Relic","vaulted":true,"rewards":[{"chance":76,"item":{"name":"Cheap Prime Part"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/Generic","name":"Requiem Relic","rewards":[]}
        ]"#).unwrap();
        let rows = super::query(&index, None, Some(&prices()), None, &Query::default());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Requiem Eterna");
        assert!(rows[0].unrefinable);
        assert_eq!(rows[0].values, [None; 4]);
    }
    #[test]
    fn repeated_paths_preserve_positive_counts_with_partial_coverage() {
        let index = RelicRewardIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/A","name":"Lith G12 Intact","rewards":[{"chance":100,"item":{"name":"Cheap Prime Part"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/B","name":"Lith G12 Intact","rewards":[{"chance":100,"item":{"name":"Cheap Prime Part"}}]}
        ]"#).unwrap();
        let holdings = RelicHoldings {
            absence_known: false,
            rows: Arc::from([CollectionRow {
                id: "/Lotus/Types/Game/Projections/A".into(),
                quantity: 3,
                ..Default::default()
            }]),
        };
        let query = Query {
            owned_only: true,
            ..Default::default()
        };
        let rows = super::query(&index, None, Some(&prices()), Some(&holdings), &query);
        assert_eq!(
            rows[0].owned.unwrap()[0],
            Some(OwnedCount {
                count: 3,
                complete: false
            })
        );
        assert_eq!(rows[0].values[0], Some(5.0));
    }
    #[test]
    fn same_named_projection_families_stay_distinct() {
        let index = RelicRewardIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/FamilyABronze","name":"Lith Z1 Intact","rewards":[{"chance":100,"item":{"name":"Cheap Prime Part"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/FamilyAPlatinum","name":"Lith Z1 Radiant","rewards":[{"chance":100,"item":{"name":"Cheap Prime Part"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/FamilyBBronze","name":"Lith Z1 Intact","rewards":[{"chance":100,"item":{"name":"Expensive Prime Blueprint"}}]}
        ]"#).unwrap();
        let grouped = super::group_tables(index.tables());
        assert_eq!(grouped.len(), 2);
        assert!(
            grouped
                .values()
                .any(|tiers| !tiers[0].is_empty() && !tiers[3].is_empty())
        );
        let rows = super::query(&index, None, Some(&prices()), None, &Query::default());
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn conflicting_duplicate_tables_have_unknown_value() {
        let index = RelicRewardIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/A","name":"Lith D1 Intact","rewards":[{"chance":100,"item":{"name":"Cheap Prime Part"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/B","name":"Lith D1 Intact","rewards":[{"chance":100,"item":{"name":"Expensive Prime Blueprint"}}]}
        ]"#).unwrap();
        let rows = super::query(&index, None, Some(&prices()), None, &Query::default());
        assert_eq!(rows[0].values[0], None);
    }
    #[test]
    fn filters_counts_and_sort_use_verified_evidence() {
        let json = br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","vaulted":true,"rewards":[{"chance":100,"item":{"name":"Cheap Prime Part"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Platinum","name":"Lith A1 Radiant","vaulted":true,"rewards":[{"chance":100,"item":{"name":"Expensive Prime Blueprint"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/B1Bronze","name":"Axi B1 Intact","vaulted":false,"rewards":[{"chance":100,"item":{"name":"Expensive Prime Blueprint"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/B1Platinum","name":"Axi B1 Radiant","vaulted":false,"rewards":[{"chance":100,"item":{"name":"Expensive Prime Blueprint"}}]}
        ]"#;
        let index = RelicRewardIndex::from_wfcd_json(json).unwrap();
        let holdings = RelicHoldings {
            absence_known: true,
            rows: Arc::from([CollectionRow {
                id: "/Lotus/Types/Game/Projections/A1Bronze".into(),
                quantity: 3,
                ..Default::default()
            }]),
        };
        let mut query = Query {
            players: 2,
            sort: Sort::Intact,
            ..Default::default()
        };
        let rows = super::query(&index, None, Some(&prices()), Some(&holdings), &query);
        assert_eq!(rows[0].name, "Axi B1");
        let lith = &rows[1];
        assert_eq!(
            lith.owned,
            Some([
                Some(OwnedCount {
                    count: 3,
                    complete: true
                }),
                None,
                None,
                Some(OwnedCount {
                    count: 0,
                    complete: true
                })
            ])
        );
        assert_eq!(lith.values[0], Some(20.0));
        assert_eq!(lith.gains[3], Some(0.0));
        query.owned_only = true;
        assert_eq!(
            super::query(&index, None, Some(&prices()), None, &query).len(),
            0
        );
        assert_eq!(
            super::query(&index, None, Some(&prices()), Some(&holdings), &query).len(),
            1
        );
        query.vault = VaultFilter::Available;
        assert!(super::query(&index, None, Some(&prices()), Some(&holdings), &query).is_empty());
        query.owned_only = false;
        query.era = Some("Lith".into());
        query.vault = VaultFilter::Vaulted;
        assert_eq!(
            super::query(&index, None, Some(&prices()), None, &query)[0].name,
            "Lith A1"
        );
    }
}
