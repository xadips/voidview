use warframe_domain::Category;

use super::{WfcdItem, checklist, is_amp_prism, is_kitgun_chamber};

pub(super) fn classify_item(item: &WfcdItem) -> Option<Category> {
    // This entry is the Helminth ability, not equipment.
    if item.unique_name == "/Lotus/Powersuits/PowersuitAbilities/Helminth"
        || checklist::is_khora_companion(&item.unique_name)
    {
        return None;
    }
    if is_amp_prism(&item.unique_name)
        || is_kitgun_chamber(&item.unique_name)
        || (item.item_type.eq_ignore_ascii_case("amp")
            && super::modular::is_amp_auxiliary_part(&item.unique_name))
    {
        return Some(Category::Weapon);
    }
    let category = item.category.to_ascii_lowercase();
    let item_type = item.item_type.to_ascii_lowercase();
    let path = item.unique_name.as_str();
    // Classify mods before path-based equipment.
    if category == "mods" {
        Some(Category::Mod)
    } else if category == "arcanes" {
        Some(Category::Arcane)
    } else if item_type == "companion weapon" {
        Some(Category::Weapon)
    } else if item_type == "k-drive component" {
        Some(Category::Vehicle)
    } else if category.contains("warframe")
        || matches!(item_type.as_str(), "warframe" | "archwing" | "necramech")
    {
        Some(Category::Frame)
    } else if category.contains("companion")
        || category == "pets"
        || matches!(
            item_type.as_str(),
            "sentinel" | "kubrow" | "kavat" | "moa" | "pets"
        )
        || path.contains("/Types/Game/CatbrowPet/")
        || path.contains("/Types/Friendly/Catbrow")
        || path.contains("/Types/Friendly/Pets/")
    {
        Some(Category::Companion)
    } else if matches!(
        category.as_str(),
        "primary" | "secondary" | "melee" | "archwing" | "arch-gun" | "arch-melee"
    ) || matches!(
        item_type.as_str(),
        "rifle"
            | "shotgun"
            | "bow"
            | "pistol"
            | "melee"
            | "archgun"
            | "archmelee"
            | "arch-gun"
            | "arch-melee"
            | "kitgun component"
            | "zaw component"
    ) {
        Some(Category::Weapon)
    } else if category.contains("relic") || item_type == "relic" {
        Some(Category::Relic)
    } else if category.contains("resource") || item_type == "resource" {
        Some(Category::Resource)
    } else if category.contains("blueprint") || item_type == "blueprint" {
        Some(Category::Blueprint)
    } else {
        None
    }
}
