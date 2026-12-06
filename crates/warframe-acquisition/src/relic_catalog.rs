use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::CatalogError;

#[derive(Clone, Debug, Default)]
pub struct RelicRewardIndex {
    rewards: BTreeMap<String, BTreeSet<String>>,
    records: Vec<RelicDropTable>,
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
        for record in records {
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
        }
    }

    /// The original per-refinement tables, including incomplete metadata when the source omitted it.
    pub fn tables(&self) -> &[RelicDropTable] {
        &self.records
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

#[derive(Deserialize)]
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
}

#[derive(Deserialize)]
struct RelicReward {
    item: RelicRewardItem,
    #[serde(default)]
    chance: Option<f64>,
}

#[derive(Deserialize)]
struct RelicRewardItem {
    name: String,
}

/// Only a filename from WFCD can be appended to the fixed artwork origin.
fn image_name(name: Option<&str>) -> Option<String> {
    let name = name?.trim();
    (!name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 256
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b' ')))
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
