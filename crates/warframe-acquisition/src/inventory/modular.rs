use super::model::{FoundrySection, ObservedRows, RawInventory, validate_item_type};

pub(super) fn evidence(raw: &RawInventory) -> (FoundrySection, FoundrySection) {
    let mut kitgun = FoundrySection {
        identified: raw.long_guns.valid_items() && raw.pistols.valid_items(),
        ..Default::default()
    };
    for section in [&raw.long_guns, &raw.pistols] {
        collect(
            section,
            &mut kitgun,
            |path| {
                path.starts_with("/Lotus/Weapons/SolarisUnited/Primary/LotusModularPrimary")
                    || path
                        .starts_with("/Lotus/Weapons/SolarisUnited/Secondary/LotusModularSecondary")
            },
            crate::is_kitgun_chamber,
        );
    }
    let mut amp = FoundrySection {
        identified: raw.operator_amps.valid_items(),
        ..Default::default()
    };
    collect(
        &raw.operator_amps,
        &mut amp,
        |path| path == "/Lotus/Weapons/Sentients/OperatorAmplifiers/OperatorAmpWeapon",
        crate::is_amp_prism,
    );
    (kitgun, amp)
}

fn collect(
    section: &ObservedRows,
    result: &mut FoundrySection,
    is_build: impl Fn(&str) -> bool,
    is_part: impl Fn(&str) -> bool,
) {
    for row in &section.rows {
        let Some(path) = row.get("ItemType").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if !is_build(path) {
            continue;
        }
        let Some(parts) = row
            .get("ModularParts")
            .and_then(serde_json::Value::as_array)
        else {
            result.identified = false;
            continue;
        };
        let mut identities = parts
            .iter()
            .filter_map(|part| part.as_str().filter(|part| is_part(part)));
        let Some(identity) = identities.next() else {
            result.identified = false;
            continue;
        };
        if identities.next().is_some()
            || parts
                .iter()
                .any(|part| !part.as_str().is_some_and(validate_item_type))
        {
            result.identified = false;
            continue;
        }
        let count = result.counts.entry(identity.to_owned()).or_default();
        *count = count.saturating_add(1);
    }
}

pub(super) fn zaw_evidence(raw: &RawInventory) -> FoundrySection {
    const BASE: &str = "/Lotus/Weapons/Ostron/Melee/LotusModularWeapon";
    let mut result = FoundrySection {
        identified: raw.melee.valid_items(),
        ..Default::default()
    };
    for row in &raw.melee.rows {
        let item_type = row.get("ItemType").and_then(serde_json::Value::as_str);
        if item_type != Some(BASE) {
            if item_type.is_some_and(|path| {
                path.starts_with("/Lotus/Weapons/Ostron/Melee/LotusModular")
                    || crate::canonical_zaw_strike(path).is_some()
            }) {
                result.identified = false;
            }
            continue;
        }
        let Some(parts) = row
            .get("ModularParts")
            .and_then(serde_json::Value::as_array)
        else {
            result.identified = false;
            continue;
        };
        let mut strikes = parts
            .iter()
            .filter_map(|part| part.as_str().and_then(crate::canonical_zaw_strike));
        let Some(strike) = strikes.next() else {
            result.identified = false;
            continue;
        };
        if strikes.next().is_some()
            || parts
                .iter()
                .any(|part| !part.as_str().is_some_and(validate_item_type))
        {
            result.identified = false;
            continue;
        }
        let count = result.counts.entry(strike).or_default();
        *count = count.saturating_add(1);
    }
    result
}
