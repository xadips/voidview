//! The slice of DE's Public Export that grading needs: riven base values and weapon names.
//!
//! `ExportUpgrades_en.json` lists each riven class as an upgrade whose `upgradeEntries` carry the
//! stat tags, naming fragments and their base value (`upgradeValues[0].value`), and
//! `ExportWeapons_en.json` lists
//! weapons with their name and `omegaAttenuation`. Only these fields are kept, so the cached
//! form is a few tens of kilobytes. The index (`index_en.txt.lzma`, decoded by the caller) maps
//! each export to its hashed manifest name.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::formula::{Base, unit_of_template};
use crate::model::RivenClass;

pub const UPGRADES_EXPORT: &str = "ExportUpgrades_en.json";
pub const WEAPONS_EXPORT: &str = "ExportWeapons_en.json";

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Weapon {
    pub name: String,
    /// `omegaAttenuation`, when the export has it.
    pub attenuation: Option<f32>,
    /// `productCategory`: `LongGuns`, `Pistols`, `Melee`, `SpaceGuns`, `SentinelWeapons`, ...
    pub category: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Affixes {
    pub prefix: String,
    pub suffix: String,
}

/// Base values per riven class and the weapons by `uniqueName`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct RivenExport {
    /// Naming fragments by class and canonical stat. Older caches omit this map.
    #[serde(default)]
    pub affixes: BTreeMap<RivenClass, BTreeMap<String, Affixes>>,
    pub classes: BTreeMap<RivenClass, BTreeMap<String, Base>>,
    pub weapons: BTreeMap<String, Weapon>,
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum ExportError {
    #[error("{0} is not readable JSON")]
    NotJson(&'static str),
    #[error("{0} has an unexpected shape")]
    Shape(&'static str),
    #[error("the export lists no base values")]
    NoBases,
    #[error("the export lists no weapons")]
    NoWeapons,
}

impl RivenExport {
    /// Builds the export from the two downloaded documents.
    pub fn parse(upgrades: &[u8], weapons: &[u8]) -> Result<Self, ExportError> {
        let upgrades = lenient_json(upgrades, UPGRADES_EXPORT)?;
        let weapons = lenient_json(weapons, WEAPONS_EXPORT)?;
        let classes = classes_of(&upgrades)?;
        let affixes = affixes_of(&upgrades);
        let weapons = weapons_of(&weapons)?;
        Ok(Self {
            classes,
            weapons,
            affixes,
        })
    }

    /// The base value of `tag` on `class`.
    pub fn base(&self, class: RivenClass, tag: &str) -> Option<&Base> {
        self.classes.get(&class)?.get(tag)
    }

    pub fn weapon(&self, unique_name: &str) -> Option<&Weapon> {
        self.weapons.get(unique_name)
    }

    /// Whether the data can grade anything: base values for at least one class.
    pub fn is_usable(&self) -> bool {
        self.classes.values().any(|bases| !bases.is_empty())
    }
}

/// DE's documents have carried raw control characters inside strings; JSON whitespace between
/// tokens is the only place one is legal, so a second attempt turns them all into spaces.
fn lenient_json(bytes: &[u8], what: &'static str) -> Result<Value, ExportError> {
    serde_json::from_slice(bytes).or_else(|_| {
        let cleaned: Vec<u8> = bytes
            .iter()
            .map(|&b| if b < 0x20 { b' ' } else { b })
            .collect();
        serde_json::from_slice(&cleaned).map_err(|_| ExportError::NotJson(what))
    })
}

fn classes_of(
    document: &Value,
) -> Result<BTreeMap<RivenClass, BTreeMap<String, Base>>, ExportError> {
    let upgrades = document
        .get("ExportUpgrades")
        .and_then(Value::as_array)
        .ok_or(ExportError::Shape(UPGRADES_EXPORT))?;
    let mut classes = BTreeMap::new();
    for upgrade in upgrades {
        let Some(class) = upgrade
            .get("uniqueName")
            .and_then(Value::as_str)
            .and_then(RivenClass::from_item_type)
        else {
            continue;
        };
        let Some(entries) = upgrade.get("upgradeEntries").and_then(Value::as_array) else {
            continue;
        };
        let bases: &mut BTreeMap<String, Base> = classes.entry(class).or_default();
        for entry in entries {
            let Some(tag) = entry.get("tag").and_then(Value::as_str) else {
                continue;
            };
            let Some(first) = entry
                .get("upgradeValues")
                .and_then(Value::as_array)
                .and_then(|values| values.first())
            else {
                continue;
            };
            let Some(value) = first.get("value").and_then(Value::as_f64) else {
                continue;
            };
            let template = first.get("locTag").and_then(Value::as_str);
            bases.insert(
                tag.to_owned(),
                Base {
                    value: value as f32,
                    unit: unit_of_template(template, tag),
                    reverse: first
                        .get("reverseValueSymbol")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                },
            );
        }
    }
    if classes.values().all(BTreeMap::is_empty) {
        return Err(ExportError::NoBases);
    }
    Ok(classes)
}

fn affixes_of(document: &Value) -> BTreeMap<RivenClass, BTreeMap<String, Affixes>> {
    let mut classes = BTreeMap::new();
    let Some(upgrades) = document.get("ExportUpgrades").and_then(Value::as_array) else {
        return classes;
    };
    for upgrade in upgrades {
        let Some(class) = upgrade
            .get("uniqueName")
            .and_then(Value::as_str)
            .and_then(RivenClass::from_item_type)
        else {
            continue;
        };
        let Some(entries) = upgrade.get("upgradeEntries").and_then(Value::as_array) else {
            continue;
        };
        for entry in entries {
            let (Some(tag), Some(prefix), Some(suffix)) = (
                entry.get("tag").and_then(Value::as_str),
                entry.get("prefixTag").and_then(Value::as_str),
                entry.get("suffixTag").and_then(Value::as_str),
            ) else {
                continue;
            };
            // DE's naming fragments are lowercase ASCII words. Reject malformed fragments.
            if prefix.is_empty()
                || suffix.is_empty()
                || !prefix.bytes().all(|c| c.is_ascii_lowercase())
                || !suffix.bytes().all(|c| c.is_ascii_lowercase())
            {
                continue;
            }
            classes.entry(class).or_insert_with(BTreeMap::new).insert(
                tag.to_owned(),
                Affixes {
                    prefix: prefix.to_owned(),
                    suffix: suffix.to_owned(),
                },
            );
        }
    }
    classes
}

fn weapons_of(document: &Value) -> Result<BTreeMap<String, Weapon>, ExportError> {
    let weapons = document
        .get("ExportWeapons")
        .and_then(Value::as_array)
        .ok_or(ExportError::Shape(WEAPONS_EXPORT))?;
    let mut by_name = BTreeMap::new();
    for weapon in weapons {
        let (Some(unique), Some(name)) = (
            weapon.get("uniqueName").and_then(Value::as_str),
            weapon.get("name").and_then(Value::as_str),
        ) else {
            continue;
        };
        by_name.insert(
            unique.to_owned(),
            Weapon {
                name: name.to_owned(),
                attenuation: weapon
                    .get("omegaAttenuation")
                    .and_then(Value::as_f64)
                    .filter(|a| a.is_finite() && *a > 0.0)
                    .map(|a| a as f32),
                category: weapon
                    .get("productCategory")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
        );
    }
    if by_name.is_empty() {
        return Err(ExportError::NoWeapons);
    }
    Ok(by_name)
}

/// Finds `export` in the decoded index (`<name>!<hash>` per line, CRLF) and returns the file name
/// the manifest URL ends in.
pub fn manifest_name(index: &str, export: &str) -> Option<String> {
    index
        .lines()
        .map(str::trim)
        .find(|line| {
            line.strip_prefix(export)
                .is_some_and(|rest| rest.starts_with('!'))
        })
        .filter(|line| {
            line.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'!' | b'+'))
        })
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formula::Unit;

    const UPGRADES: &str = r#"{"ExportUpgrades":[
      {"uniqueName":"/Lotus/Upgrades/Mods/Serration","name":"Serration"},
      {"uniqueName":"/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod","name":"Rifle Riven Mod"},
      {"uniqueName":"/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare","upgradeEntries":[
        {"tag":"WeaponCritChanceMod","upgradeValues":[{"value":0.016666001,"locTag":"|val|% Critical Chance"}]},
        {"tag":"WeaponFireRateMod","upgradeValues":[{"value":0.00667,"locTag":"|val|% Fire Rate"},{"value":0.00667}]},
        {"tag":"WeaponRecoilReductionMod","upgradeValues":[{"value":-0.01,"locTag":"|val|% Weapon Recoil"}]},
        {"tag":"WeaponPunctureDepthMod","upgradeValues":[{"value":0.03,"locTag":"|val| Punch Through"}]},
        {"tag":"WeaponFactionDamageCorpus","upgradeValues":[{"value":0.005,"locTag":"|val| Damage to Corpus"}]},
        {"tag":"NoValues","upgradeValues":[]},
        {"upgradeValues":[{"value":1}]}
      ]},
      {"uniqueName":"/Lotus/Upgrades/Mods/Randomized/PlayerMeleeWeaponRandomModRare","upgradeEntries":[
        {"tag":"WeaponMeleeComboPointsOnHitMod","upgradeValues":[{"value":-0.01165,"locTag":"|val|% Chance to Gain Combo Count","reverseValueSymbol":true}]}
      ]}
    ]}"#;

    const WEAPONS: &str = r#"{"ExportWeapons":[
      {"name":"Braton","uniqueName":"/Lotus/Weapons/Tenno/Rifle/Rifle","productCategory":"LongGuns","omegaAttenuation":1.2},
      {"name":"Older","uniqueName":"/Lotus/Weapons/Old","productCategory":"Pistols"},
      {"name":"Bad","uniqueName":"/Lotus/Weapons/Bad","omegaAttenuation":-3},
      {"uniqueName":"/Lotus/Weapons/Nameless"}
    ]}"#;

    #[test]
    fn bases_and_weapons_are_read() {
        let export = RivenExport::parse(UPGRADES.as_bytes(), WEAPONS.as_bytes()).unwrap();
        assert!(export.is_usable());
        let crit = export
            .base(RivenClass::Rifle, "WeaponCritChanceMod")
            .unwrap();
        assert_eq!(
            (crit.value, crit.unit, crit.reverse),
            (0.016_666, Unit::Percent, false)
        );
        assert_eq!(
            export
                .base(RivenClass::Rifle, "WeaponPunctureDepthMod")
                .unwrap()
                .unit,
            Unit::Flat
        );
        assert_eq!(
            export
                .base(RivenClass::Rifle, "WeaponFactionDamageCorpus")
                .unwrap()
                .unit,
            Unit::Multiplier
        );
        assert_eq!(
            export
                .base(RivenClass::Rifle, "WeaponFireRateMod")
                .unwrap()
                .value,
            0.00667,
            "the first value counts"
        );
        assert!(export.base(RivenClass::Rifle, "NoValues").is_none());
        assert!(
            export
                .base(RivenClass::Shotgun, "WeaponCritChanceMod")
                .is_none()
        );
        let combo = export
            .base(RivenClass::Melee, "WeaponMeleeComboPointsOnHitMod")
            .unwrap();
        assert!(combo.reverse && combo.value < 0.0);

        let braton = export.weapon("/Lotus/Weapons/Tenno/Rifle/Rifle").unwrap();
        assert_eq!(
            (braton.name.as_str(), braton.attenuation),
            ("Braton", Some(1.2))
        );
        assert_eq!(
            export.weapon("/Lotus/Weapons/Old").unwrap().attenuation,
            None
        );
        assert_eq!(
            export.weapon("/Lotus/Weapons/Bad").unwrap().attenuation,
            None
        );
        assert!(export.weapon("/Lotus/Weapons/Nameless").is_none());
    }

    #[test]
    fn the_cached_form_round_trips() {
        let export = RivenExport::parse(UPGRADES.as_bytes(), WEAPONS.as_bytes()).unwrap();
        let text = serde_json::to_string(&export).unwrap();
        assert_eq!(serde_json::from_str::<RivenExport>(&text).unwrap(), export);
    }

    #[test]
    fn control_characters_inside_strings_do_not_fail_the_parse() {
        let dirty = WEAPONS.replace("Braton", "Bra\ton\r\nx");
        let export = RivenExport::parse(UPGRADES.as_bytes(), dirty.as_bytes()).unwrap();
        assert!(export.weapon("/Lotus/Weapons/Tenno/Rifle/Rifle").is_some());
    }

    #[test]
    fn shapes_that_cannot_grade_are_errors() {
        assert_eq!(
            RivenExport::parse(b"nope", WEAPONS.as_bytes()),
            Err(ExportError::NotJson(UPGRADES_EXPORT))
        );
        assert_eq!(
            RivenExport::parse(b"{}", WEAPONS.as_bytes()),
            Err(ExportError::Shape(UPGRADES_EXPORT))
        );
        assert_eq!(
            RivenExport::parse(br#"{"ExportUpgrades":[]}"#, WEAPONS.as_bytes()),
            Err(ExportError::NoBases)
        );
        assert_eq!(
            RivenExport::parse(UPGRADES.as_bytes(), br#"{"ExportWeapons":[]}"#),
            Err(ExportError::NoWeapons)
        );
    }

    #[test]
    fn the_index_names_the_manifest() {
        let index = "ExportCustoms_en.json!00_aaaa\r\nExportUpgrades_en.json!00_iIR9+Vc-4\r\nExportWeapons_en.json!00_Lp7t\r\n";
        assert_eq!(
            manifest_name(index, UPGRADES_EXPORT).as_deref(),
            Some("ExportUpgrades_en.json!00_iIR9+Vc-4")
        );
        assert_eq!(manifest_name(index, "ExportGear_en.json"), None);
        assert_eq!(
            manifest_name("ExportUpgrades_en.json!00_a/../b", UPGRADES_EXPORT),
            None
        );
        assert_eq!(
            manifest_name("ExportUpgrades_en.jsonx!00_a", UPGRADES_EXPORT),
            None
        );
    }
}
