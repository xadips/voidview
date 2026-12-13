use super::{CatalogIndex, ChecklistClassification};

/// A Zaw's mastery identity is its strike, including the equivalent Conclave variant.
pub fn canonical_zaw_strike(path: &str) -> Option<String> {
    for (prefix, names) in [
        (
            "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/",
            &[
                "TipOne", "TipTwo", "TipThree", "TipFour", "TipFive", "TipSix",
            ][..],
        ),
        (
            "/Lotus/Weapons/Ostron/Melee/ModularMelee02/Tip/",
            &["TipNine", "TipTen", "TipEleven"][..],
        ),
        (
            "/Lotus/Weapons/Ostron/Melee/ModularMeleeInfested/Tips/",
            &["InfestedTipOne", "InfestedTipTwo"][..],
        ),
    ] {
        let Some(name) = path.strip_prefix(prefix) else {
            continue;
        };
        let name = name.strip_prefix("PvPVariant").unwrap_or(name);
        if names.contains(&name) {
            return Some(format!("{prefix}{name}"));
        }
    }
    None
}

impl CatalogIndex {
    pub(super) fn zaw_alias_excluded(&self, path: &str) -> bool {
        canonical_zaw_strike(path).is_some_and(|canonical| {
            canonical != path
                && self
                    .items
                    .get(&canonical)
                    .is_some_and(|item| item.masterable())
        })
    }

    pub(super) fn hide_zaw_aliases(&mut self) {
        let aliases: Vec<_> = self
            .classified_paths
            .iter()
            .filter(|path| self.zaw_alias_excluded(path))
            .cloned()
            .collect();
        for alias in aliases {
            self.classified_paths.remove(&alias);
        }
    }

    pub(super) fn zaw_checklist_exception(&self, path: &str) -> Option<ChecklistClassification> {
        (path == "/Lotus/Weapons/Ostron/Melee/LotusModularWeapon"
            || path.starts_with("/Lotus/Weapons/SolarisUnited/Primary/LotusModularPrimary")
            || path.starts_with("/Lotus/Weapons/SolarisUnited/Secondary/LotusModularSecondary")
            || path == "/Lotus/Weapons/Sentients/OperatorAmplifiers/OperatorAmpWeapon"
            || self.zaw_alias_excluded(path))
        .then_some(ChecklistClassification::Excluded)
    }
}
