//! Rebuild the committed offline relic reward index from the four attributed exports.
//!
//! Pinned inputs in order: relics.json, all.json, export-relics.json, export-recipes.json.
//! <https://raw.githubusercontent.com/WFCD/warframe-items/81c893536dee6de23fbf114cf52d1b01d23bd65d/data/json/Relics.json>
//! <https://raw.githubusercontent.com/WFCD/warframe-items/81c893536dee6de23fbf114cf52d1b01d23bd65d/data/json/All.json>
//! <https://content.warframe.com/PublicExport/Manifest/ExportRelicArcane_en.json!00_BPSU5+RTY0mdOW9AmkGU5A>
//! <https://content.warframe.com/PublicExport/Manifest/ExportRecipes_en.json!00_oac+LCAtIyqDxZF8Qe1ZZA>
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::io::Write;
use std::path::Path;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    #[serde(default)]
    unique_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    image_name: String,
    #[serde(default)]
    components: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Recipe {
    unique_name: String,
    result_type: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfficialTable {
    unique_name: String,
    #[serde(default)]
    relic_rewards: Vec<OfficialReward>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfficialReward {
    reward_name: String,
    item_count: u32,
    rarity: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Table {
    name: String,
    unique_name: String,
    rewards: Vec<Reward>,
}

#[derive(Deserialize)]
struct Reward {
    item: Item,
    chance: Option<f64>,
}

type Names = BTreeMap<String, BTreeSet<String>>;
type Row = (String, String, u32, String, String);

#[derive(Default)]
struct Catalogue {
    names: Names,
    artwork: Names,
    result_artwork: Names,
}

impl Catalogue {
    fn record(&mut self, item: &Item, parent: Option<&str>) {
        if item.unique_name.is_empty() || item.name.is_empty() {
            return;
        }
        let path = &item.unique_name;
        if parent.is_none() || item.name != "Blueprint" {
            let names = self.names.entry(path.clone()).or_default();
            names.insert(item.name.clone());
            if let Some(parent) = parent.filter(|p| !p.is_empty())
                && !item.name.starts_with(&format!("{parent} "))
            {
                names.insert(format!("{parent} {}", item.name));
            }
        }
        if !item.image_name.is_empty() {
            self.artwork
                .entry(path.clone())
                .or_default()
                .insert(item.image_name.clone());
        }
    }

    fn from_exports(items: Vec<Item>, recipes: Vec<Recipe>) -> Self {
        let mut catalogue = Self::default();
        for item in items {
            catalogue.record(&item, None);
            for component in &item.components {
                catalogue.record(component, Some(&item.name));
            }
        }
        for recipe in recipes {
            if let Some(names) = catalogue.names.get(&recipe.result_type) {
                let blueprints: Vec<_> = names
                    .iter()
                    .filter(|s| !s.ends_with(" Blueprint"))
                    .map(|s| format!("{s} Blueprint"))
                    .collect();
                catalogue
                    .names
                    .entry(recipe.unique_name.clone())
                    .or_default()
                    .extend(blueprints);
            }
            if let Some(pictures) = catalogue.artwork.get(&recipe.result_type) {
                catalogue
                    .result_artwork
                    .entry(recipe.unique_name)
                    .or_default()
                    .extend(pictures.iter().cloned());
            }
        }
        catalogue
    }

    fn picture(&self, path: &str) -> String {
        let picture = self.artwork.get(path);
        if picture.is_none_or(|s| s.is_empty() || (s.len() == 1 && s.contains("blueprint.png")))
            && let Some(result) = self.result_artwork.get(path).filter(|s| s.len() == 1)
        {
            return result.first().cloned().unwrap_or_default();
        }
        picture
            .filter(|s| s.len() == 1)
            .and_then(|s| s.first())
            .cloned()
            .unwrap_or_default()
    }

    fn join(&self, table: &Table, official: &[OfficialReward]) -> Vec<Row> {
        let mut candidates: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        for reward in official {
            let path = match reward.reward_name.strip_prefix("/Lotus/StoreItems/") {
                Some(suffix) => format!("/Lotus/{suffix}"),
                None => reward.reward_name.clone(),
            };
            if let Some(names) = self.names.get(&path) {
                for name in names {
                    candidates
                        .entry((name.as_str(), reward.item_count))
                        .or_default()
                        .insert((path.clone(), reward.rarity.as_str()));
                }
            }
        }
        let inferred = inferred_rarities(table);
        let mut rows = Vec::new();
        for (i, reward) in table.rewards.iter().enumerate() {
            let label = reward.item.name.as_str();
            let (count, name) = label
                .split_once("X ")
                .and_then(|(n, rest)| n.parse::<u32>().ok().filter(|n| *n > 0).map(|n| (n, rest)))
                .unwrap_or((1, label));
            let Some(options) = candidates.get(&(name, count)) else {
                continue;
            };
            let Some((path, first_rarity)) = options.first() else {
                continue;
            };
            let rarity = if options.len() == 1 {
                *first_rarity
            } else {
                if !options.iter().all(|(other, _)| other == path) {
                    continue;
                }
                let Some(&rarity) = inferred.get(i) else {
                    continue;
                };
                if !options.contains(&(path.clone(), rarity)) {
                    continue;
                }
                rarity
            };
            if matches!(rarity, "COMMON" | "UNCOMMON" | "RARE") {
                rows.push((
                    label.to_owned(),
                    path.clone(),
                    count,
                    rarity.to_owned(),
                    self.picture(path),
                ));
            }
        }
        rows.sort();
        rows
    }
}

fn inferred_rarities(table: &Table) -> Vec<&'static str> {
    let tier = table.name.split_whitespace().next_back();
    let expected = match tier {
        Some("Intact") => [2., 11., 11., 25.33, 25.33, 25.33],
        Some("Exceptional") => [4., 13., 13., 23.33, 23.33, 23.33],
        Some("Flawless") => [6., 17., 17., 20., 20., 20.],
        Some("Radiant") => [10., 16.67, 16.67, 16.67, 20., 20.],
        _ => return Vec::new(),
    };
    let mut ranked: Vec<_> = table
        .rewards
        .iter()
        .enumerate()
        .filter_map(|(i, r)| Some((i, r.chance?)))
        .collect();
    ranked.sort_by(|a, b| a.1.total_cmp(&b.1));
    if table.rewards.len() != 6
        || ranked.len() != 6
        || ranked
            .iter()
            .zip(expected)
            .any(|((_, v), e)| (v - e).abs() > 0.02)
    {
        return Vec::new();
    }
    let mut result = vec!["COMMON"; 6];
    for (rank, (i, _)) in ranked.into_iter().enumerate() {
        result[i] = match rank {
            0 => "RARE",
            1 | 2 => "UNCOMMON",
            3 if tier == Some("Radiant") => "UNCOMMON",
            _ => "COMMON",
        };
    }
    result
}

fn read<T: DeserializeOwned>(source: &Path, name: &str, digest: &str) -> Result<T, Box<dyn Error>> {
    let bytes = fs::read(source.join(name))?;
    if format!("{:x}", Sha256::digest(&bytes)) != digest {
        return Err(format!("unexpected digest for {name}").into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

pub fn generate(source: &Path, output: &Path) -> Result<(), Box<dyn Error>> {
    #[derive(Deserialize)]
    struct Recipes {
        #[serde(rename = "ExportRecipes")]
        entries: Vec<Recipe>,
    }
    #[derive(Deserialize)]
    struct Relics {
        #[serde(rename = "ExportRelicArcane")]
        entries: Vec<OfficialTable>,
    }
    #[derive(Serialize)]
    struct Index {
        version: u8,
        groups: Vec<Vec<Row>>,
        relics: IndexMap<String, usize>,
    }

    let items = read(
        source,
        "all.json",
        "139226ec96f7fff2e27b97d92e41418d8105dc852114bcd6bf3e947b322d7abf",
    )?;
    let recipes: Recipes = read(
        source,
        "export-recipes.json",
        "c6259273a2e138d0b10e6133ac425d03cf87f6f0beac197fbe56ee8f29fc8ef3",
    )?;
    let official: Relics = read(
        source,
        "export-relics.json",
        "3475b6fbd4bd636428a822377cce93e8d388490486b99431284457d3d46b0b7d",
    )?;
    let tables: Vec<Table> = read(
        source,
        "relics.json",
        "c2369709015e2d635dec320a7bf0065963c93e9c7d5df6ad151630eb7f399c85",
    )?;
    let catalogue = Catalogue::from_exports(items, recipes.entries);
    let official: BTreeMap<_, _> = official
        .entries
        .into_iter()
        .filter(|t| !t.relic_rewards.is_empty())
        .map(|t| (t.unique_name, t.relic_rewards))
        .collect();
    let mut groups = IndexMap::new();
    let mut relics = IndexMap::new();
    let mut matched = 0;
    for table in tables {
        if let Some(official) = official.get(&table.unique_name) {
            let joined = catalogue.join(&table, official);
            if !joined.is_empty() {
                matched += joined.len();
                let (i, _) = groups.insert_full(joined, ());
                relics.insert(table.unique_name, i);
            }
        }
    }
    let index = Index {
        version: 1,
        groups: groups.into_keys().collect(),
        relics,
    };
    let mut bytes = serde_json::to_vec(&index)?;
    bytes.push(b'\n');
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(&bytes)?;
    temp.persist(output)?;
    let reward_keys = |with_art: bool| {
        index
            .groups
            .iter()
            .flatten()
            .filter(|row| !with_art || !row.4.is_empty())
            .map(|row| (&row.0, &row.1, row.2))
            .collect::<BTreeSet<_>>()
            .len()
    };
    println!(
        "{} refinement tables, {} groups, {matched} reward joins, {}/{} distinct rewards with artwork",
        index.relics.len(),
        index.groups.len(),
        reward_keys(true),
        reward_keys(false)
    );
    Ok(())
}
