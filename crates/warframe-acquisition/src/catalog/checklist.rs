use super::{CatalogIndex, WfcdItem, valid_unique_name};

/// Catalogue-specific checklist exceptions, kept separate from inventory and trading taxonomy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChecklistClassification {
    Resource,
    Cosmetic,
    Excluded,
}

pub(super) fn is_khora_companion(path: &str) -> bool {
    matches!(
        path,
        "/Lotus/Powersuits/Khora/Kavat/KhoraKavatPowerSuit"
            | "/Lotus/Powersuits/Khora/Kavat/KhoraPrimeKavatPowerSuit"
    )
}

// WFCD's Mods category also contains Focus nodes and innate weapon affixes. These bounded
// families describe equippable cards; the decoder compares the exact item ID in both upgrade
// sections. An unrecognized family remains unknown rather than assuming absence.
pub(super) fn checklist_upgrade_mod(item: &WfcdItem) -> bool {
    if !item.category.eq_ignore_ascii_case("mods") {
        return false;
    }
    let path = item.unique_name.as_str();
    (item.item_type.eq_ignore_ascii_case("warframe mod") && path.starts_with("/Lotus/Powersuits/"))
        || (item.item_type.eq_ignore_ascii_case("stance mod")
            && path.starts_with("/Lotus/Weapons/Tenno/Melee/MeleeTrees/"))
        || (item.item_type.eq_ignore_ascii_case("companion mod")
            && (path.starts_with("/Lotus/Types/Sentinels/SentinelPrecepts/")
                || (path.starts_with("/Lotus/Types/Friendly/Pets/")
                    && path.rsplit_once('/').is_some_and(|(directories, _)| {
                        directories.split('/').any(|segment| {
                            segment.ends_with("Precept") || segment.ends_with("Precepts")
                        })
                    }))))
}

pub(super) fn checklist_classification(item: &WfcdItem) -> Option<ChecklistClassification> {
    let path = item.unique_name.as_str();
    if is_khora_companion(path) || item.category.eq_ignore_ascii_case("enemy") {
        Some(ChecklistClassification::Excluded)
    } else if (item.category.eq_ignore_ascii_case("pets")
        && item.item_type.eq_ignore_ascii_case("pet parts")
        && path.starts_with("/Lotus/Types/Friendly/Pets/CreaturePets/CreaturePetParts/"))
        || (item.category.eq_ignore_ascii_case("misc")
            && item.item_type.eq_ignore_ascii_case("pet resource")
            && matches!(
                path,
                "/Lotus/Types/Game/CatbrowPet/CatbrowGeneticSignature"
                    | "/Lotus/Types/Game/CatbrowPet/CatbrowGeneticSignatureStarterPack"
            ))
    {
        Some(ChecklistClassification::Resource)
    } else if item.category.eq_ignore_ascii_case("skins")
        && ((matches!(
            item.item_type.to_ascii_lowercase().as_str(),
            "fur color" | "fur pattern"
        ) && path.starts_with("/Lotus/Types/Game/CatbrowPet/"))
            || (item.item_type.eq_ignore_ascii_case("skin")
                && path.starts_with("/Lotus/Types/Game/CatbrowPet/BodyTypes/")))
    {
        Some(ChecklistClassification::Cosmetic)
    } else {
        None
    }
}

impl CatalogIndex {
    // Store only exceptions and supported external mods, while rejecting conflicting duplicate
    // metadata in a second pass. Ordinary catalogue entries need no additional allocation.
    pub(super) fn index_checklist(&mut self, items: &[WfcdItem]) {
        for item in items
            .iter()
            .filter(|item| valid_unique_name(&item.unique_name))
        {
            if let Some(classification) = checklist_classification(item) {
                self.checklist_classifications
                    .entry(item.unique_name.clone())
                    .or_insert(Some(classification));
            }
            if checklist_upgrade_mod(item) {
                self.checklist_upgrade_mods
                    .entry(item.unique_name.clone())
                    .or_insert(true);
            }
        }
        for item in items {
            if let Some(previous) = self.checklist_classifications.get_mut(&item.unique_name)
                && *previous != checklist_classification(item)
            {
                *previous = None;
            }
            if let Some(previous) = self.checklist_upgrade_mods.get_mut(&item.unique_name) {
                *previous &= checklist_upgrade_mod(item);
            }
        }
    }

    /// Evidence-backed presentation exceptions; does not alter trading or crafting metadata.
    pub fn checklist_classification(&self, path: &str) -> Option<ChecklistClassification> {
        if let Some(exception) = self.zaw_checklist_exception(path) {
            return Some(exception);
        }
        if is_khora_companion(path) {
            return Some(ChecklistClassification::Excluded);
        }
        self.checklist_classifications.get(path).copied().flatten()
    }

    /// Whether public metadata identifies an equippable mod in a supported external namespace.
    pub fn checklist_upgrade_mod(&self, path: &str) -> bool {
        self.checklist_upgrade_mods
            .get(path)
            .copied()
            .unwrap_or(false)
    }
}
