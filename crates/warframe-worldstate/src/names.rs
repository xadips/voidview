//! English names for the raw ids in the worldstate, from the bundled tables.
//!
//! Every lookup falls back to something readable derived from the raw id, so an id DE added after
//! the tables were vendored still shows up (as "Some Thing" or the id itself), never as a gap.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

const SOL_NODES: &str = include_str!("../data/solNodes.json");
const MISSION_TYPES: &str = include_str!("../data/missionTypes.json");
const FACTIONS: &str = include_str!("../data/factionsData.json");
const FISSURE_MODIFIERS: &str = include_str!("../data/fissureModifiers.json");
const SORTIE_DATA: &str = include_str!("../data/sortieData.json");
const SYNDICATES: &str = include_str!("../data/syndicatesData.json");

/// What the node table knows about a mission node.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
pub struct NodeInfo {
    /// `Name (Planet)`.
    #[serde(default)]
    pub value: String,
    /// The faction that holds the node.
    #[serde(default)]
    pub enemy: String,
    /// The node's usual mission type.
    #[serde(default, rename = "type")]
    pub kind: String,
}

#[derive(Deserialize)]
struct FissureTier {
    value: String,
    num: u8,
}

#[derive(Deserialize)]
struct Boss {
    name: String,
    #[serde(default)]
    faction: String,
}

#[derive(Default, Deserialize)]
struct SortieTables {
    #[serde(default, rename = "modifierTypes")]
    modifier_types: HashMap<String, String>,
    #[serde(default)]
    bosses: HashMap<String, Boss>,
}

#[derive(Default)]
struct Tables {
    nodes: HashMap<String, NodeInfo>,
    mission_types: HashMap<String, String>,
    factions: HashMap<String, String>,
    fissure_tiers: HashMap<String, FissureTier>,
    sortie: SortieTables,
    syndicates: HashMap<String, String>,
}

fn load<T: Default + for<'de> Deserialize<'de>>(text: &str) -> T {
    serde_json::from_str(text).unwrap_or_default()
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| Tables {
        nodes: load(SOL_NODES),
        mission_types: load(MISSION_TYPES),
        factions: load(FACTIONS),
        fissure_tiers: load(FISSURE_MODIFIERS),
        sortie: load(SORTIE_DATA),
        syndicates: load(SYNDICATES),
    })
}

/// The node table's entry for `id`.
pub fn node_info(id: &str) -> Option<&'static NodeInfo> {
    tables().nodes.get(id)
}

/// `Name (Planet)` for a node id, or the id.
pub fn node(id: &str) -> String {
    node_info(id).map_or_else(|| id.to_owned(), |info| info.value.clone())
}

/// The table's entry for `key`, else `key` without `prefix` made into words.
fn named_or_humanized(table: &HashMap<String, String>, key: &str, prefix: &str) -> String {
    table
        .get(key)
        .cloned()
        .unwrap_or_else(|| humanize(key.strip_prefix(prefix).unwrap_or(key)))
}

/// A mission type key such as `MT_SURVIVAL`.
pub fn mission_type(key: &str) -> String {
    named_or_humanized(&tables().mission_types, key, "MT_")
}

/// A faction key such as `FC_GRINEER`.
pub fn faction(key: &str) -> String {
    named_or_humanized(&tables().factions, key, "FC_")
}

/// A relic tier from `Modifier`/`ActiveMissionTier` (`VoidT1`..`VoidT6`): name and number.
pub fn fissure_tier(key: &str) -> (String, u8) {
    tables()
        .fissure_tiers
        .get(key)
        .map_or_else(|| (humanize(key), 0), |tier| (tier.value.clone(), tier.num))
}

/// A sortie modifier key such as `SORTIE_MODIFIER_HAZARD_FOG`.
pub fn sortie_modifier(key: &str) -> String {
    named_or_humanized(&tables().sortie.modifier_types, key, "SORTIE_MODIFIER_")
}

/// A sortie or Archon Hunt boss key and its faction, when known.
pub fn sortie_boss(key: &str) -> (String, Option<String>) {
    match tables().sortie.bosses.get(key) {
        Some(boss) => (
            boss.name.clone(),
            (!boss.faction.is_empty()).then(|| boss.faction.clone()),
        ),
        None => (
            humanize(key.strip_prefix("SORTIE_BOSS_").unwrap_or(key)),
            None,
        ),
    }
}

/// A syndicate tag such as `CetusSyndicate`.
pub fn syndicate(tag: &str) -> Option<&'static str> {
    tables().syndicates.get(tag).map(String::as_str)
}

/// Turns a raw id into words: the last `/` segment, `CamelCase`, `SNAKE_CASE` and digits split.
///
/// `/Lotus/Types/Challenges/Seasons/Daily/SeasonDailyDonateLeverian` becomes
/// `Season Daily Donate Leverian`; `HOSTILE_OVERGROWTH` becomes `Hostile Overgrowth`.
pub fn humanize(raw: &str) -> String {
    let last = raw.rsplit('/').next().unwrap_or(raw);
    let chars: Vec<char> = last.chars().collect();
    let shouting = !chars.iter().any(|c| c.is_lowercase());
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if matches!(c, '_' | '-' | ' ') {
            words.push(std::mem::take(&mut current));
            continue;
        }
        if let Some(&p) = i.checked_sub(1).and_then(|j| chars.get(j)) {
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            let split = (p.is_lowercase() && c.is_uppercase())
                || (p.is_ascii_digit() != c.is_ascii_digit()
                    && p.is_alphanumeric()
                    && c.is_alphanumeric())
                || (p.is_uppercase() && c.is_uppercase() && next_lower);
            if split {
                words.push(std::mem::take(&mut current));
            }
        }
        current.push(c);
    }
    words.push(current);
    words
        .iter()
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut letters = word.chars();
            let first = letters.next().map(|c| c.to_uppercase().to_string());
            let rest = letters.as_str();
            let rest = if shouting {
                rest.to_lowercase()
            } else {
                rest.to_owned()
            };
            first.unwrap_or_default() + &rest
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vendored_tables_load() {
        assert!(tables().nodes.len() > 400);
        assert!(tables().mission_types.len() >= 20);
        assert_eq!(tables().fissure_tiers.len(), 6);
        assert!(!tables().sortie.modifier_types.is_empty());
        assert!(tables().sortie.bosses.len() >= 15);
        assert!(tables().syndicates.len() >= 20);
        assert!(!tables().factions.is_empty());
    }

    #[test]
    fn known_ids_resolve_and_unknown_ones_fall_back() {
        assert_eq!(node("SolNode24"), "Oro (Earth)");
        assert_eq!(node("SolNode99999"), "SolNode99999");
        assert_eq!(mission_type("MT_MOBILE_DEFENSE"), "Mobile Defense");
        assert_eq!(mission_type("MT_FUTURE_THING"), "Future Thing");
        assert_eq!(faction("FC_GRINEER"), "Grineer");
        assert_eq!(fissure_tier("VoidT4"), ("Axi".to_owned(), 4));
        assert_eq!(fissure_tier("VoidT9"), ("Void T 9".to_owned(), 0));
        assert_eq!(
            sortie_boss("SORTIE_BOSS_KELA"),
            ("Kela De Thaym".to_owned(), Some("Grineer".to_owned()))
        );
        assert_eq!(sortie_boss("SORTIE_BOSS_NEW"), ("New".to_owned(), None));
        assert_eq!(syndicate("CetusSyndicate"), Some("Ostrons"));
    }

    #[test]
    fn humanize_splits_words() {
        assert_eq!(
            humanize("/Lotus/Types/Challenges/Seasons/Daily/SeasonDailyDonateLeverian"),
            "Season Daily Donate Leverian"
        );
        assert_eq!(humanize("HOSTILE_OVERGROWTH"), "Hostile Overgrowth");
        assert_eq!(humanize("TechrotConjunction"), "Techrot Conjunction");
        assert_eq!(humanize("T1VoidProjection"), "T 1 Void Projection");
        assert_eq!(humanize(""), "");
    }
}
