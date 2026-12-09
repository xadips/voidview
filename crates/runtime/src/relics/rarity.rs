//! Pinned reward identities and rarity, independent of price and ownership.
use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;
use warframe_acquisition::{RelicDropTable, RelicRewardIndex};

/// Rarity advertised by the game's relic reward export.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Rarity {
    Common,
    Uncommon,
    Rare,
    Unknown,
}

#[derive(Deserialize)]
struct Baseline {
    version: u32,
    groups: Vec<Vec<IndexedReward>>,
    relics: BTreeMap<String, usize>,
}

// Label, canonical reward path, count, rarity and canonical artwork filename.
#[derive(Deserialize)]
struct IndexedReward(String, String, u32, String, String);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Evidence {
    pub rarity: Rarity,
    pub path: Option<String>,
    pub image_name: Option<String>,
    pub conflict: bool,
}

fn baseline() -> Option<&'static Baseline> {
    static BASELINE: OnceLock<Option<Baseline>> = OnceLock::new();
    BASELINE
        .get_or_init(|| {
            serde_json::from_str::<Baseline>(include_str!("../../data/relic_rarity.json"))
                .ok()
                .filter(|index| index.version == 1)
        })
        .as_ref()
}

/// Only infer rarity when the entire standard table has the expected refinement chances.
fn probability_rarities(table: &RelicDropTable) -> Vec<Rarity> {
    let unknown = vec![Rarity::Unknown; table.rewards.len()];
    let (pattern, radiant) = match table.name.rsplit(' ').next() {
        Some("Intact") => ([2.0, 11.0, 11.0, 25.33, 25.33, 25.33], false),
        Some("Exceptional") => ([4.0, 13.0, 13.0, 23.33, 23.33, 23.33], false),
        Some("Flawless") => ([6.0, 17.0, 17.0, 20.0, 20.0, 20.0], false),
        Some("Radiant") => ([10.0, 16.67, 16.67, 16.67, 20.0, 20.0], true),
        _ => return unknown,
    };
    if table.rewards.len() != pattern.len() {
        return unknown;
    }
    let Some(mut chances) = table
        .rewards
        .iter()
        .enumerate()
        .map(|(index, reward)| {
            reward
                .chance_percent
                .filter(|c| c.is_finite())
                .map(|c| (index, c))
        })
        .collect::<Option<Vec<_>>>()
    else {
        return unknown;
    };
    chances.sort_by(|a, b| a.1.total_cmp(&b.1));
    if chances
        .iter()
        .zip(pattern)
        .any(|((_, chance), expected)| (chance - expected).abs() > 0.02)
    {
        return unknown;
    }
    let mut result = unknown;
    for (rank, (index, _)) in chances.into_iter().enumerate() {
        result[index] = if rank == 0 {
            Rarity::Rare
        } else if (radiant && rank <= 3) || (!radiant && rank >= 3) {
            Rarity::Common
        } else {
            Rarity::Uncommon
        };
    }
    result
}

fn validated_image(name: &str) -> Option<String> {
    (name != "." && name != ".." && warframe_domain::is_image_file_name(name, 256))
        .then(|| name.to_owned())
}

pub(super) fn table_evidence(
    table: &RelicDropTable,
    index: Option<&RelicRewardIndex>,
) -> Vec<Evidence> {
    let fallback = probability_rarities(table);
    let source = baseline().and_then(|index| {
        index
            .relics
            .get(&table.path)
            .and_then(|id| index.groups.get(*id))
    });
    table
        .rewards
        .iter()
        .enumerate()
        .map(|(position, reward)| {
            if let Some((path, count, rarity)) =
                index.and_then(|index| index.reward_evidence(&table.path, &reward.name))
                && count == super::quantity(&reward.name).0
            {
                return Evidence {
                    rarity: from_str(rarity),
                    path: Some(path.to_owned()),
                    image_name: {
                        let images = source
                            .into_iter()
                            .flatten()
                            .filter(|entry| {
                                entry.0 == reward.name && entry.1 == path && entry.2 == count
                            })
                            .filter_map(|entry| validated_image(&entry.4))
                            .collect::<std::collections::BTreeSet<_>>();
                        (images.len() == 1)
                            .then(|| images.into_iter().next())
                            .flatten()
                    },
                    conflict: false,
                };
            }
            let matching = source
                .into_iter()
                .flatten()
                .filter(|entry| {
                    entry.0 == reward.name && entry.2 == super::quantity(&reward.name).0
                })
                .collect::<Vec<_>>();
            let matching = if matching.len() > 1 {
                matching
                    .into_iter()
                    .filter(|entry| from_str(&entry.3) == fallback[position])
                    .collect::<Vec<_>>()
            } else {
                matching
            };
            match matching.as_slice() {
                [entry] => Evidence {
                    rarity: from_str(&entry.3),
                    path: Some(entry.1.clone()),
                    image_name: validated_image(&entry.4),
                    conflict: false,
                },
                [] if source.is_none() => Evidence {
                    rarity: fallback[position],
                    path: None,
                    image_name: None,
                    conflict: false,
                },
                _ => Evidence {
                    rarity: Rarity::Unknown,
                    path: None,
                    image_name: None,
                    conflict: true,
                },
            }
        })
        .collect()
}

fn from_str(value: &str) -> Rarity {
    match value {
        "COMMON" => Rarity::Common,
        "UNCOMMON" => Rarity::Uncommon,
        "RARE" => Rarity::Rare,
        _ => Rarity::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use warframe_acquisition::{RelicDrop, RelicDropTable};

    fn table(path: &str, name: &str, rewards: &[(&str, f64)]) -> RelicDropTable {
        RelicDropTable {
            path: path.into(),
            name: name.into(),
            vaulted: None,
            image_name: None,
            rewards: rewards
                .iter()
                .map(|(name, chance)| RelicDrop {
                    name: (*name).into(),
                    chance_percent: Some(*chance),
                })
                .collect(),
        }
    }

    #[test]
    fn official_rarity_uses_identity_count_and_preserves_duplicate_forma() {
        let meso = table(
            "/Lotus/Types/Game/Projections/T2VoidProjectionABronze",
            "Meso D1 Intact",
            &[
                ("Orthos Prime Handle", 25.33),
                ("2X Forma Blueprint", 11.0),
                ("Orthos Prime Blade", 11.0),
                ("Dual Kamas Prime Blade", 2.0),
                ("Lex Prime Blueprint", 25.33),
                ("2X Forma Blueprint", 25.33),
            ],
        );
        let evidence = table_evidence(&meso, None);
        assert_eq!(evidence[1].rarity, Rarity::Uncommon);
        assert_eq!(evidence[5].rarity, Rarity::Common);
        assert_eq!(evidence[1].path, evidence[5].path);
        assert!(evidence.iter().all(|item| item.image_name.is_some()));

        let mut wrong_count = meso.clone();
        wrong_count.rewards[1].name = "3X Forma Blueprint".into();
        assert_eq!(
            table_evidence(&wrong_count, None)[1].rarity,
            Rarity::Unknown
        );
    }

    #[test]
    fn official_identity_uses_baseline_art_only_for_matching_reward() {
        let path = "/Lotus/Types/Game/Projections/T2VoidProjectionABronze";
        let index = |name: &str, reward_path: &str, count: u32| {
            let records = serde_json::json!([{
                "uniqueName": path, "name": "Meso D1 Intact",
                "rewards": [{"item": {"name": name, "uniqueName": reward_path},
                    "count": count, "rarity": "RARE", "chance": 2.0}]
            }]);
            RelicRewardIndex::from_wfcd_json(&serde_json::to_vec(&records).unwrap()).unwrap()
        };
        let valid = index(
            "Lex Prime Blueprint",
            "/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint",
            1,
        );
        let evidence = table_evidence(&valid.tables()[0], Some(&valid));
        assert_eq!(evidence[0].rarity, Rarity::Rare);
        assert_eq!(evidence[0].image_name.as_deref(), Some("LexPrime.png"));

        let wrong_path = index(
            "Lex Prime Blueprint",
            "/Lotus/Types/Recipes/Weapons/DifferentBlueprint",
            1,
        );
        assert_eq!(
            table_evidence(&wrong_path.tables()[0], Some(&wrong_path))[0].image_name,
            None
        );
        let wrong_count = index(
            "2X Lex Prime Blueprint",
            "/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint",
            2,
        );
        assert_eq!(
            table_evidence(&wrong_count.tables()[0], Some(&wrong_count))[0].image_name,
            None
        );
    }

    #[test]
    fn requiem_eterna_has_eight_common_rewards() {
        let relic = table(
            "/Lotus/Types/Game/Projections/T5VoidProjectionImmortalOmniA",
            "Requiem Eterna Relic",
            &[
                ("Lohk", 9.5),
                ("Xata", 9.5),
                ("Jahu", 9.5),
                ("Vome", 9.5),
                ("Ris", 9.5),
                ("Fass", 9.5),
                ("Netra", 9.5),
                ("Khra", 9.5),
            ],
        );
        let evidence = table_evidence(&relic, None);
        assert_eq!(evidence.len(), 8);
        assert!(
            evidence
                .iter()
                .all(|item| item.rarity == Rarity::Common && item.image_name.is_some())
        );
    }

    #[test]
    fn fallback_requires_all_six_expected_chances() {
        let mut table = table(
            "/Lotus/Types/Game/Projections/NewRelic",
            "Lith Z1 Radiant",
            &[
                ("rare", 10.0),
                ("common-a", 16.67),
                ("common-b", 16.67),
                ("common-c", 16.67),
                ("uncommon-a", 20.0),
                ("uncommon-b", 20.0),
            ],
        );
        assert_eq!(
            table_evidence(&table, None)
                .iter()
                .map(|item| item.rarity)
                .collect::<Vec<_>>(),
            [
                Rarity::Rare,
                Rarity::Common,
                Rarity::Common,
                Rarity::Common,
                Rarity::Uncommon,
                Rarity::Uncommon
            ]
        );
        table.rewards[0].chance_percent = Some(9.0);
        assert!(
            table_evidence(&table, None)
                .iter()
                .all(|item| item.rarity == Rarity::Unknown)
        );
    }
}
