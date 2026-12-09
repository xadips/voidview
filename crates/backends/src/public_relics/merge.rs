use super::probabilities;
use crate::public_drops::DropTables;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use warframe_acquisition::{CatalogFetch, parse_official_relics};

pub(super) fn merge(
    baseline: &[u8],
    exports: &[Vec<u8>],
    drops: Option<&DropTables>,
    drops_current: bool,
    revision: Option<&str>,
) -> Result<Vec<u8>, CatalogFetch> {
    let mut rows: Vec<Value> =
        serde_json::from_slice(baseline).map_err(|_| CatalogFetch::Unavailable)?;
    if rows.len() > 20_000 || exports.len() != 8 {
        return Err(CatalogFetch::Unavailable);
    }
    rows.retain(|row| {
        row.get("uniqueName").and_then(Value::as_str) != Some("/Voidview/RelicSource")
    });
    if let Some(revision) = revision {
        rows.push(json!({"uniqueName": "/Voidview/RelicSource", "sourceRevision": revision}));
    }
    let mut paths: BTreeMap<String, usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(index, row)| Some((row.get("uniqueName")?.as_str()?.to_owned(), index)))
        .collect();
    let relics = parse_official_relics(&exports[0]).map_err(|_| CatalogFetch::Unavailable)?;
    let families = reward_families(&relics);
    let single_eterna = single_eterna(&relics);
    let names = reward_names(&rows, exports)?;
    let mut budget = encoded_size(&rows)?;
    for relic in relics {
        let refinement = refinement(&relic.unique_name);
        let family_name = relic.name.strip_suffix(" Relic").unwrap_or(&relic.name);
        let published_refinement = refinement.or_else(|| {
            (single_eterna && relic.name == "Requiem Eterna Relic").then_some("Intact")
        });
        let unambiguous = families
            .get(&relic.name)
            .is_some_and(|signatures| signatures.len() == 1);
        let previous = paths
            .get(&relic.unique_name)
            .and_then(|position| rows[*position].get("rewards"))
            .and_then(Value::as_array);
        let rewards = project_rewards(
            &relic,
            &names,
            drops,
            published_refinement,
            family_name,
            unambiguous,
            previous,
        );
        let name = family_name;
        let missions: Vec<&str> = if unambiguous {
            drops
                .map_or(&[][..], |table| table.missions(family_name))
                .iter()
                .map(String::as_str)
                .filter(|label| valid_name(label))
                .collect()
        } else {
            Vec::new()
        };
        let display =
            refinement.map_or_else(|| relic.name.clone(), |level| format!("{name} {level}"));
        let additions = encoded_size(&rewards)?
            .saturating_add(encoded_size(&missions)?)
            .saturating_add(128)
            .saturating_add(relic.unique_name.len().saturating_mul(2))
            .saturating_add(display.len().saturating_mul(2));
        if let Some(position) = paths.get(&relic.unique_name).copied() {
            let row = &mut rows[position];
            let removed = encoded_size(&row.get("rewards"))?
                .saturating_add(encoded_size(&row.get("missions"))?);
            budget = budget.saturating_sub(removed).saturating_add(additions);
            if budget > MAX_OUTPUT {
                return Err(CatalogFetch::TooLarge);
            }
            row["name"] = json!(display);
            row["vaulted"] = if drops_current && !missions.is_empty() {
                json!(false)
            } else {
                Value::Null
            };
            row["rewards"] = json!(rewards);
            row["missions"] = json!(missions);
        } else {
            if rows.len() >= 20_000 {
                return Err(CatalogFetch::TooLarge);
            }
            budget = budget.saturating_add(additions);
            if budget > MAX_OUTPUT {
                return Err(CatalogFetch::TooLarge);
            }
            paths.insert(relic.unique_name.clone(), rows.len());
            rows.push(
                json!({"uniqueName": relic.unique_name, "name": display, "rewards": rewards, "missions": missions, "vaulted": if drops_current && !missions.is_empty() { Some(false) } else { None }}),
            );
        }
    }
    let mut output = BoundedOutput(Vec::new());
    serde_json::to_writer(&mut output, &rows).map_err(|_| CatalogFetch::Unavailable)?;
    Ok(output.0)
}

fn project_rewards(
    relic: &warframe_acquisition::OfficialRelic,
    names: &BTreeMap<String, String>,
    drops: Option<&DropTables>,
    published_refinement: Option<&str>,
    family_name: &str,
    unambiguous: bool,
    previous: Option<&Vec<Value>>,
) -> Vec<Value> {
    let same_identity = same_rewards(previous, relic, names);
    let labels = probabilities::labels(&relic.relic_rewards, names);
    let proof = if unambiguous {
        drops.zip(published_refinement).and_then(|(table, level)| {
            probabilities::resolve(
                table.rewards(family_name, level),
                &relic.relic_rewards,
                &labels,
            )
        })
    } else {
        None
    };
    let mut rewards = Vec::new();
    for (index, reward) in relic.relic_rewards.iter().enumerate() {
        let path = reward.reward_name.replace("/Lotus/StoreItems/", "/Lotus/");
        let name = names.get(&path).cloned().unwrap_or_else(|| {
            let tail = path.rsplit('/').next().unwrap_or("unknown");
            let label: String = tail.chars().take(120).collect();
            format!("Unknown reward ({label})")
        });
        let label = if reward.item_count > 1 {
            format!("{}X {name}", reward.item_count)
        } else {
            name
        };
        let chance = if unambiguous {
            proof.as_ref().map(|values| values[index]).or_else(|| {
                let repeated = labels
                    .iter()
                    .filter(|candidate| candidate.as_deref() == Some(label.to_lowercase().as_str()))
                    .count()
                    > 1;
                if repeated {
                    None
                } else {
                    drops.and_then(|table| {
                        published_refinement
                            .and_then(|level| table.chance(family_name, level, &label))
                    })
                }
            })
        } else {
            None
        };
        let chance = chance.or_else(|| {
            if !unambiguous || !same_identity {
                return None;
            }
            previous?
                .iter()
                .find(|old| {
                    old_reward_matches(old, &path, reward.item_count, &reward.rarity, &label)
                })?
                .get("chance")?
                .as_f64()
        });
        rewards.push(json!({"item": {"name": label, "uniqueName": path}, "chance": chance, "rarity": reward.rarity, "count": reward.item_count}));
    }
    rewards
}

fn same_rewards(
    previous: Option<&Vec<Value>>,
    relic: &warframe_acquisition::OfficialRelic,
    names: &BTreeMap<String, String>,
) -> bool {
    let labels: Vec<_> = relic
        .relic_rewards
        .iter()
        .map(|reward| {
            let path = reward.reward_name.replace("/Lotus/StoreItems/", "/Lotus/");
            names.get(&path).map(|name| {
                if reward.item_count > 1 {
                    format!("{}X {name}", reward.item_count)
                } else {
                    name.clone()
                }
            })
        })
        .collect();
    previous.is_some_and(|previous| {
        previous.len() == relic.relic_rewards.len()
            && labels.iter().all(Option::is_some)
            && labels.iter().collect::<BTreeSet<_>>().len() == labels.len()
            && relic
                .relic_rewards
                .iter()
                .zip(&labels)
                .all(|(reward, label)| {
                    let path = reward.reward_name.replace("/Lotus/StoreItems/", "/Lotus/");
                    previous.iter().any(|old| {
                        old_reward_matches(
                            old,
                            &path,
                            reward.item_count,
                            &reward.rarity,
                            label.as_deref().unwrap_or(""),
                        )
                    })
                })
    })
}

fn old_reward_matches(old: &Value, path: &str, count: u32, rarity: &str, label: &str) -> bool {
    let old_path = old.pointer("/item/uniqueName").and_then(Value::as_str);
    if old_path == Some(path) {
        return old.get("count").and_then(Value::as_u64) == Some(u64::from(count))
            && old.get("rarity").and_then(Value::as_str) == Some(rarity);
    }
    old_path.is_some_and(|value| value.starts_with("/Lotus/Types/Game/Projections/"))
        && old
            .pointer("/item/name")
            .and_then(Value::as_str)
            .is_some_and(|name| name.eq_ignore_ascii_case(label))
}

fn single_eterna(relics: &[warframe_acquisition::OfficialRelic]) -> bool {
    relics
        .iter()
        .filter(|relic| relic.name == "Requiem Eterna Relic")
        .count()
        == 1
}

fn reward_families(
    relics: &[warframe_acquisition::OfficialRelic],
) -> BTreeMap<String, BTreeSet<Vec<(String, u32)>>> {
    let mut families = BTreeMap::<String, BTreeSet<Vec<(String, u32)>>>::new();
    for relic in relics {
        let mut signature: Vec<_> = relic
            .relic_rewards
            .iter()
            .map(|reward| (reward.reward_name.clone(), reward.item_count))
            .collect();
        signature.sort();
        families
            .entry(relic.name.clone())
            .or_default()
            .insert(signature);
    }
    families
}

fn valid_name(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

fn valid_path(value: &str) -> bool {
    value.starts_with("/Lotus/") && value.len() <= 512 && !value.chars().any(char::is_control)
}

const MAX_OUTPUT: usize = 64 * 1024 * 1024;

#[derive(Default)]
struct Counter(usize);

impl Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        if self.0 > MAX_OUTPUT {
            return Err(io::Error::other("relic projection exceeds size limit"));
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encoded_size(value: &impl serde::Serialize) -> Result<usize, CatalogFetch> {
    let mut counter = Counter::default();
    serde_json::to_writer(&mut counter, value).map_err(|_| CatalogFetch::TooLarge)?;
    Ok(counter.0)
}

struct BoundedOutput(Vec<u8>);

impl Write for BoundedOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) > MAX_OUTPUT {
            return Err(io::Error::other("relic projection exceeds size limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn reward_names(
    rows: &[Value],
    exports: &[Vec<u8>],
) -> Result<BTreeMap<String, String>, CatalogFetch> {
    let mut names = BTreeMap::new();
    for (bytes, key) in exports[2..].iter().zip([
        "ExportResources",
        "ExportWarframes",
        "ExportWeapons",
        "ExportSentinels",
        "ExportUpgrades",
        "ExportCustoms",
    ]) {
        let value: Value = serde_json::from_slice(bytes).map_err(|_| CatalogFetch::Unavailable)?;
        for item in value
            .get(key)
            .and_then(Value::as_array)
            .ok_or(CatalogFetch::Unavailable)?
        {
            if let (Some(path), Some(name)) = (
                item.get("uniqueName").and_then(Value::as_str),
                item.get("name").and_then(Value::as_str),
            ) && valid_path(path)
                && valid_name(name)
            {
                let label = name.strip_prefix("<ARCHWING> ").unwrap_or(name);
                names.insert(path.to_owned(), label.to_owned());
            }
        }
    }
    let recipes: Value =
        serde_json::from_slice(&exports[1]).map_err(|_| CatalogFetch::Unavailable)?;
    for recipe in recipes
        .get("ExportRecipes")
        .and_then(Value::as_array)
        .ok_or(CatalogFetch::Unavailable)?
    {
        if let (Some(path), Some(result)) = (
            recipe.get("uniqueName").and_then(Value::as_str),
            recipe.get("resultType").and_then(Value::as_str),
        ) && valid_path(path)
            && valid_path(result)
            && let Some(name) = names.get(result).cloned()
        {
            names.insert(path.to_owned(), format!("{name} Blueprint"));
        }
    }
    let mut historical = BTreeMap::<String, BTreeSet<String>>::new();
    for row in rows {
        if let Some(rewards) = row.get("rewards").and_then(Value::as_array) {
            for reward in rewards {
                if let (Some(path), Some(name)) = (
                    reward.pointer("/item/uniqueName").and_then(Value::as_str),
                    reward.pointer("/item/name").and_then(Value::as_str),
                ) && valid_path(path)
                    && !path.starts_with("/Lotus/Types/Game/Projections/")
                    && !name.starts_with("Unknown reward (")
                    && valid_name(name)
                {
                    historical
                        .entry(path.replace("/Lotus/StoreItems/", "/Lotus/"))
                        .or_default()
                        .insert(name.to_owned());
                }
            }
        }
    }
    for (path, candidates) in historical {
        if candidates.len() == 1
            && let Some(name) = candidates.into_iter().next()
        {
            names.entry(path).or_insert(name);
        }
    }
    Ok(names)
}

fn refinement(path: &str) -> Option<&'static str> {
    [
        ("Bronze", "Intact"),
        ("Silver", "Exceptional"),
        ("Gold", "Flawless"),
        ("Platinum", "Radiant"),
    ]
    .into_iter()
    .find_map(|(suffix, name)| path.ends_with(suffix).then_some(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projected_size_guard_stops_before_exceeding_limit() {
        let mut counter = Counter(MAX_OUTPUT - 1);
        assert!(counter.write_all(b"ab").is_err());
    }

    #[test]
    fn single_eterna_uses_intact_table_and_customs_resolve_recipe() {
        let exports = vec![
            br#"{"ExportRelicArcane":[{"uniqueName":"/Lotus/Types/Game/Projections/Eterna","name":"Requiem Eterna Relic","relicRewards":[{"rewardName":"/Lotus/StoreItems/Recipes/Collar","itemCount":1,"rarity":"RARE"}]}]}"#.to_vec(),
            br#"{"ExportRecipes":[{"uniqueName":"/Lotus/Recipes/Collar","resultType":"/Lotus/Customs/Collar"}]}"#.to_vec(),
            br#"{"ExportResources":[]}"#.to_vec(),
            br#"{"ExportWarframes":[]}"#.to_vec(),
            br#"{"ExportWeapons":[]}"#.to_vec(),
            br#"{"ExportSentinels":[]}"#.to_vec(),
            br#"{"ExportUpgrades":[]}"#.to_vec(),
            br#"{"ExportCustoms":[{"uniqueName":"/Lotus/Customs/Collar","name":"Kavasa Prime Kubrow Collar"}]}"#.to_vec(),
        ];
        let html = br#"<h3 id="missionRewards"><h3 id="relicRewards"><tr><th>Requiem Eterna Relic (Intact)</th></tr><tr><td>Kavasa Prime Kubrow Collar Blueprint</td><td>Rare (2.00%)</td></tr><h3 id="keyRewards">"#;
        let drops = DropTables::parse(html).unwrap();
        let bytes = merge(b"[]", &exports, Some(&drops), true, None).unwrap();
        let index = warframe_acquisition::RelicRewardIndex::from_wfcd_json(&bytes).unwrap();
        assert_eq!(
            index.tables()[0].rewards[0].name,
            "Kavasa Prime Kubrow Collar Blueprint"
        );
        assert_eq!(index.tables()[0].rewards[0].chance_percent, Some(2.0));
        assert_eq!(index.tables()[0].name, "Requiem Eterna Relic");
    }

    #[test]
    fn new_projection_uses_recipe_result_names_and_intrinsic_rarity() {
        let baseline = br#"[]"#;
        let exports = vec![
            br#"{"ExportRelicArcane":[{"uniqueName":"/Lotus/Types/Game/Projections/NewBronze","name":"Neo N99 Relic","relicRewards":[{"rewardName":"/Lotus/StoreItems/Items/Rare","itemCount":1,"rarity":"RARE"},{"rewardName":"/Lotus/StoreItems/Items/Uncommon","itemCount":1,"rarity":"UNCOMMON"},{"rewardName":"/Lotus/StoreItems/Items/Uncommon2","itemCount":1,"rarity":"UNCOMMON"},{"rewardName":"/Lotus/StoreItems/Recipes/New","itemCount":1,"rarity":"COMMON"},{"rewardName":"/Lotus/StoreItems/Items/Common","itemCount":2,"rarity":"COMMON"},{"rewardName":"/Lotus/StoreItems/Items/Common2","itemCount":1,"rarity":"COMMON"}]}]}"#.to_vec(),
            br#"{"ExportRecipes":[{"uniqueName":"/Lotus/Recipes/New","resultType":"/Lotus/Items/New"}]}"#.to_vec(),
            br#"{"ExportResources":[{"uniqueName":"/Lotus/Items/Rare","name":"Rare"},{"uniqueName":"/Lotus/Items/Uncommon","name":"Uncommon"},{"uniqueName":"/Lotus/Items/Uncommon2","name":"Uncommon Two"},{"uniqueName":"/Lotus/Items/New","name":"New Prime"},{"uniqueName":"/Lotus/Items/Common","name":"Forma"},{"uniqueName":"/Lotus/Items/Common2","name":"Common"}]}"#.to_vec(),
            br#"{"ExportWarframes":[]}"#.to_vec(),
            br#"{"ExportWeapons":[]}"#.to_vec(),
            br#"{"ExportSentinels":[]}"#.to_vec(),
            br#"{"ExportUpgrades":[]}"#.to_vec(),
            br#"{"ExportCustoms":[]}"#.to_vec(),
        ];
        let html = br#"<h3 id="missionRewards"><tr><th>Void/Hepit</th></tr><tr><td>Neo N99 Relic</td><td>Rare (6.25%)</td></tr><h3 id="relicRewards"><tr><th>Neo N99 Relic (Intact)</th></tr><tr><td>New Prime Blueprint</td><td>Common (25.33%)</td></tr><h3 id="keyRewards">"#;
        let html = String::from_utf8(html.to_vec()).unwrap().replace(
            "<h3 id=\"relicRewards\">",
            &format!(
                "{}<h3 id=\"relicRewards\">",
                "<tr><td>Neo N99 Relic</td><td>Rare (6.25%)</td></tr>".repeat(39)
            ),
        );
        let drops = DropTables::parse(html.as_bytes()).unwrap();
        let bytes = merge(baseline, &exports, Some(&drops), true, None).unwrap();
        let index = warframe_acquisition::RelicRewardIndex::from_wfcd_json(&bytes).unwrap();
        let path = "/Lotus/Types/Game/Projections/NewBronze";
        assert_eq!(index.tables()[0].name, "Neo N99 Intact");
        assert_eq!(
            index.reward_evidence(path, "New Prime Blueprint"),
            Some(("/Lotus/Recipes/New", 1, "COMMON"))
        );
        assert_eq!(index.tables()[0].rewards[3].chance_percent, Some(25.33));
        assert_eq!(index.tables()[0].vaulted, Some(false));
        assert_eq!(index.missions(path).len(), 40);
        let retained = merge(baseline, &exports, Some(&drops), false, None).unwrap();
        let retained = warframe_acquisition::RelicRewardIndex::from_wfcd_json(&retained).unwrap();
        assert_eq!(retained.tables()[0].vaulted, None);
        let mut previous: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
        for reward in previous[0]["rewards"].as_array_mut().unwrap() {
            reward["item"]["uniqueName"] = json!(path);
            reward["chance"] = json!(9.0);
            reward.as_object_mut().unwrap().remove("count");
            reward.as_object_mut().unwrap().remove("rarity");
        }
        let previous = serde_json::to_vec(&previous).unwrap();
        let restored = merge(&previous, &exports, None, false, None).unwrap();
        let restored = warframe_acquisition::RelicRewardIndex::from_wfcd_json(&restored).unwrap();
        assert_eq!(restored.tables()[0].rewards[3].chance_percent, Some(9.0));
        assert_eq!(
            index.reward_evidence(path, "2X Forma"),
            Some(("/Lotus/Items/Common", 2, "COMMON"))
        );
    }
}
