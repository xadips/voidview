use warframe_domain::Category;

use super::{CatalogIndex, WfcdItem};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EquipmentGroup {
    Primary,
    Secondary,
    Melee,
    Archwing,
    OtherWeapon,
}

/// Primary weapon Riven class derived from WFCD's explicit subtype. Missing or conflicting
/// evidence is unknown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrimaryWeaponSubtype {
    Rifle,
    Shotgun,
    Bow,
}

impl CatalogIndex {
    pub(super) fn index_equipment_group(&mut self, item: &WfcdItem, category: Option<Category>) {
        let group = equipment_group(item, category);
        if group.is_some()
            || matches!(
                category,
                Some(Category::Frame | Category::Weapon | Category::Companion)
            )
        {
            self.equipment_groups
                .entry(item.unique_name.clone())
                .and_modify(|previous| {
                    if *previous != group {
                        *previous = None;
                    }
                })
                .or_insert(group);
        }
    }

    pub fn equipment_group(&self, path: &str) -> Option<EquipmentGroup> {
        self.equipment_groups.get(path).copied().flatten()
    }

    /// Market name for an unambiguous ordinary weapon recipe slot.
    pub fn helper_component_market_name(&self, path: &str) -> Option<&str> {
        self.helper_component_market_names
            .get(path)
            .and_then(Option::as_ref)
            .map(|(_, name)| name.as_str())
    }
}

fn equipment_group(item: &WfcdItem, category: Option<Category>) -> Option<EquipmentGroup> {
    let item_type = item.item_type.to_ascii_lowercase();
    let source_category = item.category.to_ascii_lowercase();
    if item_type == "archwing" && category == Some(Category::Frame) {
        return Some(EquipmentGroup::Archwing);
    }
    if item_type == "companion weapon"
        || (category == Some(Category::Weapon)
            && item.unique_name.starts_with("/Lotus/Weapons/Operator/"))
    {
        return Some(EquipmentGroup::OtherWeapon);
    }
    if category != Some(Category::Weapon) {
        return None;
    }
    match (source_category.as_str(), item_type.as_str()) {
        ("arch-gun" | "arch-melee", _) | (_, "arch-gun" | "arch-melee") => {
            Some(EquipmentGroup::Archwing)
        }
        ("primary", _) => Some(EquipmentGroup::Primary),
        ("secondary", _) => Some(EquipmentGroup::Secondary),
        ("melee", _) => Some(EquipmentGroup::Melee),
        _ => Some(EquipmentGroup::OtherWeapon),
    }
}
