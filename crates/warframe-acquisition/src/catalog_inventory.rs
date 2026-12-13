//! Inventory sections supported by explicit catalogue weapon classifications.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InventoryWeaponSection {
    LongGuns,
    Pistols,
    Melee,
    SpaceGuns,
    SpaceMelee,
    SentinelWeapons,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InventoryWeaponPartSection {
    Built,
    Blueprint,
}

pub(crate) fn weapon_section(
    path: &str,
    category: &str,
    item_type: &str,
    masterable: bool,
) -> Option<InventoryWeaponSection> {
    if !masterable {
        return None;
    }
    if item_type.eq_ignore_ascii_case("Companion Weapon")
        && category.eq_ignore_ascii_case("Primary")
    {
        return Some(InventoryWeaponSection::SentinelWeapons);
    }
    if item_type.eq_ignore_ascii_case("Arch-Gun")
        && category.eq_ignore_ascii_case("Arch-Gun")
        && path.starts_with("/Lotus/Weapons/")
    {
        return Some(InventoryWeaponSection::SpaceGuns);
    }
    if item_type.eq_ignore_ascii_case("Arch-Melee")
        && category.eq_ignore_ascii_case("Arch-Melee")
        && path.starts_with("/Lotus/Weapons/")
    {
        return Some(InventoryWeaponSection::SpaceMelee);
    }
    if !path.starts_with("/Lotus/Weapons/")
        || (path.contains("/Archwing/")
            && !matches!(
                path,
                "/Lotus/Weapons/Tenno/Archwing/Melee/ExaltedArchScythe/ExaltedAWScytheWeapon"
                    | "/Lotus/Weapons/Tenno/Archwing/Melee/PrimeCorufell/PrimeCorufellScytheWeapon"
            ))
        || path.starts_with("/Lotus/Weapons/Operator/")
        || path.contains("/SentinelWeapons/")
        || matches!(
            item_type.to_ascii_lowercase().as_str(),
            "kitgun component" | "zaw component" | "companion weapon"
        )
    {
        return None;
    }
    match category.to_ascii_lowercase().as_str() {
        "primary" => Some(InventoryWeaponSection::LongGuns),
        "secondary" => Some(InventoryWeaponSection::Pistols),
        "melee" => Some(InventoryWeaponSection::Melee),
        _ => None,
    }
}

pub(crate) fn weapon_part_section(path: &str, name: &str) -> Option<InventoryWeaponPartSection> {
    if name == "Blueprint"
        && path.starts_with("/Lotus/Types/Recipes/Weapons/")
        && path.ends_with("Blueprint")
    {
        Some(InventoryWeaponPartSection::Blueprint)
    } else if name != "Blueprint" && path.starts_with("/Lotus/Types/Recipes/Weapons/WeaponParts/") {
        Some(InventoryWeaponPartSection::Built)
    } else {
        None
    }
}
