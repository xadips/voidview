use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::CatalogError;

/// One reward as published by Digital Extremes for a projection.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfficialRelicReward {
    pub reward_name: String,
    pub item_count: u32,
    pub rarity: String,
}

/// A projection and its rewards from the public export.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfficialRelic {
    pub unique_name: String,
    pub name: String,
    #[serde(default)]
    pub relic_rewards: Vec<OfficialRelicReward>,
}

#[derive(Deserialize)]
struct OfficialExport {
    #[serde(rename = "ExportRelicArcane")]
    relics: Vec<OfficialRelic>,
}

/// Read reward-bearing projections from a validated public export.
pub fn parse_official_relics(bytes: &[u8]) -> Result<Vec<OfficialRelic>, CatalogError> {
    let export: OfficialExport =
        serde_json::from_slice(bytes).map_err(|_| CatalogError::InvalidJson)?;
    if export.relics.len() > 20_000 {
        return Err(CatalogError::InvalidMetadata);
    }
    let mut paths = BTreeSet::new();
    let mut relics = Vec::new();
    for relic in export.relics {
        if !relic
            .unique_name
            .starts_with("/Lotus/Types/Game/Projections/")
            || relic.relic_rewards.is_empty()
        {
            continue;
        }
        if relic.unique_name.len() > 512
            || relic.unique_name.chars().any(char::is_control)
            || relic.name.trim().is_empty()
            || relic.name.len() > 256
            || relic.name.chars().any(char::is_control)
            || !paths.insert(relic.unique_name.clone())
            || relic.relic_rewards.len() > 32
            || relic.relic_rewards.iter().any(|reward| {
                !reward.reward_name.starts_with("/Lotus/")
                    || reward.reward_name.len() > 512
                    || reward.reward_name.chars().any(char::is_control)
                    || reward.item_count == 0
                    || reward.item_count > 1_000_000
                    || !matches!(
                        reward.rarity.as_str(),
                        "COMMON" | "UNCOMMON" | "RARE" | "LEGENDARY"
                    )
            })
        {
            return Err(CatalogError::InvalidMetadata);
        }
        relics.push(relic);
    }
    if relics.is_empty() {
        return Err(CatalogError::InvalidMetadata);
    }
    Ok(relics)
}

#[derive(Clone, Debug, Default)]
pub struct RelicRewardIndex {
    rewards: BTreeMap<String, BTreeSet<String>>,
    records: Vec<RelicDropTable>,
    evidence: BTreeMap<(String, String), (String, u32, String)>,
    missions: BTreeMap<String, Vec<String>>,
    source_revision: Option<String>,
}

impl RelicRewardIndex {
    pub fn from_wfcd_json(bytes: &[u8]) -> Result<Self, CatalogError> {
        let records: Vec<RelicRecord> =
            serde_json::from_slice(bytes).map_err(|_| CatalogError::InvalidJson)?;
        Ok(Self::from_records(records))
    }

    pub(crate) fn from_records(records: Vec<RelicRecord>) -> Self {
        let mut rewards = BTreeMap::new();
        let mut tables = Vec::new();
        let mut evidence = BTreeMap::new();
        let mut ambiguous = BTreeSet::new();
        let mut missions = BTreeMap::new();
        let mut source_revision = None;
        for record in records {
            if record.unique_name == "/Voidview/RelicSource" {
                source_revision = record.source_revision.clone();
                continue;
            }
            if !record
                .unique_name
                .starts_with("/Lotus/Types/Game/Projections/")
            {
                continue;
            }
            let names = record
                .rewards
                .iter()
                .map(|reward| reward.item.name.trim().to_owned())
                .filter(|name| !name.is_empty())
                .collect::<BTreeSet<_>>();
            if !names.is_empty() {
                rewards.insert(record.unique_name.clone(), names);
            }
            if !record.missions.is_empty() {
                missions.insert(record.unique_name.clone(), record.missions.clone());
            }
            for reward in &record.rewards {
                if let (Some(path), Some(rarity), Some(count)) =
                    (&reward.item.unique_name, &reward.rarity, reward.count)
                {
                    let key = (record.unique_name.clone(), reward.item.name.clone());
                    let value = (path.clone(), count, rarity.clone());
                    if evidence
                        .get(&key)
                        .is_some_and(|existing| existing != &value)
                    {
                        evidence.remove(&key);
                        ambiguous.insert(key);
                    } else if !ambiguous.contains(&key) {
                        evidence.insert(key, value);
                    }
                }
            }
            tables.push(RelicDropTable {
                path: record.unique_name,
                name: record.name,
                vaulted: record.vaulted,
                image_name: image_name(record.image_name.as_deref()),
                rewards: record
                    .rewards
                    .into_iter()
                    .map(|reward| RelicDrop {
                        name: reward.item.name.trim().to_owned(),
                        chance_percent: reward.chance,
                    })
                    .collect(),
            });
        }
        Self {
            rewards,
            records: tables,
            evidence,
            missions,
            source_revision,
        }
    }

    /// The original per-refinement tables, including incomplete metadata when the source omitted it.
    pub fn tables(&self) -> &[RelicDropTable] {
        &self.records
    }

    pub fn source_revision(&self) -> Option<&str> {
        self.source_revision.as_deref()
    }

    pub fn missions(&self, projection: &str) -> &[String] {
        self.missions.get(projection).map_or(&[], Vec::as_slice)
    }

    /// Reward identity, quantity and intrinsic rarity, when the source supplied them.
    pub fn reward_evidence(&self, projection: &str, name: &str) -> Option<(&str, u32, &str)> {
        self.evidence
            .get(&(projection.to_owned(), name.to_owned()))
            .map(|(path, count, rarity)| (path.as_str(), *count, rarity.as_str()))
    }

    /// Every reward a relic in the index can drop, spelled as the relic tables and the reward
    /// screen spell it: "2X Forma Blueprint", "Lavos Prime Chassis Blueprint". A reward several
    /// relics share comes once per relic.
    pub fn reward_names(&self) -> impl Iterator<Item = &str> {
        self.rewards.values().flatten().map(String::as_str)
    }

    /// The unique reward names for the supplied relic paths, in name order.
    pub fn reward_names_for_projection_paths(&self, projection_paths: &[String]) -> Vec<&str> {
        projection_paths
            .iter()
            .filter_map(|path| self.rewards.get(path))
            .flatten()
            .map(String::as_str)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

/// A source relic refinement and its reward distribution.
#[derive(Clone, Debug)]
pub struct RelicDropTable {
    pub path: String,
    pub name: String,
    pub vaulted: Option<bool>,
    /// Validated WFCD artwork filename for this refinement.
    pub image_name: Option<String>,
    pub rewards: Vec<RelicDrop>,
}

/// The source chance in percent, which may be absent or rounded.
#[derive(Clone, Debug, PartialEq)]
pub struct RelicDrop {
    pub name: String,
    pub chance_percent: Option<f64>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RelicRecord {
    unique_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    vaulted: Option<bool>,
    #[serde(default)]
    image_name: Option<String>,
    #[serde(default)]
    rewards: Vec<RelicReward>,
    #[serde(default)]
    missions: Vec<String>,
    #[serde(default)]
    source_revision: Option<String>,
}

impl RelicRecord {
    pub(crate) fn is_bounded(&self) -> bool {
        fn text(value: &str, limit: usize) -> bool {
            value.len() <= limit && !value.chars().any(char::is_control)
        }
        text(&self.unique_name, 512)
            && text(&self.name, 256)
            && self
                .image_name
                .as_deref()
                .is_none_or(|value| text(value, 256))
            && self
                .source_revision
                .as_deref()
                .is_none_or(|value| text(value, 512))
            && self.rewards.len() <= 32
            && self.missions.len() <= 512
            && self.missions.iter().all(|value| text(value, 256))
            && self.rewards.iter().all(|reward| {
                text(&reward.item.name, 256)
                    && reward
                        .chance
                        .is_none_or(|chance| chance.is_finite() && (0.0..=100.0).contains(&chance))
                    && reward
                        .count
                        .is_none_or(|count| (1..=1_000_000).contains(&count))
                    && reward
                        .item
                        .unique_name
                        .as_deref()
                        .is_none_or(|value| text(value, 512))
                    && reward.rarity.as_deref().is_none_or(|value| text(value, 32))
            })
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct RelicReward {
    item: RelicRewardItem,
    #[serde(default)]
    chance: Option<f64>,
    #[serde(default)]
    rarity: Option<String>,
    #[serde(default)]
    count: Option<u32>,
}

#[derive(Clone, Deserialize, Serialize)]
struct RelicRewardItem {
    name: String,
    #[serde(default, rename = "uniqueName")]
    unique_name: Option<String>,
}

/// Only a filename from WFCD can be appended to the fixed artwork origin.
fn image_name(name: Option<&str>) -> Option<String> {
    let name = name?.trim();
    (name != "." && name != ".." && warframe_domain::is_image_file_name(name, 256))
        .then(|| name.to_owned())
}

/// Project a usable table without making unrelated item records depend on its shape.
pub(crate) fn item_table(
    path: &str,
    name: &str,
    artwork: Option<&str>,
    rewards: Option<&serde_json::Value>,
) -> Option<RelicDropTable> {
    if !path.starts_with("/Lotus/Types/Game/Projections/") {
        return None;
    }
    let rewards = rewards?.as_array()?;
    if rewards.is_empty() || rewards.len() > 32 {
        return None;
    }
    let rewards = rewards
        .iter()
        .map(|reward| {
            let name = reward.get("item")?.get("name")?.as_str()?.trim();
            if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
                return None;
            }
            let chance_percent = match reward.get("chance") {
                None | Some(serde_json::Value::Null) => None,
                Some(value) => Some(value.as_f64()?),
            };
            Some(RelicDrop {
                name: name.to_owned(),
                chance_percent,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(RelicDropTable {
        path: path.to_owned(),
        name: name.to_owned(),
        vaulted: None,
        image_name: image_name(artwork),
        rewards,
    })
}
