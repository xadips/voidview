//! Rivens as the inventory holds them.
//!
//! Three states exist in `inventory.php`. A veiled riven is a stack in `RawUpgrades` with no
//! fingerprint (only counted, by the caller). A revealed one sits in `Upgrades` with a challenge
//! still running. An unveiled one carries the weapon and the rolled stats. All three are parsed
//! tolerantly: unknown fields are ignored and a malformed riven is a typed error for that riven
//! alone.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Where every riven item type lives. Veiled stacks and unveiled mods share it.
pub const RIVEN_PATH_PREFIX: &str = "/Lotus/Upgrades/Mods/Randomized/";

/// The most buffs and curses a fingerprint may list. A real riven has at most four and one; the
/// bound only keeps a malformed row from growing a vector.
const MAX_STATS: usize = 8;
const MAX_TEXT: usize = 256;

/// The riven pool a mod belongs to. It decides which base values apply and which sheet tab to try.
/// Companion weapons have no pool of their own: they unveil into one of the first four.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub enum RivenClass {
    Rifle,
    Shotgun,
    Pistol,
    Melee,
    /// Primary and secondary kitguns share one pool.
    Kitgun,
    Zaw,
    Archgun,
}

impl RivenClass {
    pub const ALL: [Self; 7] = [
        Self::Rifle,
        Self::Shotgun,
        Self::Pistol,
        Self::Melee,
        Self::Kitgun,
        Self::Zaw,
        Self::Archgun,
    ];

    /// The class of an unveiled or revealed riven's `ItemType`.
    pub fn from_item_type(path: &str) -> Option<Self> {
        Some(match path.strip_prefix(RIVEN_PATH_PREFIX)? {
            "LotusRifleRandomModRare" => Self::Rifle,
            "LotusShotgunRandomModRare" => Self::Shotgun,
            "LotusPistolRandomModRare" => Self::Pistol,
            "PlayerMeleeWeaponRandomModRare" => Self::Melee,
            "LotusModularPistolRandomModRare" => Self::Kitgun,
            "LotusModularMeleeRandomModRare" => Self::Zaw,
            "LotusArchgunRandomModRare" => Self::Archgun,
            _ => return None,
        })
    }

    /// The `ItemType` of this class's unveiled mod, which is also the key of its base values in
    /// DE's `ExportUpgrades`.
    pub const fn item_type(self) -> &'static str {
        match self {
            Self::Rifle => "/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare",
            Self::Shotgun => "/Lotus/Upgrades/Mods/Randomized/LotusShotgunRandomModRare",
            Self::Pistol => "/Lotus/Upgrades/Mods/Randomized/LotusPistolRandomModRare",
            Self::Melee => "/Lotus/Upgrades/Mods/Randomized/PlayerMeleeWeaponRandomModRare",
            Self::Kitgun => "/Lotus/Upgrades/Mods/Randomized/LotusModularPistolRandomModRare",
            Self::Zaw => "/Lotus/Upgrades/Mods/Randomized/LotusModularMeleeRandomModRare",
            Self::Archgun => "/Lotus/Upgrades/Mods/Randomized/LotusArchgunRandomModRare",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Rifle => "Rifle",
            Self::Shotgun => "Shotgun",
            Self::Pistol => "Pistol",
            Self::Melee => "Melee",
            Self::Kitgun => "Kitgun",
            Self::Zaw => "Zaw",
            Self::Archgun => "Archgun",
        }
    }

    /// Whether the weapons of this class are melee: damage, fire rate and the like read as melee
    /// stats.
    pub const fn is_melee(self) -> bool {
        matches!(self, Self::Melee | Self::Zaw)
    }
}

/// Which pool a veiled stack in `RawUpgrades` will unveil into. `None` is the companion-weapon
/// stack, which unveils into whichever pool the chosen weapon needs.
pub fn veiled_class(path: &str) -> Option<Option<RivenClass>> {
    Some(match path.strip_prefix(RIVEN_PATH_PREFIX)? {
        "RawRifleRandomMod" => Some(RivenClass::Rifle),
        "RawShotgunRandomMod" => Some(RivenClass::Shotgun),
        "RawPistolRandomMod" => Some(RivenClass::Pistol),
        "RawMeleeRandomMod" => Some(RivenClass::Melee),
        "RawModularPistolRandomMod" => Some(RivenClass::Kitgun),
        "RawModularMeleeRandomMod" => Some(RivenClass::Zaw),
        "RawArchgunRandomMod" => Some(RivenClass::Archgun),
        "RawSentinelWeaponRandomMod" => None,
        _ => return None,
    })
}

/// The polarity a riven carries.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Polarity {
    /// `AP_ATTACK`
    Madurai,
    /// `AP_DEFENSE`
    Vazarin,
    /// `AP_TACTIC`
    Naramon,
    Other(String),
}

impl Polarity {
    fn parse(text: &str) -> Self {
        match text {
            "AP_ATTACK" => Self::Madurai,
            "AP_DEFENSE" => Self::Vazarin,
            "AP_TACTIC" => Self::Naramon,
            other => Self::Other(other.chars().take(32).collect()),
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Madurai => "Madurai",
            Self::Vazarin => "Vazarin",
            Self::Naramon => "Naramon",
            Self::Other(text) => text,
        }
    }
}

/// One rolled stat as the fingerprint stores it: a tag and an integer that encodes the roll.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RawStat {
    pub tag: String,
    /// `round(roll * 0x3FFFFFFF)`; see [`crate::formula::unit`].
    pub value: u32,
}

/// The challenge a revealed riven still has to complete.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Challenge {
    /// The last segment of the challenge's path (`RandomizedKill`); game content, not account data.
    pub kind: String,
    pub progress: u32,
    pub required: u32,
    pub complication: Option<String>,
}

/// A riven whose challenge is still running: its stats are not rolled yet.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Revealed {
    pub class: RivenClass,
    pub challenge: Challenge,
    /// A companion (sentinel) weapon's riven.
    pub sentinel: bool,
}

/// A riven with rolled stats.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Unveiled {
    pub class: RivenClass,
    /// The weapon's `uniqueName`. For a kitgun it is the chamber and for a zaw the strike.
    pub weapon: String,
    /// Rank 0 to 8, or unavailable when the fingerprint contains a malformed rank.
    pub rank: Option<u8>,
    pub mastery_req: u8,
    pub rerolls: u32,
    pub polarity: Polarity,
    pub buffs: Vec<RawStat>,
    pub curses: Vec<RawStat>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Riven {
    Revealed(Revealed),
    Unveiled(Unveiled),
}

impl Riven {
    pub const fn class(&self) -> RivenClass {
        match self {
            Self::Revealed(riven) => riven.class,
            Self::Unveiled(riven) => riven.class,
        }
    }
}

/// Why one riven could not be read. Never carries fingerprint text.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Error, PartialEq, Serialize)]
pub enum ParseError {
    #[error("the item is not a riven")]
    NotRiven,
    #[error("the riven's class is not one this version knows")]
    UnknownClass,
    #[error("the riven has no fingerprint")]
    NoFingerprint,
    #[error("the fingerprint is not readable JSON")]
    NotJson,
    #[error("the fingerprint has no weapon")]
    NoWeapon,
    #[error("a stat has no tag or no roll")]
    BadStat,
    #[error("the fingerprint lists an impossible number of stats")]
    TooManyStats,
    #[error("the unveiled riven has no stats")]
    NoStats,
    #[error("the challenge is malformed")]
    BadChallenge,
}

/// Reads one riven. `item_type` picks the class; `fingerprint` is the JSON document inside the
/// inventory row's `UpgradeFingerprint` string.
pub fn parse(item_type: &str, fingerprint: Option<&str>) -> Result<Riven, ParseError> {
    if !item_type.starts_with(RIVEN_PATH_PREFIX) {
        return Err(ParseError::NotRiven);
    }
    let class = RivenClass::from_item_type(item_type).ok_or(ParseError::UnknownClass)?;
    let text = fingerprint.ok_or(ParseError::NoFingerprint)?;
    let value = document(text)?;
    let object = value.as_object().ok_or(ParseError::NotJson)?;

    if let Some(challenge) = object.get("challenge").filter(|c| !c.is_null()) {
        return Ok(Riven::Revealed(Revealed {
            class,
            challenge: challenge_of(challenge)?,
            sentinel: object
                .get("IsSentinel")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }));
    }

    let weapon = object
        .get("compat")
        .and_then(Value::as_str)
        .filter(|weapon| !weapon.is_empty() && weapon.len() <= MAX_TEXT)
        .ok_or(ParseError::NoWeapon)?
        .to_owned();
    let buffs = stats_of(object.get("buffs"))?;
    let curses = stats_of(object.get("curses"))?;
    if buffs.is_empty() {
        return Err(ParseError::NoStats);
    }
    let small = |key: &str, max: u64| {
        object
            .get(key)
            .and_then(Value::as_u64)
            .map_or(0, |n| n.min(max))
    };
    Ok(Riven::Unveiled(Unveiled {
        class,
        weapon,
        // An unranked copy omits `lvl` rather than writing zero.
        rank: match object.get("lvl") {
            None => Some(0),
            Some(value) => value
                .as_u64()
                .filter(|rank| *rank <= 8)
                .map(|rank| rank as u8),
        },
        mastery_req: small("lvlReq", 255) as u8,
        rerolls: small("rerolls", u32::MAX.into()) as u32,
        polarity: Polarity::parse(object.get("pol").and_then(Value::as_str).unwrap_or("")),
        buffs,
        curses,
    }))
}

/// The fingerprint is JSON in a JSON string, and some rows are stringified a second time.
fn document(text: &str) -> Result<Value, ParseError> {
    let mut value: Value = serde_json::from_str(text).map_err(|_| ParseError::NotJson)?;
    if let Value::String(inner) = &value {
        value = serde_json::from_str(inner).map_err(|_| ParseError::NotJson)?;
    }
    Ok(value)
}

fn stats_of(list: Option<&Value>) -> Result<Vec<RawStat>, ParseError> {
    let Some(list) = list.filter(|list| !list.is_null()) else {
        return Ok(Vec::new());
    };
    let list = list.as_array().ok_or(ParseError::BadStat)?;
    if list.len() > MAX_STATS {
        return Err(ParseError::TooManyStats);
    }
    list.iter()
        .map(|stat| {
            let tag = stat
                .get("Tag")
                .and_then(Value::as_str)
                .filter(|tag| !tag.is_empty() && tag.len() <= MAX_TEXT)
                .ok_or(ParseError::BadStat)?;
            let value = stat.get("Value").ok_or(ParseError::BadStat)?;
            // The game writes an integer; a float with no fraction is accepted too.
            let value = value
                .as_u64()
                .or_else(|| {
                    value
                        .as_f64()
                        .filter(|v| v.is_finite() && *v >= 0.0)
                        .map(|v| v.round() as u64)
                })
                .ok_or(ParseError::BadStat)?;
            Ok(RawStat {
                tag: tag.to_owned(),
                value: u32::try_from(value).unwrap_or(u32::MAX),
            })
        })
        .collect()
}

fn challenge_of(value: &Value) -> Result<Challenge, ParseError> {
    let object = value.as_object().ok_or(ParseError::BadChallenge)?;
    let last = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .and_then(|path| path.rsplit('/').next())
            .filter(|name| !name.is_empty() && name.len() <= MAX_TEXT)
            .map(str::to_owned)
    };
    let count = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_u64)
            .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX))
    };
    Ok(Challenge {
        kind: last("Type").unwrap_or_default(),
        progress: count("Progress"),
        required: count("Required"),
        complication: last("Complication"),
    })
}

/// Identifies a riven within one snapshot and across rereads of the same inventory: a hash of its
/// item type and fingerprint, with an occurrence number so identical copies stay distinct. It is
/// not an inventory id and carries no account data.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct RivenKey(u64);

impl RivenKey {
    pub fn new(item_type: &str, fingerprint: &str, occurrence: u32) -> Self {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |bytes: &[u8]| {
            for &byte in bytes {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
            // Separates fields so ("ab", "c") and ("a", "bc") differ.
            hash ^= 0xff;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        };
        eat(item_type.as_bytes());
        eat(fingerprint.as_bytes());
        eat(&occurrence.to_le_bytes());
        Self(hash)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for RivenKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RIFLE: &str = "/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare";

    #[test]
    fn unveiled_fields_come_out() {
        let fingerprint = r#"{"compat":"/Lotus/Weapons/Tenno/Rifle/Rifle","lim":0,"lvl":3,"lvlReq":12,"rerolls":7,"pol":"AP_TACTIC","buffs":[{"Tag":"WeaponCritChanceMod","Value":1073741823},{"Tag":"WeaponFireRateMod","Value":0}],"curses":[{"Tag":"WeaponZoomFovMod","Value":536870911}],"extra":true}"#;
        let Ok(Riven::Unveiled(riven)) = parse(RIFLE, Some(fingerprint)) else {
            panic!("unveiled");
        };
        assert_eq!(riven.class, RivenClass::Rifle);
        assert_eq!(riven.weapon, "/Lotus/Weapons/Tenno/Rifle/Rifle");
        assert_eq!(
            (riven.rank, riven.mastery_req, riven.rerolls),
            (Some(3), 12, 7)
        );
        assert_eq!(riven.polarity, Polarity::Naramon);
        assert_eq!(riven.buffs.len(), 2);
        assert_eq!(riven.buffs[0].value, 1_073_741_823);
        assert_eq!(riven.curses[0].tag, "WeaponZoomFovMod");
    }

    #[test]
    fn an_omitted_rank_is_zero_and_a_double_stringified_fingerprint_reads() {
        let inner = r#"{"compat":"/Lotus/Weapons/X","buffs":[{"Tag":"T","Value":5}]}"#;
        let twice = serde_json::to_string(inner).unwrap();
        for text in [inner, twice.as_str()] {
            let Ok(Riven::Unveiled(riven)) = parse(RIFLE, Some(text)) else {
                panic!("unveiled");
            };
            assert_eq!((riven.rank, riven.rerolls), (Some(0), 0));
        }
    }

    #[test]
    fn a_revealed_riven_keeps_its_challenge() {
        let fingerprint = r#"{"challenge":{"Type":"/Lotus/Types/Challenges/RandomizedChallenges/RandomizedKill","Progress":1,"Required":4,"Complication":"/Lotus/Types/Challenges/Complications/ResetOnDowned"},"IsSentinel":true}"#;
        let Ok(Riven::Revealed(riven)) = parse(RIFLE, Some(fingerprint)) else {
            panic!("revealed");
        };
        assert!(riven.sentinel);
        assert_eq!(riven.challenge.kind, "RandomizedKill");
        assert_eq!((riven.challenge.progress, riven.challenge.required), (1, 4));
        assert_eq!(
            riven.challenge.complication.as_deref(),
            Some("ResetOnDowned")
        );
    }

    #[test]
    fn malformed_rivens_are_typed_errors() {
        let cases = [
            (
                "/Lotus/Upgrades/Mods/Serration",
                Some("{}"),
                ParseError::NotRiven,
            ),
            (
                "/Lotus/Upgrades/Mods/Randomized/LotusNewRandomModRare",
                Some("{}"),
                ParseError::UnknownClass,
            ),
            (RIFLE, None, ParseError::NoFingerprint),
            (RIFLE, Some("not json"), ParseError::NotJson),
            (RIFLE, Some("[1]"), ParseError::NotJson),
            (RIFLE, Some(r#"{"buffs":[]}"#), ParseError::NoWeapon),
            (
                RIFLE,
                Some(r#"{"compat":"/L/W","buffs":[]}"#),
                ParseError::NoStats,
            ),
            (
                RIFLE,
                Some(r#"{"compat":"/L/W","buffs":[{"Tag":"T"}]}"#),
                ParseError::BadStat,
            ),
            (
                RIFLE,
                Some(r#"{"compat":"/L/W","buffs":[{"Tag":"T","Value":-4}]}"#),
                ParseError::BadStat,
            ),
            (RIFLE, Some(r#"{"challenge":5}"#), ParseError::BadChallenge),
        ];
        for (item_type, fingerprint, expected) in cases {
            assert_eq!(
                parse(item_type, fingerprint),
                Err(expected),
                "{fingerprint:?}"
            );
        }
        let many = format!(
            r#"{{"compat":"/L/W","buffs":[{}]}}"#,
            [r#"{"Tag":"T","Value":1}"#; 9].join(",")
        );
        assert_eq!(parse(RIFLE, Some(&many)), Err(ParseError::TooManyStats));
    }

    #[test]
    fn every_class_round_trips_through_its_item_type() {
        for class in RivenClass::ALL {
            assert_eq!(RivenClass::from_item_type(class.item_type()), Some(class));
        }
        assert_eq!(
            veiled_class("/Lotus/Upgrades/Mods/Randomized/RawModularMeleeRandomMod"),
            Some(Some(RivenClass::Zaw))
        );
        assert_eq!(
            veiled_class("/Lotus/Upgrades/Mods/Randomized/RawSentinelWeaponRandomMod"),
            Some(None)
        );
        assert_eq!(veiled_class(RIFLE), None);
    }

    #[test]
    fn keys_separate_copies_and_fields() {
        let a = RivenKey::new("ab", "c", 0);
        assert_ne!(a, RivenKey::new("a", "bc", 0));
        assert_ne!(a, RivenKey::new("ab", "c", 1));
        assert_eq!(a, RivenKey::new("ab", "c", 0));
    }
}
