//! The raw `worldState.php` JSON into [`Worldstate`].
//!
//! Tolerant by construction: a missing or unknown key never fails the parse, and an entry that
//! cannot be read (wrong shape, no window) is skipped and counted in [`Worldstate::skipped`].
//! Only a body that is not a JSON object with a `Time` is an error.
//!
//! Raw encodings: ids `{"$oid": ".."}` (not used), timestamps `{"$date": {"$numberLong": "<ms>"}}`
//! (the number may also be a JSON number or a plain string), top-level `Time` in Unix seconds.

use serde::de::{self, DeserializeOwned};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

use crate::model::{
    Alert, Archimedea, ArchimedeaKind, ArchimedeaMission, ArchimedeaRisk, ChallengeKind, Circuit,
    DailyDeal, Fissure, Invasion, InvasionSide, Nightwave, NightwaveChallenge, Reward, Sortie,
    SortieMission, Trader, Window, Worldstate,
};
use crate::names;

/// Why a body is not a worldstate at all.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ParseError {
    #[error("not JSON ({0})")]
    Json(String),
    #[error("the JSON is not an object")]
    NotAnObject,
    #[error("no `Time` in the payload")]
    MissingTime,
}

/// A raw timestamp in any of the shapes DE has used.
#[derive(Clone, Copy, Debug)]
struct Ts(i64);

fn timestamp(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        Value::Object(o) => o
            .get("$date")
            .and_then(timestamp)
            .or_else(|| o.get("$numberLong").and_then(timestamp)),
        _ => None,
    }
}

impl<'de> Deserialize<'de> for Ts {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        timestamp(&value)
            .map(Ts)
            .ok_or_else(|| de::Error::custom("not a timestamp"))
    }
}

fn span(activation: Option<Ts>, expiry: Option<Ts>) -> Option<Window> {
    Some(Window {
        activation_ms: activation?.0,
        expiry_ms: expiry?.0,
    })
}

// ---------------------------------------------------------------------------------------------
// Raw shapes. Every field is optional so one odd entry costs only itself.

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawSortie {
    activation: Option<Ts>,
    expiry: Option<Ts>,
    boss: Option<String>,
    variants: Option<Vec<RawVariant>>,
    missions: Option<Vec<RawVariant>>,
}

#[derive(Deserialize)]
struct RawVariant {
    #[serde(rename = "missionType")]
    mission_type: Option<String>,
    #[serde(rename = "modifierType")]
    modifier_type: Option<String>,
    node: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawSchedule {
    activation: Option<Ts>,
    expiry: Option<Ts>,
    category_choices: Option<Vec<RawChoices>>,
    endless_xp_choices: Option<Vec<RawChoices>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawChoices {
    category: Option<String>,
    choices: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawConquest {
    activation: Option<Ts>,
    expiry: Option<Ts>,
    #[serde(rename = "Type")]
    kind: Option<String>,
    missions: Option<Vec<RawConquestMission>>,
    variables: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct RawConquestMission {
    faction: Option<String>,
    #[serde(rename = "missionType")]
    mission_type: Option<String>,
    difficulties: Option<Vec<RawDifficulty>>,
}

#[derive(Deserialize)]
struct RawDifficulty {
    #[serde(rename = "type")]
    kind: Option<String>,
    deviation: Option<String>,
    risks: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawTrader {
    activation: Option<Ts>,
    expiry: Option<Ts>,
    character: Option<String>,
    node: Option<String>,
    manifest: Option<Vec<Value>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawSeason {
    activation: Option<Ts>,
    expiry: Option<Ts>,
    affiliation_tag: Option<String>,
    season: Option<i64>,
    active_challenges: Option<Vec<RawChallenge>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawChallenge {
    daily: Option<bool>,
    activation: Option<Ts>,
    expiry: Option<Ts>,
    challenge: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawDeal {
    store_item: Option<String>,
    activation: Option<Ts>,
    expiry: Option<Ts>,
    discount: Option<i64>,
    original_price: Option<i64>,
    sale_price: Option<i64>,
    amount_total: Option<i64>,
    amount_sold: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawAlert {
    activation: Option<Ts>,
    expiry: Option<Ts>,
    mission_info: Option<RawMissionInfo>,
}

#[derive(Deserialize)]
struct RawMissionInfo {
    location: Option<String>,
    #[serde(rename = "missionType")]
    mission_type: Option<String>,
    faction: Option<String>,
    #[serde(rename = "minEnemyLevel")]
    min_enemy_level: Option<i64>,
    #[serde(rename = "maxEnemyLevel")]
    max_enemy_level: Option<i64>,
    #[serde(rename = "missionReward")]
    mission_reward: Option<Value>,
}

#[derive(Deserialize)]
struct RawReward {
    credits: Option<i64>,
    #[serde(rename = "countedItems")]
    counted_items: Option<Vec<RawCounted>>,
    items: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct RawCounted {
    #[serde(rename = "ItemType")]
    item_type: Option<String>,
    #[serde(rename = "ItemCount")]
    item_count: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawInvasion {
    activation: Option<Ts>,
    faction: Option<String>,
    defender_faction: Option<String>,
    node: Option<String>,
    count: Option<i64>,
    goal: Option<i64>,
    completed: Option<bool>,
    // Object normally, an empty array for an outbreak's missing side.
    attacker_reward: Option<Value>,
    defender_reward: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawFissure {
    activation: Option<Ts>,
    expiry: Option<Ts>,
    node: Option<String>,
    mission_type: Option<String>,
    modifier: Option<String>,
    active_mission_tier: Option<String>,
    hard: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawSyndicate {
    tag: Option<String>,
    expiry: Option<Ts>,
}

// ---------------------------------------------------------------------------------------------

/// What the entry-by-entry reading counts.
struct Reader {
    root: Map<String, Value>,
    skipped: usize,
}

impl Reader {
    /// Each element of the array under `key`, in order; unreadable ones are counted and dropped.
    fn each<T: DeserializeOwned>(&mut self, key: &str) -> Vec<T> {
        match self.root.remove(key) {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(entries)) => entries
                .into_iter()
                .filter_map(|entry| match serde_json::from_value(entry) {
                    Ok(parsed) => Some(parsed),
                    Err(_) => {
                        self.skipped += 1;
                        None
                    }
                })
                .collect(),
            Some(_) => {
                self.skipped += 1;
                Vec::new()
            }
        }
    }

    /// The object under `key`.
    fn one<T: DeserializeOwned>(&mut self, key: &str) -> Option<T> {
        match self.root.remove(key) {
            None | Some(Value::Null) => None,
            Some(value) => match serde_json::from_value(value) {
                Ok(parsed) => Some(parsed),
                Err(_) => {
                    self.skipped += 1;
                    None
                }
            },
        }
    }

    fn skip(&mut self) {
        self.skipped += 1;
    }
}

/// Parses a `worldState.php` body.
pub fn parse(body: &[u8]) -> Result<Worldstate, ParseError> {
    let value: Value =
        serde_json::from_slice(body).map_err(|error| ParseError::Json(error.to_string()))?;
    let Value::Object(root) = value else {
        return Err(ParseError::NotAnObject);
    };
    let time_s = root
        .get("Time")
        .and_then(timestamp)
        .ok_or(ParseError::MissingTime)?;
    let mut reader = Reader { root, skipped: 0 };
    let mut state = Worldstate {
        time_s,
        ..Worldstate::default()
    };

    state.bounty_end_ms = reader
        .each::<RawSyndicate>("SyndicateMissions")
        .into_iter()
        .find(|s| s.tag.as_deref() == Some("CetusSyndicate"))
        .and_then(|s| s.expiry)
        .map(|ts| ts.0);

    state.sortie = first(&mut reader, "Sorties", sortie);
    state.archon_hunt = first(&mut reader, "LiteSorties", sortie);
    state.circuit = first(&mut reader, "EndlessXpSchedule", circuit);
    for raw in reader.each::<RawConquest>("Conquests") {
        // A conquest of a kind this crate does not show is not an error, so nothing is counted.
        if let Some(parsed) = archimedea(raw) {
            state.archimedea.push(parsed);
        }
    }
    state.baro = first_trader(&mut reader, "VoidTraders", "Baro Ki'Teer");
    state.resurgence = first_trader(&mut reader, "PrimeVaultTraders", "Varzia");
    state.nightwave = reader.one::<RawSeason>("SeasonInfo").and_then(|raw| {
        let parsed = nightwave(raw);
        if parsed.is_none() {
            reader.skip();
        }
        parsed
    });
    for raw in reader.each::<RawDeal>("DailyDeals") {
        match daily_deal(raw) {
            Some(parsed) => state.daily_deals.push(parsed),
            None => reader.skip(),
        }
    }
    for raw in reader.each::<RawAlert>("Alerts") {
        match alert(raw) {
            Some(parsed) => state.alerts.push(parsed),
            None => reader.skip(),
        }
    }
    for raw in reader.each::<RawInvasion>("Invasions") {
        match invasion(raw) {
            Some(parsed) => state.invasions.push(parsed),
            None => reader.skip(),
        }
    }
    for key in ["ActiveMissions", "VoidStorms"] {
        for raw in reader.each::<RawFissure>(key) {
            match fissure(raw) {
                Some(parsed) => state.fissures.push(parsed),
                None => reader.skip(),
            }
        }
    }
    state
        .fissures
        .sort_by_key(|f| (f.tier_num, f.window.expiry_ms));
    state.skipped = reader.skipped;
    Ok(state)
}

/// The first entry of `key` that `build` accepts; the ones it rejects are counted.
fn first<R: DeserializeOwned, T>(
    reader: &mut Reader,
    key: &str,
    build: impl Fn(R) -> Option<T>,
) -> Option<T> {
    let mut found = None;
    for raw in reader.each::<R>(key) {
        match build(raw) {
            Some(parsed) if found.is_none() => found = Some(parsed),
            Some(_) => {}
            None => reader.skip(),
        }
    }
    found
}

fn first_trader(reader: &mut Reader, key: &str, default_name: &str) -> Option<Trader> {
    first(reader, key, |raw: RawTrader| trader(raw, default_name))
}

fn sortie(raw: RawSortie) -> Option<Sortie> {
    let window = span(raw.activation, raw.expiry)?;
    let (boss, faction) = names::sortie_boss(&raw.boss?);
    let missions = raw
        .variants
        .or(raw.missions)
        .unwrap_or_default()
        .into_iter()
        .map(|v| SortieMission {
            mission_type: v
                .mission_type
                .as_deref()
                .map_or_else(String::new, names::mission_type),
            modifier: v.modifier_type.as_deref().map(names::sortie_modifier),
            node: v.node.as_deref().map_or_else(String::new, names::node),
        })
        .collect();
    Some(Sortie {
        window,
        boss,
        faction,
        missions,
    })
}

fn circuit(raw: RawSchedule) -> Option<Circuit> {
    let window = span(raw.activation, raw.expiry)?;
    let categories = raw.category_choices.or(raw.endless_xp_choices)?;
    let mut circuit = Circuit {
        window,
        warframes: Vec::new(),
        weapons: Vec::new(),
    };
    for category in categories {
        let choices = category.choices.unwrap_or_default();
        match category.category.as_deref() {
            Some("EXC_NORMAL") => circuit.warframes = choices,
            Some("EXC_HARD") => circuit.weapons = choices,
            _ => {}
        }
    }
    Some(circuit)
}

fn archimedea(raw: RawConquest) -> Option<Archimedea> {
    let kind = match raw.kind.as_deref()? {
        "CT_LAB" => ArchimedeaKind::Deep,
        "CT_HEX" => ArchimedeaKind::Temporal,
        _ => return None,
    };
    let window = span(raw.activation, raw.expiry)?;
    let missions = raw
        .missions
        .unwrap_or_default()
        .into_iter()
        .map(|m| {
            let mut difficulties = m.difficulties.unwrap_or_default().into_iter();
            let normal = difficulties.next();
            let deviation = normal
                .as_ref()
                .and_then(|d| d.deviation.as_deref())
                .map_or_else(String::new, names::humanize);
            let mut risks: Vec<ArchimedeaRisk> = normal
                .and_then(|d| d.risks)
                .unwrap_or_default()
                .iter()
                .map(|risk| ArchimedeaRisk {
                    name: names::humanize(risk),
                    hard: false,
                })
                .collect();
            // A harder difficulty repeats the normal risk first and adds its own after it.
            for difficulty in difficulties {
                let hard = difficulty.kind.as_deref() == Some("CD_HARD");
                risks.extend(
                    difficulty
                        .risks
                        .unwrap_or_default()
                        .iter()
                        .skip(1)
                        .map(|risk| ArchimedeaRisk {
                            name: names::humanize(risk),
                            hard,
                        }),
                );
            }
            ArchimedeaMission {
                faction: m
                    .faction
                    .as_deref()
                    .map_or_else(String::new, names::faction),
                mission_type: m
                    .mission_type
                    .as_deref()
                    .map_or_else(String::new, names::mission_type),
                deviation,
                risks,
            }
        })
        .collect();
    Some(Archimedea {
        kind,
        window,
        missions,
        modifiers: raw
            .variables
            .unwrap_or_default()
            .iter()
            .map(|v| names::humanize(v))
            .collect(),
    })
}

fn trader(raw: RawTrader, default_name: &str) -> Option<Trader> {
    let window = span(raw.activation, raw.expiry)?;
    let name = match raw.character.as_deref() {
        Some("Baro'Ki Teel") => "Baro Ki'Teer".to_owned(),
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => default_name.to_owned(),
    };
    Some(Trader {
        name,
        location: raw.node.as_deref().map_or_else(String::new, names::node),
        window,
        item_count: raw.manifest.map_or(0, |items| items.len()),
    })
}

/// Challenge ids start with the words that say what it is; the rest is its name.
fn challenge_name(path: &str) -> String {
    let words = names::humanize(path);
    let mut rest = words.as_str();
    loop {
        let stripped = ["Season ", "Daily ", "Weekly ", "Hard ", "Permanent "]
            .iter()
            .find_map(|prefix| rest.strip_prefix(prefix));
        match stripped {
            Some(next) if !next.is_empty() => rest = next,
            _ => break,
        }
    }
    rest.to_owned()
}

fn nightwave(raw: RawSeason) -> Option<Nightwave> {
    let window = span(raw.activation, raw.expiry)?;
    let season = raw.season?;
    let tag = raw.affiliation_tag.unwrap_or_default();
    let name = names::syndicate(&tag).map_or_else(
        || {
            let words = names::humanize(&tag);
            let words = words.strip_prefix("Radio Legion ").unwrap_or(&words);
            let words = words.strip_suffix(" Syndicate").unwrap_or(words);
            if words.is_empty() {
                format!("Season {season}")
            } else {
                words.to_owned()
            }
        },
        str::to_owned,
    );
    let challenges = raw
        .active_challenges
        .unwrap_or_default()
        .into_iter()
        .filter_map(|c| {
            let path = c.challenge?;
            let kind = if c.daily == Some(true) {
                ChallengeKind::Daily
            } else if path.contains("/WeeklyHard/") {
                ChallengeKind::Elite
            } else {
                ChallengeKind::Weekly
            };
            Some(NightwaveChallenge {
                name: challenge_name(&path),
                kind,
                window: span(c.activation, c.expiry)?,
            })
        })
        .collect();
    Some(Nightwave {
        season,
        name,
        window,
        challenges,
    })
}

fn daily_deal(raw: RawDeal) -> Option<DailyDeal> {
    Some(DailyDeal {
        item: names::humanize(&raw.store_item?),
        window: span(raw.activation, raw.expiry)?,
        original_price: raw.original_price.unwrap_or(0),
        sale_price: raw.sale_price.unwrap_or(0),
        discount_percent: raw.discount.unwrap_or(0),
        total: raw.amount_total.unwrap_or(0),
        sold: raw.amount_sold.unwrap_or(0),
    })
}

fn reward(value: Option<Value>) -> Option<Reward> {
    let Some(Value::Object(object)) = value else {
        // Absent, null or an empty array: this side pays nothing.
        return Some(Reward::default());
    };
    let raw: RawReward = serde_json::from_value(Value::Object(object)).ok()?;
    let counted = raw
        .counted_items
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| {
            let path = item.item_type?;
            let name = names::humanize(&path);
            let name = match item.item_count {
                Some(count) if count > 1 => format!("{name} x{count}"),
                _ => name,
            };
            Some((name, path))
        });
    let single = raw
        .items
        .unwrap_or_default()
        .into_iter()
        .map(|path| (names::humanize(&path), path));
    let (items, item_paths) = counted.chain(single).unzip();
    Some(Reward {
        credits: raw.credits.unwrap_or(0),
        items,
        item_paths,
    })
}

fn alert(raw: RawAlert) -> Option<Alert> {
    let info = raw.mission_info?;
    Some(Alert {
        window: span(raw.activation, raw.expiry)?,
        node: names::node(&info.location?),
        mission_type: info
            .mission_type
            .as_deref()
            .map_or_else(String::new, names::mission_type),
        faction: info
            .faction
            .as_deref()
            .map_or_else(String::new, names::faction),
        min_level: info.min_enemy_level.unwrap_or(0),
        max_level: info.max_enemy_level.unwrap_or(0),
        reward: reward(info.mission_reward)?,
    })
}

fn invasion(raw: RawInvasion) -> Option<Invasion> {
    let attacker = raw.faction?;
    let defender = raw.defender_faction?;
    let count = raw.count?;
    let goal = raw.goal?;
    let vs_infestation = attacker == "FC_INFESTATION";
    let percent = if goal == 0 {
        0.0
    } else {
        (1.0 + count as f64 / goal as f64) * if vs_infestation { 100.0 } else { 50.0 }
    };
    Some(Invasion {
        activation_ms: raw.activation?.0,
        node: names::node(&raw.node?),
        attacker: InvasionSide {
            faction: names::faction(&attacker),
            reward: reward(raw.attacker_reward)?,
        },
        defender: InvasionSide {
            faction: names::faction(&defender),
            reward: reward(raw.defender_reward)?,
        },
        vs_infestation,
        count,
        goal,
        completed: raw.completed.unwrap_or(false),
        completion_percent: percent.clamp(0.0, 100.0),
    })
}

fn fissure(raw: RawFissure) -> Option<Fissure> {
    let node_id = raw.node?;
    let storm = raw.active_mission_tier.is_some() && raw.modifier.is_none();
    let (tier, tier_num) = names::fissure_tier(raw.modifier.or(raw.active_mission_tier)?.as_str());
    let info = names::node_info(&node_id);
    let mission_type = match raw.mission_type.as_deref() {
        Some(key) => names::mission_type(key),
        None => info.map_or_else(String::new, |i| i.kind.clone()),
    };
    Some(Fissure {
        window: span(raw.activation, raw.expiry)?,
        node: names::node(&node_id),
        mission_type,
        enemy: info.map_or_else(String::new, |i| i.enemy.clone()),
        tier,
        tier_num,
        hard: raw.hard.unwrap_or(false),
        storm,
    })
}
