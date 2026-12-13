use warframe_acquisition::{
    CatalogIndex, InventoryJsonDecoder, InventoryWeaponPartSection, InventoryWeaponSection,
};

const PRIMARY: &str = "/Lotus/Weapons/Tenno/Rifle/Braton";
const SECONDARY: &str = "/Lotus/Weapons/Tenno/Pistol/Lato";
const MELEE: &str = "/Lotus/Weapons/Tenno/Melee/Skana";
const PART: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/BratonPrimeBarrel";
const BLUEPRINT: &str = "/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint";

fn catalog() -> CatalogIndex {
    CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Braton","name":"Braton","type":"Rifle","category":"Primary","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Tenno/Pistol/Lato","name":"Lato","type":"Pistol","category":"Secondary","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Tenno/Melee/Skana","name":"Skana","type":"Melee","category":"Melee","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Tenno/Archwing/Melee/ExaltedArchScythe/ExaltedAWScytheWeapon","name":"Corufell","type":"Melee","category":"Melee","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Tenno/Archwing/Melee/PrimeCorufell/PrimeCorufellScytheWeapon","name":"Corufell Prime","type":"Melee","category":"Melee","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Ostron/Melee/TipOne","name":"Balla","type":"Zaw Component","category":"Melee","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Tenno/SentinelWeapons/Test","name":"Test Sentinel Weapon","type":"Companion Weapon","category":"Primary","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Tenno/Archwing/Primary/Test","name":"Test Arch-Gun","type":"Arch-Gun","category":"Primary","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Tenno/Archwing/Primary/Valid","name":"Valid Arch-Gun","type":"Arch-Gun","category":"Arch-Gun","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Grineer/KuvaLich/HeavyWeapons/Grattler/KuvaGrattler","name":"Kuva Grattler","type":"Arch-Gun","category":"Arch-Gun","masterable":true},
      {"uniqueName":"/Lotus/Types/Friendly/Pets/MoaPets/MoaPetComponents/SwarmerWeapon","name":"Helstrum","type":"Companion Weapon","category":"Primary","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Tenno/Archwing/Melee/Valid","name":"Valid Arch-Melee","type":"Arch-Melee","category":"Arch-Melee","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Operator/Pistols/DrifterPistol/DrifterPistolPlayerWeapon","name":"Sirocco","type":"Pistol","category":"Primary","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/BratonPrime","name":"Braton Prime","type":"Rifle","category":"Primary","masterable":true,
       "components":[
        {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/BratonPrimeBarrel","name":"Barrel","tradable":true,"ducats":15},
        {"uniqueName":"/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint","name":"Blueprint","tradable":true,"ducats":25}
       ]}
    ]"#).unwrap()
}

#[test]
fn catalogue_limits_absence_sections_to_supported_real_weapons_and_parts() {
    let catalog = catalog();
    assert_eq!(
        catalog.inventory_weapon_section(PRIMARY),
        Some(InventoryWeaponSection::LongGuns)
    );
    assert_eq!(
        catalog.inventory_weapon_section(SECONDARY),
        Some(InventoryWeaponSection::Pistols)
    );
    assert_eq!(
        catalog.inventory_weapon_section(MELEE),
        Some(InventoryWeaponSection::Melee)
    );
    for path in [
        "/Lotus/Weapons/Tenno/Archwing/Melee/ExaltedArchScythe/ExaltedAWScytheWeapon",
        "/Lotus/Weapons/Tenno/Archwing/Melee/PrimeCorufell/PrimeCorufellScytheWeapon",
    ] {
        assert_eq!(
            catalog.inventory_weapon_section(path),
            Some(InventoryWeaponSection::Melee)
        );
    }
    for path in [
        "/Lotus/Weapons/Ostron/Melee/TipOne",
        "/Lotus/Weapons/Tenno/Archwing/Primary/Test",
        "/Lotus/Weapons/Operator/Pistols/DrifterPistol/DrifterPistolPlayerWeapon",
    ] {
        assert_eq!(catalog.inventory_weapon_section(path), None, "{path}");
    }
    for (path, section) in [
        (
            "/Lotus/Weapons/Tenno/SentinelWeapons/Test",
            InventoryWeaponSection::SentinelWeapons,
        ),
        (
            "/Lotus/Weapons/Tenno/Archwing/Primary/Valid",
            InventoryWeaponSection::SpaceGuns,
        ),
        (
            "/Lotus/Weapons/Grineer/KuvaLich/HeavyWeapons/Grattler/KuvaGrattler",
            InventoryWeaponSection::SpaceGuns,
        ),
        (
            "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetComponents/SwarmerWeapon",
            InventoryWeaponSection::SentinelWeapons,
        ),
        (
            "/Lotus/Weapons/Tenno/Archwing/Melee/Valid",
            InventoryWeaponSection::SpaceMelee,
        ),
    ] {
        assert_eq!(catalog.inventory_weapon_section(path), Some(section));
    }
    assert_eq!(
        catalog.inventory_weapon_part_section(PART),
        Some(InventoryWeaponPartSection::Built)
    );
    assert_eq!(
        catalog.inventory_weapon_part_section(BLUEPRINT),
        Some(InventoryWeaponPartSection::Blueprint)
    );
    assert_eq!(
        catalog.inventory_weapon_part_section(
            "/Lotus/Types/Recipes/Weapons/WeaponParts/BratonPrimeBarrelBlueprint"
        ),
        None
    );
}

#[test]
fn weapon_and_component_coverage_tracks_each_section_independently() {
    let catalog = catalog();
    let decode = |payload: &serde_json::Value| {
        InventoryJsonDecoder::with_catalog(&catalog)
            .decode_with_facts(&serde_json::to_vec(payload).unwrap())
            .unwrap()
            .1
    };
    let mut payload = serde_json::json!({
        "LastInventorySync": 1,
        "LongGuns": [{"ItemType": PRIMARY}],
        "Pistols": [],
        "Melee": [],
        "SpaceGuns": [], "SpaceMelee": [], "SentinelWeapons": [],
        "MiscItems": [],
        "Recipes": [],
        "PendingRecipes": [],
        "XPInfo": []
    });
    let facts = decode(&payload);
    for section in [
        InventoryWeaponSection::LongGuns,
        InventoryWeaponSection::Pistols,
        InventoryWeaponSection::Melee,
        InventoryWeaponSection::SpaceGuns,
        InventoryWeaponSection::SpaceMelee,
        InventoryWeaponSection::SentinelWeapons,
    ] {
        assert!(facts.weapon_absence_known(section));
    }
    assert!(facts.weapon_part_absence_known(InventoryWeaponPartSection::Built));
    assert!(facts.weapon_part_absence_known(InventoryWeaponPartSection::Blueprint));

    payload["LongGuns"] = serde_json::json!([{"ItemType":PRIMARY},{"ItemType":null}]);
    payload.as_object_mut().unwrap().remove("Pistols");
    payload.as_object_mut().unwrap().remove("PendingRecipes");
    payload["SpaceGuns"] = serde_json::json!([{"ItemType":null}]);
    payload.as_object_mut().unwrap().remove("SpaceMelee");
    let facts = decode(&payload);
    assert!(!facts.weapon_absence_known(InventoryWeaponSection::LongGuns));
    assert!(!facts.weapon_absence_known(InventoryWeaponSection::Pistols));
    assert!(facts.weapon_absence_known(InventoryWeaponSection::Melee));
    assert!(!facts.weapon_absence_known(InventoryWeaponSection::SpaceGuns));
    assert!(!facts.weapon_absence_known(InventoryWeaponSection::SpaceMelee));
    assert!(facts.weapon_absence_known(InventoryWeaponSection::SentinelWeapons));
    assert!(facts.weapon_part_absence_known(InventoryWeaponPartSection::Built));
    assert!(!facts.weapon_part_absence_known(InventoryWeaponPartSection::Blueprint));

    payload["Melee"] = serde_json::json!({});
    payload["MiscItems"] = serde_json::json!([{"ItemType":PART,"ItemCount":4294967296u64}]);
    let facts = decode(&payload);
    assert!(!facts.weapon_absence_known(InventoryWeaponSection::Melee));
    assert!(!facts.weapon_part_absence_known(InventoryWeaponPartSection::Built));
}
