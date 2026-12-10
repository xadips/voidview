//! Catalogue-wide relic browser, independent of planner prices and value estimates.

use std::collections::{BTreeMap, BTreeSet};

use super::{OwnedCount, Rarity, group_tables, rarity::table_evidence};
use crate::collection::RelicHoldings;
use warframe_acquisition::{CatalogIndex, RelicDropTable, RelicRewardIndex};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowseDrop {
    pub name: String,
    pub rarity: Rarity,
    pub intact_chance: Option<String>,
    pub path: Option<String>,
    pub image_name: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowseRow {
    pub name: String,
    /// Canonical refinement identities represented by this grouped card.
    pub refinement_paths: Vec<String>,
    pub image_name: Option<String>,
    pub vaulted: Option<bool>,
    /// The total is exact only if all refinement paths and inventory absence are known.
    pub owned: Option<OwnedCount>,
    pub drops: Vec<BrowseDrop>,
    pub missions: Vec<String>,
}

fn owned_total(
    tables: &[Vec<&RelicDropTable>; 4],
    holdings: Option<(&BTreeMap<&str, u32>, bool)>,
) -> Option<OwnedCount> {
    let (counts, absence_known) = holdings?;
    let paths: BTreeSet<_> = tables
        .iter()
        .flatten()
        .map(|table| table.path.as_str())
        .collect();
    let count = paths.iter().fold(0_u32, |sum, path| {
        sum.saturating_add(counts.get(path).copied().unwrap_or(0))
    });
    let unrefinable = tables
        .iter()
        .flatten()
        .all(|table| table.name.ends_with(" Relic"));
    let paths_complete = unrefinable || tables.iter().all(|tier| !tier.is_empty());
    Some(OwnedCount {
        count,
        complete: absence_known && paths_complete,
    })
}

fn add_table_drops(
    drops: &mut BTreeMap<(String, usize), (BrowseDrop, bool)>,
    table: &RelicDropTable,
    catalog: Option<&CatalogIndex>,
    index: Option<&RelicRewardIndex>,
) {
    let evidence = table_evidence(table, index);
    let mut occurrences = BTreeMap::<&str, Vec<_>>::new();
    for (drop, evidence) in table.rewards.iter().zip(evidence) {
        if !drop.name.is_empty() {
            occurrences
                .entry(&drop.name)
                .or_default()
                .push((evidence, drop.chance_percent));
        }
    }
    for (name, mut evidence) in occurrences {
        evidence.sort_by_key(|(value, _)| value.rarity);
        for (index, (mut value, chance)) in evidence.into_iter().enumerate() {
            let chance = table
                .name
                .ends_with(" Intact")
                .then(|| {
                    chance
                        .filter(|value| value.is_finite())
                        .map(|value| format!("{value:.2}% Intact"))
                })
                .flatten();
            if let Some(paths) =
                catalog.and_then(|catalog| catalog.relic_reward_paths(&table.path, name))
            {
                if paths.len() == 1 {
                    let path = paths.first().expect("one path");
                    if value.path.as_ref().is_some_and(|known| known != path) {
                        value.rarity = Rarity::Unknown;
                        value.path = None;
                        value.image_name = None;
                        value.conflict = true;
                    } else {
                        value.path = Some(path.clone());
                    }
                } else {
                    value.rarity = Rarity::Unknown;
                    value.path = None;
                    value.image_name = None;
                    value.conflict = true;
                }
            }
            if let Some(art) = value
                .path
                .as_ref()
                .and_then(|path| catalog.and_then(|catalog| catalog.artwork_name(path)))
                && (!art.eq_ignore_ascii_case("blueprint.png") || value.image_name.is_none())
            {
                value.image_name = Some(art.to_owned());
            }
            let key = (name.to_owned(), index);
            drops
                .entry(key)
                .and_modify(|(drop, conflict)| {
                    if *conflict {
                        return;
                    }
                    if value.conflict
                        || (value.rarity != Rarity::Unknown
                            && drop.rarity != Rarity::Unknown
                            && value.rarity != drop.rarity)
                        || (value.path.is_some() && drop.path.is_some() && value.path != drop.path)
                    {
                        *conflict = true;
                        drop.rarity = Rarity::Unknown;
                        drop.path = None;
                        drop.image_name = None;
                    } else {
                        if let Some(chance) = &chance {
                            if drop.intact_chance.as_ref().is_some_and(|old| old != chance) {
                                drop.intact_chance = None;
                            } else {
                                drop.intact_chance = Some(chance.clone());
                            }
                        }
                        if drop.rarity == Rarity::Unknown {
                            drop.rarity = value.rarity;
                        }
                        if drop.path.is_none() {
                            drop.path = value.path.clone();
                        }
                        if drop.image_name.is_none() {
                            drop.image_name = value.image_name.clone();
                        }
                    }
                })
                .or_insert((
                    BrowseDrop {
                        name: name.to_owned(),
                        rarity: value.rarity,
                        intact_chance: chance,
                        path: value.path,
                        image_name: value.image_name,
                    },
                    value.conflict,
                ));
        }
    }
}

fn row(
    name: &str,
    tables: &[Vec<&RelicDropTable>; 4],
    holdings: Option<(&BTreeMap<&str, u32>, bool)>,
    catalog: Option<&CatalogIndex>,
    index: Option<&RelicRewardIndex>,
) -> BrowseRow {
    let mut drops = BTreeMap::<(String, usize), (BrowseDrop, bool)>::new();
    let mut vaulted = None;
    let mut first = true;
    let mut image_name = None;
    for table in tables.iter().flatten() {
        if first {
            vaulted = table.vaulted;
            first = false;
        } else if vaulted != table.vaulted {
            vaulted = None;
        }
        if image_name.is_none() {
            image_name = table.image_name.clone();
        }
        add_table_drops(&mut drops, table, catalog, index);
    }
    // Refinements are ordered Intact through Radiant; unrefinable relics also
    // occupy the first slot. Only use artwork for paths actually in this group.
    if image_name.is_none() {
        image_name = tables
            .iter()
            .flatten()
            .find_map(|table| catalog.and_then(|catalog| catalog.artwork_name(&table.path)))
            .map(str::to_owned);
    }
    BrowseRow {
        name: name.to_owned(),
        refinement_paths: tables
            .iter()
            .flatten()
            .map(|table| table.path.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        image_name,
        vaulted,
        missions: tables
            .iter()
            .flatten()
            .flat_map(|table| {
                index
                    .into_iter()
                    .flat_map(|index| index.missions(&table.path))
            })
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        owned: owned_total(tables, holdings),
        drops: {
            let mut result = drops
                .into_values()
                .map(|(drop, _)| drop)
                .collect::<Vec<_>>();
            result.sort_by(|a, b| a.rarity.cmp(&b.rarity).then_with(|| a.name.cmp(&b.name)));
            result
        },
    }
}

/// Return matching relics in name order, searching all drops before the UI pages the result.
pub fn browse(
    index: &RelicRewardIndex,
    holdings: Option<&RelicHoldings>,
    search: &str,
) -> Vec<BrowseRow> {
    browse_with_catalog(Some(index), None, holdings, search)
}

/// Browse pinned rows first, filling only missing refinement paths from validated item data.
pub fn browse_with_catalog(
    index: Option<&RelicRewardIndex>,
    catalog: Option<&CatalogIndex>,
    holdings: Option<&RelicHoldings>,
    search: &str,
) -> Vec<BrowseRow> {
    let mut tables = Vec::new();
    let mut seen = BTreeSet::new();
    for table in index.into_iter().flat_map(RelicRewardIndex::tables) {
        tables.push(table);
        seen.insert(table.path.as_str());
    }
    for (path, records) in catalog
        .into_iter()
        .flat_map(CatalogIndex::relic_table_groups)
    {
        if seen.contains(path) {
            continue;
        }
        if let Some((first, others)) = records.split_first()
            && others
                .iter()
                .all(|other| other.name == first.name && other.rewards == first.rewards)
        {
            tables.push(first);
        }
    }
    let needle = search.trim().to_lowercase();
    let counts = holdings.map(|holdings| {
        let mut counts = BTreeMap::new();
        for item in holdings.rows.iter() {
            let count = counts.entry(item.catalog_path()).or_insert(0_u32);
            *count = count.saturating_add(item.quantity);
        }
        (counts, holdings.absence_known)
    });
    group_tables(tables)
        .into_iter()
        .filter_map(|((name, _family), tables)| {
            let matches = needle.is_empty()
                || name.to_lowercase().contains(&needle)
                || tables.iter().flatten().any(|table| {
                    table.name.to_lowercase().contains(&needle)
                        || table.rewards.iter().any(|drop| {
                            !drop.name.is_empty() && drop.name.to_lowercase().contains(&needle)
                        })
                });
            if !matches {
                return None;
            }
            let row = row(
                name,
                &tables,
                counts
                    .as_ref()
                    .map(|(counts, complete)| (counts, *complete)),
                catalog,
                index,
            );
            (!row.drops.is_empty()).then_some(row)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::CollectionRow;
    use std::sync::Arc;

    #[test]
    fn new_projection_exposes_published_chance_rarity_and_sources() {
        let index = RelicRewardIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/FutureBronze","name":"Neo Z99 Intact",
           "missions":["Void/Test (Capture) - 6.25%"],
           "rewards":[{"item":{"name":"Future Prime Blueprint","uniqueName":"/Lotus/Recipes/Future"},
                       "chance":2.0,"rarity":"RARE","count":1}]}
        ]"#).unwrap();
        let rows = browse(&index, None, "Future Prime");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].drops[0].rarity, Rarity::Rare);
        assert_eq!(
            rows[0].drops[0].intact_chance.as_deref(),
            Some("2.00% Intact")
        );
        assert_eq!(rows[0].missions, ["Void/Test (Capture) - 6.25%"]);
    }

    #[test]
    fn conflicting_refinements_remain_neutral_after_third_observation() {
        let rows = [
            ("A", "Intact", [25.33, 25.33, 25.33, 11.0, 11.0, 2.0]),
            ("B", "Exceptional", [13.0, 23.33, 23.33, 23.33, 13.0, 4.0]),
            ("C", "Flawless", [20.0, 20.0, 20.0, 17.0, 17.0, 6.0]),
        ];
        let tables: Vec<_> = rows
            .iter()
            .map(|(suffix, tier, chances)| {
                serde_json::json!({
                    "uniqueName": format!("/Lotus/Types/Game/Projections/Test{suffix}"),
                    "name": format!("Lith Test {tier}"),
                    "rewards": chances.iter().enumerate().map(|(i, chance)|
                        serde_json::json!({"item":{"name":format!("Reward {i}")},"chance":chance})
                    ).collect::<Vec<_>>()
                })
            })
            .collect();
        let index =
            RelicRewardIndex::from_wfcd_json(&serde_json::to_vec(&tables).unwrap()).unwrap();
        let result = browse(&index, None, "");
        let conflicted = result[0]
            .drops
            .iter()
            .find(|drop| drop.name == "Reward 0")
            .unwrap();
        assert_eq!(conflicted.rarity, Rarity::Unknown);
        assert_eq!(result[0].drops.len(), 6);
    }

    #[test]
    fn duplicate_rewards_are_not_collapsed_across_refinements() {
        let records = serde_json::json!([
            {"uniqueName":"/Lotus/Types/Game/Projections/T2VoidProjectionABronze",
             "name":"Meso D1 Intact","rewards":[
                {"item":{"name":"Orthos Prime Handle"},"chance":25.33},
                {"item":{"name":"2X Forma Blueprint"},"chance":11.0},
                {"item":{"name":"Orthos Prime Blade"},"chance":11.0},
                {"item":{"name":"Dual Kamas Prime Blade"},"chance":2.0},
                {"item":{"name":"Lex Prime Blueprint"},"chance":25.33},
                {"item":{"name":"2X Forma Blueprint"},"chance":25.33}
             ]}
        ]);
        let index =
            RelicRewardIndex::from_wfcd_json(&serde_json::to_vec(&records).unwrap()).unwrap();
        let result = browse(&index, None, "forma");
        let forma = result[0]
            .drops
            .iter()
            .filter(|drop| drop.name == "2X Forma Blueprint")
            .collect::<Vec<_>>();
        assert_eq!(forma.len(), 2);
        assert_eq!(
            (forma[0].rarity, forma[1].rarity),
            (Rarity::Common, Rarity::Uncommon)
        );
        assert_eq!(result[0].drops.len(), 6);
        let catalog = CatalogIndex::from_wfcd_json(
            br#"[{
            "uniqueName":"/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint",
            "name":"Lex Prime Blueprint","type":"Blueprint","category":"Misc",
            "imageName":"blueprint.png","components":[]
        }]"#,
        )
        .unwrap();
        let with_catalog = browse_with_catalog(Some(&index), Some(&catalog), None, "forma");
        let lex = with_catalog[0]
            .drops
            .iter()
            .find(|drop| drop.name == "Lex Prime Blueprint")
            .unwrap();
        assert_eq!(
            lex.image_name.as_deref(),
            Some("LexPrime.png"),
            "generic icon must not replace exact recipe result artwork"
        );
    }

    fn index() -> RelicRewardIndex {
        let mut rows = Vec::new();
        for number in 0..30 {
            for (suffix, tier) in [
                ("A", "Intact"),
                ("B", "Exceptional"),
                ("C", "Flawless"),
                ("D", "Radiant"),
            ] {
                let mut rewards = vec![serde_json::json!({
                    "item": {"name": format!("Part {number}")}, "rarity": "Common"
                })];
                if number == 29 {
                    rewards.extend((0..7).map(|i| {
                        serde_json::json!({
                            "item": {"name": format!("{i}X Special Reward")},
                            "rarity": "Rare"
                        })
                    }));
                    if tier == "Radiant" {
                        rewards.push(serde_json::json!({
                            "item": {"name": "Radiant-only Reward"}, "rarity": "Uncommon"
                        }));
                    }
                }
                rows.push(serde_json::json!({
                    "uniqueName": format!("/Lotus/Types/Game/Projections/{number}{suffix}"),
                    "name": format!("Lith {number:02} {tier}"),
                    "vaulted": false,
                    "imageName": format!("Relic{suffix}.png"),
                    "rewards": rewards
                }));
            }
        }
        rows.push(serde_json::json!({
            "uniqueName": "/Lotus/Types/Game/Projections/LimitedA",
            "name": "Neo Incomplete Intact",
            "imageName": "../bad.png",
            "rewards": [{"item":{"name":"Incomplete"}}]
        }));
        rows.push(serde_json::json!({
            "uniqueName": "/Lotus/Types/Game/Projections/Eterna",
            "name": "Requiem Eterna Relic",
            "rewards": [{"item":{"name":"Requiem Reward"}}]
        }));
        RelicRewardIndex::from_wfcd_json(&serde_json::to_vec(&rows).unwrap()).unwrap()
    }

    #[test]
    fn grouped_relic_art_uses_known_paths_in_refinement_order() {
        let index = RelicRewardIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/TestBronze","name":"Axi Test Intact","rewards":[{"item":{"name":"Reward"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/TestGold","name":"Axi Test Flawless","rewards":[{"item":{"name":"Reward"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/OtherGold","name":"Axi Other Flawless","rewards":[{"item":{"name":"Reward"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/Eterna","name":"Requiem Eterna Relic","rewards":[{"item":{"name":"Reward"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/PinnedBronze","name":"Lith Pinned Intact","imageName":"pinned.png","rewards":[{"item":{"name":"Reward"}}]}
        ]"#).unwrap();
        let catalog = CatalogIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Parent","name":"Parent","type":"Warframe","category":"Warframes","masterable":true,"components":[
            {"uniqueName":"/Lotus/Types/Game/Projections/TestBronze","name":"Test Intact","imageName":"intact.png"},
            {"uniqueName":"/Lotus/Types/Game/Projections/TestGold","name":"Test Flawless","imageName":"flawless.png"},
            {"uniqueName":"/Lotus/Types/Game/Projections/OtherGold","name":"Other Flawless","imageName":"other.png"},
            {"uniqueName":"/Lotus/Types/Game/Projections/Eterna","name":"Eterna","imageName":"eterna.png"},
            {"uniqueName":"/Lotus/Types/Game/Projections/PinnedBronze","name":"Pinned","imageName":"catalog.png"}
          ]}
        ]"#).unwrap();
        let rows = browse_with_catalog(Some(&index), Some(&catalog), None, "");
        let art = |name: &str| {
            rows.iter()
                .find(|row| row.name == name)
                .unwrap()
                .image_name
                .as_deref()
        };
        assert_eq!(art("Axi Test"), Some("intact.png"));
        assert_eq!(art("Axi Other"), Some("other.png"));
        assert_eq!(art("Requiem Eterna"), Some("eterna.png"));
        assert_eq!(art("Lith Pinned"), Some("pinned.png"));
    }

    fn holdings(complete: bool, rows: &[(&str, u32)]) -> RelicHoldings {
        RelicHoldings {
            rows: Arc::from(
                rows.iter()
                    .map(|(path, quantity)| CollectionRow {
                        id: format!("/Lotus/Types/Game/Projections/{path}"),
                        quantity: *quantity,
                        ..Default::default()
                    })
                    .collect::<Vec<_>>(),
            ),
            absence_known: complete,
        }
    }

    #[test]
    fn searches_all_relics_and_unions_every_refinement_drop() {
        let index = index();
        let all = browse(&index, None, "");
        assert_eq!(all.len(), 32);
        assert_eq!(all[29].name, "Lith 29");
        assert_eq!(all[29].image_name.as_deref(), Some("RelicA.png"));
        assert_eq!(all[29].drops.len(), 9);
        assert_eq!(browse(&index, None, "  rAdIaNt-OnLy  ")[0].name, "Lith 29");
        let result = browse(&index, None, "6X sPeCiAl");
        assert!(
            result[0]
                .drops
                .iter()
                .any(|drop| drop.name == "6X Special Reward")
        );
        assert_eq!(browse(&index, None, "lith 29")[0].name, "Lith 29");
        assert_eq!(browse(&index, None, "lith 29 intact")[0].name, "Lith 29");
        assert_eq!(
            browse(&index, None, "requiem eterna relic")[0].name,
            "Requiem Eterna"
        );
        assert!(browse(&index, None, "missing").is_empty());
        assert_eq!(all[30].image_name, None);
    }

    #[test]
    fn owned_counts_require_full_tiers_and_verified_absence() {
        let index = index();
        let items = holdings(
            true,
            &[("29A", 3), ("29D", 2), ("LimitedA", 1), ("Eterna", 4)],
        );
        let rows = browse(&index, Some(&items), "");
        assert_eq!(
            rows[29].owned,
            Some(OwnedCount {
                count: 5,
                complete: true
            })
        );
        assert_eq!(
            rows[0].owned,
            Some(OwnedCount {
                count: 0,
                complete: true
            })
        );
        assert_eq!(
            rows[30].owned,
            Some(OwnedCount {
                count: 1,
                complete: false
            })
        );
        assert_eq!(
            rows[31].owned,
            Some(OwnedCount {
                count: 4,
                complete: true
            })
        );
        let partial = holdings(false, &[("29A", 3)]);
        assert_eq!(
            browse(&index, Some(&partial), "Lith 29")[0].owned,
            Some(OwnedCount {
                count: 3,
                complete: false
            })
        );
        assert_eq!(
            browse(&index, Some(&partial), "Lith 01")[0].owned,
            Some(OwnedCount {
                count: 0,
                complete: false
            })
        );
        assert_eq!(browse(&index, None, "Lith 29")[0].owned, None);
    }
}
