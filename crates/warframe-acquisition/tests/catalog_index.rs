mod common;

use common::recipes::*;
use warframe_acquisition::{
    CatalogIndex, ComponentKind, InventoryJsonDecoder, PriceTable, SnapshotDecoder,
    reward_name_matches,
};
use warframe_domain::Category;

#[test]
fn known_kitgun_chambers_and_amp_prisms_are_masterable_equipment() {
    let catalog = CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Weapons/Infested/Pistols/InfKitGun/Barrels/InfBarrelEgg/InfModularBarrelEggPart","name":"Sporelacer","type":"Pistol","category":"Misc","masterable":false},
      {"uniqueName":"/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Barrel/SentAmpSet1BarrelPartA","name":"Raplak Prism","type":"Amp","category":"Misc","masterable":false},
      {"uniqueName":"/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/SentAmpSet1GripPartA","name":"Clapkra Brace","type":"Amp","category":"Misc","masterable":false}
    ]"#).unwrap();
    for path in [
        "/Lotus/Weapons/Infested/Pistols/InfKitGun/Barrels/InfBarrelEgg/InfModularBarrelEggPart",
        "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Barrel/SentAmpSet1BarrelPartA",
    ] {
        let item = catalog.resolve(path).unwrap();
        assert_eq!(item.category(), Some(Category::Weapon));
        assert!(item.masterable());
    }
    assert!(
        !catalog
            .resolve("/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/SentAmpSet1GripPartA")
            .unwrap()
            .masterable()
    );
    assert!(!warframe_acquisition::is_amp_prism(
        "/Lotus/Weapons/Sentients/OperatorAmplifiers/SentAmpPreBuiltGun"
    ));
}

#[test]
fn amp_braces_and_scaffolds_are_weapons_but_not_mastery_entries() {
    use warframe_acquisition::{ChecklistClassification, EquipmentGroup};
    // Public WFCD component IDs from the 0.4.17 Foundry catalogue.
    let parts = [
        (
            "Anspatha Brace",
            "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set2/Grip/SentAmpSet2GripPartA",
        ),
        (
            "Certus Brace",
            "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Grip/CorpAmpSet1GripPartC",
        ),
        (
            "Clapkra Brace",
            "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/SentAmpSet1GripPartA",
        ),
        (
            "Dissic Scaffold",
            "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Chassis/CorpAmpSet1ChassisPartB",
        ),
        (
            "Exard Scaffold",
            "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Chassis/CorpAmpSet1ChassisPartA",
        ),
        (
            "Juttni Brace",
            "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/SentAmpSet1GripPartB",
        ),
        (
            "Klebrik Scaffold",
            "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Chassis/SentAmpSet1ChassisPartC",
        ),
        (
            "Lohrin Brace",
            "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/SentAmpSet1GripPartC",
        ),
        (
            "Pencha Scaffold",
            "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Chassis/SentAmpSet1ChassisPartA",
        ),
        (
            "Phahd Scaffold",
            "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set2/Chassis/SentAmpSet2ChassisPartA",
        ),
        (
            "Plaga Brace",
            "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Grip/CorpAmpSet1GripPartB",
        ),
        (
            "Propa Scaffold",
            "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Chassis/CorpAmpSet1ChassisPartC",
        ),
        (
            "Shraksun Scaffold",
            "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Chassis/SentAmpSet1ChassisPartB",
        ),
        (
            "Suo Brace",
            "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Grip/CorpAmpSet1GripPartA",
        ),
    ];
    let items: Vec<_> = parts.iter().map(|(name, path)| serde_json::json!({
        "uniqueName": path, "name": name, "type": "Amp", "category": "Misc", "masterable": false
    })).collect();
    let catalog = CatalogIndex::from_wfcd_json(&serde_json::to_vec(&items).unwrap()).unwrap();
    for (name, path) in parts {
        let item = catalog.resolve(path).unwrap();
        assert_eq!(item.category(), Some(Category::Weapon), "{name}");
        assert_eq!(
            catalog.equipment_group(path),
            Some(EquipmentGroup::OtherWeapon),
            "{name}"
        );
        assert!(!item.masterable(), "{name}");
        assert_eq!(
            catalog.checklist_classification(path),
            Some(ChecklistClassification::Excluded),
            "{name}"
        );
    }
    assert!(catalog.unowned_masterables([]).unwrap().is_empty());

    let catalog = CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/SentAmpSet1GripPartA","name":"Wrong Type","type":"Blueprint","category":"Misc"},
      {"uniqueName":"/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/SentAmpSet1GripPartABlueprint","name":"Blueprint","type":"Amp","category":"Misc"},
      {"uniqueName":"/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/Synthetic","name":"Synthetic","type":"Amp","category":"Misc"},
      {"uniqueName":"/Lotus/Weapons/Sentients/OperatorAmplifiers/SentTrainingAmplifier/SentAmpTrainingWeapon","name":"Mote Amp","type":"Amp","category":"Misc"}
    ]"#).unwrap();
    for path in [
        "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/SentAmpSet1GripPartA",
        "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/SentAmpSet1GripPartABlueprint",
        "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/Synthetic",
        "/Lotus/Weapons/Sentients/OperatorAmplifiers/SentTrainingAmplifier/SentAmpTrainingWeapon",
    ] {
        assert_ne!(
            catalog.resolve(path).unwrap().category(),
            Some(Category::Weapon),
            "{path}"
        );
    }
}

#[test]
fn modular_weapon_components_are_hidden_from_collection_without_hiding_strikes() {
    use warframe_acquisition::ChecklistClassification::Excluded;
    let catalog = CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Weapons/Ostron/Melee/ModularMelee01/Handle/HandleFive","name":"Jayap","type":"Zaw Component","category":"Melee"},
      {"uniqueName":"/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipFive","name":"Dehtat","type":"Zaw Component","category":"Melee","masterable":true}
    ]"#).unwrap();
    for path in [
        "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Handle/HandleFive",
        "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Balance/BalanceSpeedI",
        "/Lotus/Weapons/SolarisUnited/Secondary/SUModularSecondarySet1/Handle/SUModularSecondaryHandleAPart",
        "/Lotus/Weapons/SolarisUnited/Secondary/SUModularSecondarySet1/Clip/SUModularCapIClipPart",
        "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/SentAmpSet1GripPartA",
        "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Chassis/CorpAmpSet1ChassisPartB",
    ] {
        assert_eq!(
            catalog.checklist_classification(path),
            Some(Excluded),
            "{path}"
        );
    }
    assert!(
        catalog
            .resolve("/Lotus/Weapons/Ostron/Melee/ModularMelee01/Handle/HandleFive")
            .is_some()
    );
    for path in [
        "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipFive",
        "/Lotus/Weapons/SolarisUnited/Secondary/SUModularSecondarySet1/Barrel/SUModularSecondaryBarrelAPart",
        "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Barrel/SentAmpSet1BarrelPartA",
    ] {
        assert_eq!(catalog.checklist_classification(path), None, "{path}");
    }
    let mut fallback = CatalogIndex::from_wfcd_json(b"[]").unwrap();
    fallback.merge_public_exports(
        br#"{"ExportWarframes":[{"uniqueName":"/Lotus/Powersuits/Example","name":"Example","productCategory":"Suits"}]}"#,
        br#"{"ExportWeapons":[{"uniqueName":"/Lotus/Weapons/Ostron/Melee/ModularMelee01/Handle/HandleFive","name":"Jayap","productCategory":"Melee"},{"uniqueName":"/Lotus/Weapons/SolarisUnited/Primary/LotusModularPrimaryShotgun","name":"Kitgun","productCategory":"LongGuns"}]}"#,
        br#"{"ExportResources":[{"uniqueName":"/Lotus/Types/Items/Test","name":"Test"}]}"#,
    ).unwrap();
    let remaining = fallback.unowned_masterables([]).unwrap();
    assert!(
        !remaining
            .iter()
            .any(|entry| entry.item.name == "Jayap" || entry.item.name == "Kitgun")
    );
}

#[test]
fn zaw_pvp_aliases_remain_resolvable_but_not_collectible_duplicates() {
    use warframe_acquisition::ChecklistClassification;
    let catalog = CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipFive","name":"Dehtat","type":"Zaw Component","category":"Melee","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/PvPVariantTipFive","name":"Dehtat","type":"Zaw Component","category":"Melee","masterable":false},
      {"uniqueName":"/Lotus/Weapons/Ostron/Melee/ModularMeleeInfested/Tips/InfestedTipOne","name":"Plague Kripath","type":"Zaw Component","category":"Melee","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Ostron/Melee/ModularMeleeInfested/Tips/PvPVariantInfestedTipOne","name":"Plague Kripath","type":"Zaw Component","category":"Melee","masterable":false},
      {"uniqueName":"/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/PvPVariantTipOne","name":"Balla","type":"Zaw Component","category":"Melee","masterable":false}
    ]"#).unwrap();
    for (normal, alias) in [
        (
            "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipFive",
            "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/PvPVariantTipFive",
        ),
        (
            "/Lotus/Weapons/Ostron/Melee/ModularMeleeInfested/Tips/InfestedTipOne",
            "/Lotus/Weapons/Ostron/Melee/ModularMeleeInfested/Tips/PvPVariantInfestedTipOne",
        ),
    ] {
        assert!(catalog.resolve(alias).is_some());
        assert_eq!(
            catalog.checklist_classification(alias),
            Some(ChecklistClassification::Excluded)
        );
        assert_eq!(
            warframe_acquisition::canonical_zaw_strike(alias).as_deref(),
            Some(normal)
        );
        assert!(catalog.classified_items().any(|(path, _)| path == normal));
        assert!(!catalog.classified_items().any(|(path, _)| path == alias));
    }
    assert_eq!(
        catalog.checklist_classification(
            "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/PvPVariantTipOne"
        ),
        None
    );
    assert_eq!(
        warframe_acquisition::canonical_zaw_strike(
            "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipFiveBlueprint"
        ),
        None
    );
}

#[test]
fn khora_companions_are_excluded_from_equipment_and_collection() {
    use warframe_acquisition::ChecklistClassification;

    let catalog = CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Powersuits/Khora/Kavat/KhoraKavatPowerSuit","name":"Venari","type":"Warframe","category":"Warframes","masterable":true},
      {"uniqueName":"/Lotus/Powersuits/Khora/Kavat/KhoraPrimeKavatPowerSuit","name":"Venari Prime","type":"Warframe","category":"Warframes","masterable":true},
      {"uniqueName":"/Lotus/Powersuits/Khora/Khora","name":"Khora","type":"Warframe","category":"Warframes","masterable":true},
      {"uniqueName":"/Lotus/Powersuits/Khora/KhoraPrime","name":"Khora Prime","type":"Warframe","category":"Warframes","masterable":true},
      {"uniqueName":"/Lotus/Types/Friendly/Pets/CatbrowPetPowerSuit","name":"Smeeta Kavat","type":"Kavat","category":"Companions","masterable":true},
      {"uniqueName":"/Lotus/Powersuits/Khora/Kavat/CompanionMod","name":"Venari Bodyguard","type":"Warframe Mod","category":"Mods","masterable":false}
    ]"#).unwrap();
    let venari = [
        "/Lotus/Powersuits/Khora/Kavat/KhoraKavatPowerSuit",
        "/Lotus/Powersuits/Khora/Kavat/KhoraPrimeKavatPowerSuit",
    ];
    for path in venari {
        let metadata = catalog.resolve(path).unwrap();
        assert_eq!(metadata.category(), None);
        assert!(!metadata.masterable());
        assert_eq!(
            catalog.checklist_classification(path),
            Some(ChecklistClassification::Excluded)
        );
        assert!(!catalog.classified_items().any(|(item, _)| item == path));
        assert!(
            !catalog
                .unowned_masterables([])
                .unwrap()
                .iter()
                .any(|row| row.item.id.as_str() == path)
        );
    }
    for path in [
        "/Lotus/Powersuits/Khora/Khora",
        "/Lotus/Powersuits/Khora/KhoraPrime",
        "/Lotus/Types/Friendly/Pets/CatbrowPetPowerSuit",
    ] {
        assert!(catalog.resolve(path).unwrap().masterable());
        assert!(catalog.classified_items().any(|(item, _)| item == path));
    }
    assert_eq!(
        catalog
            .resolve("/Lotus/Powersuits/Khora/Kavat/CompanionMod")
            .unwrap()
            .category(),
        Some(Category::Mod)
    );

    let mut empty = CatalogIndex::from_wfcd_json(b"[]").unwrap();
    empty.merge_public_exports(
        br#"{"ExportWarframes":[{"uniqueName":"/Lotus/Powersuits/Khora/Kavat/KhoraKavatPowerSuit","name":"Venari","productCategory":"Suits"},{"uniqueName":"/Lotus/Powersuits/Khora/Kavat/KhoraPrimeKavatPowerSuit","name":"Venari Prime","productCategory":"Suits"},{"uniqueName":"/Lotus/Powersuits/Khora/Khora","name":"Khora","productCategory":"Suits"}]}"#,
        br#"{"ExportWeapons":[{"uniqueName":"/Lotus/Weapons/Test","name":"Test","productCategory":"Melee"}]}"#,
        br#"{"ExportResources":[{"uniqueName":"/Lotus/Types/Items/Test","name":"Test"}]}"#,
    ).unwrap();
    assert!(
        !empty
            .classified_items()
            .any(|(path, _)| venari.contains(&path))
    );
    assert!(
        empty
            .resolve("/Lotus/Powersuits/Khora/Khora")
            .unwrap()
            .masterable()
    );

    for path in venari {
        assert_eq!(
            empty.checklist_classification(path),
            Some(ChecklistClassification::Excluded)
        );
    }
}

fn wfcd_fixture() -> Vec<u8> {
    br#"[
      {
        "uniqueName":"/Lotus/Weapons/Tenno/Bows/PrimeHuntingBow",
        "name":"Paris Prime","type":"Bow","category":"Primary","masterable":true,"imageName":"ParisPrime.png",
        "components":[
          {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/PrimeBowString","name":"String","tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"PrimeBowString.png"},
          {"uniqueName":"/Lotus/Types/Items/MiscItems/Ferrite","name":"Ferrite","tradable":false}
        ]
      },
      {
        "uniqueName":"/Lotus/Types/Recipes/Kubrow/Collars/PrimeKubrowCollarA","name":"Kavasa Prime Kubrow Collar","type":"Companion","category":"Companions","masterable":false,
        "components":[
          {"uniqueName":"/Lotus/Types/Recipes/Kubrow/Collars/PrimeKubrowCollarABlueprint","name":"Blueprint","tradable":true,"ducats":45,"primeSellingPrice":45},
          {"uniqueName":"/Lotus/Types/Recipes/Kubrow/Collars/PrimeKubrowCollarABandComponent","name":"Kavasa Prime Band","tradable":true,"ducats":45,"primeSellingPrice":45}
        ]
      },
      {"uniqueName":"/Lotus/Types/Items/MiscItems/ArgonCrystal","name":"Argon Crystal","type":"Resource","category":"Resources","masterable":false,"components":[]},
      {"uniqueName":"/Lotus/Types/Items/MiscItems/Alertium","name":"Nitain Extract","type":"Misc","category":"Misc","masterable":false,"imageName":"Alertium.png","components":[]},
      {"uniqueName":"/Lotus/Types/Friendly/Pets/CatbrowPetPowerSuit","name":"Smeeta Kavat","type":"Kavat","category":"Companions","masterable":true,"components":[]},
      {"uniqueName":"/Lotus/Types/Game/CatbrowPet/MirrorCatbrowPetPowerSuit","name":"Adarza Kavat","type":"Pets","category":"Pets","masterable":true,"components":[]},
      {"uniqueName":"/Lotus/Weapons/Tenno/Archwing/Primary/NokkoArchGun/NokkoArchGun","name":"Arbucep","type":"Arch-Gun","category":"Arch-Gun","masterable":true,"components":[]},
      {"uniqueName":"/Lotus/Weapons/Tenno/Archwing/Melee/ArchSwordHook/ArchHookSwordWeapon","name":"Agkuza","type":"Arch-Melee","category":"Arch-Melee","masterable":true,"components":[]},
      {"uniqueName":"/Lotus/Weapons/SolarisUnited/Secondary/SUModularSecondarySet1/Barrel/SUModularSecondaryBarrelAPart","name":"Catchmoon","type":"Kitgun Component","category":"Misc","masterable":true,"components":[]},
      {"uniqueName":"/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipOne","name":"Balla","type":"Zaw Component","category":"Melee","masterable":true,"components":[]},
      {"uniqueName":"/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardSolarisA/HoverboardSolarisADeck","name":"Bad Baby","type":"K-Drive Component","category":"Misc","masterable":true,"components":[]},
      {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Braton","name":"Braton","type":"Rifle","category":"Primary","masterable":true,"components":[]},
      {"uniqueName":"/Lotus/Weapons/Orokin/BallasSword/BallasSwordWeapon","name":"Paracesis","type":"Rifle","category":"Melee","masterable":true,"components":[]},
      {"uniqueName":"/Lotus/Weapons/Grineer/KuvaLich/LongGuns/KuvaChakkhurr","name":"Kuva Chakkhurr","type":"Rifle","category":"Primary","masterable":true,"components":[]},
      {"uniqueName":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod","name":"Serration","type":"Rifle Mod","category":"Mods","masterable":false,"components":[]},
      {"uniqueName":"/Lotus/Powersuits/Trinity/LinkAugmentCard","name":"Abating Link","type":"Warframe Mod","category":"Mods","masterable":false,"components":[]},
      {"uniqueName":"/Lotus/Types/Friendly/Pets/CatbrowPetPowerSuits/ChargeAugmentCard","name":"Charm","type":"Kavat Mod","category":"Mods","masterable":false,"components":[]},
      {"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Offensive/AmmoEfficiencyOnSliding","name":"Akimbo Slip Shot","type":"Secondary Arcane","category":"Arcanes","masterable":false,"components":[]}
    ]"#.to_vec()
}

#[test]
fn parses_canonical_items_and_prime_parent_components() {
    let catalog = CatalogIndex::from_wfcd_json(&wfcd_fixture()).unwrap();

    let prime = catalog
        .resolve("/Lotus/Types/Recipes/Weapons/WeaponParts/PrimeBowString")
        .unwrap();
    assert_eq!(prime.name(), "Paris Prime String");
    assert_eq!(prime.category(), Some(Category::PrimePart));
    assert!(!prime.masterable());
    assert_eq!(prime.image_name(), Some("PrimeBowString.png"));
    assert_eq!(prime.ducats(), 15);
    assert!(
        catalog
            .reward_entries()
            .iter()
            .any(|entry| entry.name == "Paris Prime String" && entry.ducats == 15)
    );

    let parent = catalog
        .resolve("/Lotus/Weapons/Tenno/Bows/PrimeHuntingBow")
        .unwrap();
    assert_eq!(parent.image_name(), Some("ParisPrime.png"));

    let qualified = catalog
        .resolve("/Lotus/Types/Recipes/Kubrow/Collars/PrimeKubrowCollarABandComponent")
        .unwrap();
    assert_eq!(qualified.name(), "Kavasa Prime Band");
    let generic = catalog
        .resolve("/Lotus/Types/Recipes/Kubrow/Collars/PrimeKubrowCollarABlueprint")
        .unwrap();
    assert_eq!(generic.name(), "Kavasa Prime Kubrow Collar Blueprint");

    let resource = catalog
        .resolve("/Lotus/Types/Items/MiscItems/ArgonCrystal")
        .unwrap();
    assert_eq!(resource.name(), "Argon Crystal");
    assert_eq!(resource.category(), Some(Category::Resource));

    let alertium = catalog
        .resolve("/Lotus/Types/Items/MiscItems/Alertium")
        .unwrap();
    assert_eq!(alertium.name(), "Nitain Extract");
    assert_eq!(alertium.category(), None);
    assert_eq!(alertium.image_name(), Some("Alertium.png"));

    let companion = catalog
        .resolve("/Lotus/Types/Friendly/Pets/CatbrowPetPowerSuit")
        .unwrap();
    assert_eq!(companion.name(), "Smeeta Kavat");
    assert_eq!(companion.category(), Some(Category::Companion));
    assert_eq!(companion.max_rank(), 30);

    for path in [
        "/Lotus/Types/Game/CatbrowPet/MirrorCatbrowPetPowerSuit",
        "/Lotus/Types/Friendly/Pets/CatbrowPetPowerSuit",
    ] {
        assert_eq!(
            catalog.resolve(path).unwrap().category(),
            Some(Category::Companion)
        );
    }
    for path in [
        "/Lotus/Weapons/Tenno/Archwing/Primary/NokkoArchGun/NokkoArchGun",
        "/Lotus/Weapons/Tenno/Archwing/Melee/ArchSwordHook/ArchHookSwordWeapon",
        "/Lotus/Weapons/SolarisUnited/Secondary/SUModularSecondarySet1/Barrel/SUModularSecondaryBarrelAPart",
        "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipOne",
    ] {
        let metadata = catalog.resolve(path).unwrap();
        assert_eq!(metadata.category(), Some(Category::Weapon));
        assert!(metadata.masterable());
    }
    let kdrive = catalog
        .resolve("/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardSolarisA/HoverboardSolarisADeck")
        .unwrap();
    assert_eq!(kdrive.category(), Some(Category::Vehicle));
    assert!(kdrive.masterable());

    // Mod classification must precede Warframe and pet path checks.
    for path in [
        "/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod",
        "/Lotus/Powersuits/Trinity/LinkAugmentCard",
        "/Lotus/Types/Friendly/Pets/CatbrowPetPowerSuits/ChargeAugmentCard",
    ] {
        let metadata = catalog.resolve(path).unwrap();
        assert_eq!(metadata.category(), Some(Category::Mod), "{path}");
        assert!(!metadata.masterable(), "{path}");
    }
    assert_eq!(
        catalog
            .resolve("/Lotus/Upgrades/CosmeticEnhancers/Offensive/AmmoEfficiencyOnSliding")
            .unwrap()
            .category(),
        Some(Category::Arcane)
    );

    assert_eq!(
        catalog
            .resolve("/Lotus/Weapons/Tenno/Rifle/Braton")
            .unwrap()
            .max_rank(),
        30
    );
    for path in [
        "/Lotus/Weapons/Orokin/BallasSword/BallasSwordWeapon",
        "/Lotus/Weapons/Grineer/KuvaLich/LongGuns/KuvaChakkhurr",
    ] {
        assert_eq!(catalog.resolve(path).unwrap().max_rank(), 40);
    }
}

#[test]
fn catalog_decoder_classifies_sold_xp_items_and_uses_catalog_rank() {
    let catalog = CatalogIndex::from_wfcd_json(&wfcd_fixture()).unwrap();
    let payload = br#"{
      "LastInventorySync":{"$date":{"$numberLong":"1753392000000"}},
      "Suits":[],"LongGuns":[],"Pistols":[],"Melee":[],"Sentinels":[],
      "MiscItems":[{"ItemType":"/Lotus/Types/Recipes/Weapons/WeaponParts/PrimeBowString","ItemCount":1}],
      "Recipes":[],"PendingRecipes":[],"SpaceSuits":[],"SpaceMelee":[],"SpaceGuns":[],
      "SentinelWeapons":[],"KubrowPets":[],"OperatorAmps":[],"MechSuits":[],
      "XPInfo":[
        {"ItemType":"/Lotus/Types/Friendly/Pets/CatbrowPetPowerSuit","XP":900000},
        {"ItemType":"/Lotus/Weapons/Orokin/BallasSword/BallasSwordWeapon","XP":799999},
        {"ItemType":"/Lotus/Unknown/SoldItem","XP":999999999}
      ]
    }"#;
    let snapshot = InventoryJsonDecoder::with_catalog(&catalog)
        .decode(payload)
        .unwrap();
    let by_id = |id: &str| {
        snapshot
            .entries()
            .iter()
            .find(|entry| entry.item.id.as_str() == id)
            .unwrap()
    };

    let catbrow = by_id("/Lotus/Types/Friendly/Pets/CatbrowPetPowerSuit");
    assert_eq!(catbrow.item.name, "Smeeta Kavat");
    assert_eq!(catbrow.item.category, Category::Companion);
    assert!(catbrow.mastered);

    let paracesis = by_id("/Lotus/Weapons/Orokin/BallasSword/BallasSwordWeapon");
    assert_eq!(paracesis.item.name, "Paracesis");
    assert!(!paracesis.mastered);

    let unknown = by_id("/Lotus/Unknown/SoldItem");
    assert!(!unknown.mastered);

    let prime = by_id("/Lotus/Types/Recipes/Weapons/WeaponParts/PrimeBowString");
    assert_eq!(prime.item.name, "Paris Prime String");
    assert_eq!(prime.item.category, Category::PrimePart);
}

#[test]
fn unclassified_catalog_items_keep_artwork_and_the_inventory_section_category() {
    let catalog = CatalogIndex::from_wfcd_json(&wfcd_fixture()).unwrap();
    let payload = br#"{
      "LastInventorySync":{"$date":{"$numberLong":"1753392000000"}},
      "Suits":[],"LongGuns":[],"Pistols":[],"Melee":[],"Sentinels":[],
      "MiscItems":[{"ItemType":"/Lotus/Types/Items/MiscItems/Alertium","ItemCount":3}],
      "Recipes":[],"PendingRecipes":[],"SpaceSuits":[],"SpaceMelee":[],"SpaceGuns":[],
      "SentinelWeapons":[],"KubrowPets":[],"OperatorAmps":[],"MechSuits":[],"XPInfo":[]
    }"#;
    let snapshot = InventoryJsonDecoder::with_catalog(&catalog)
        .decode(payload)
        .unwrap();
    let alertium = &snapshot.entries()[0];
    assert_eq!(alertium.item.name, "Nitain Extract");
    assert_eq!(alertium.item.category, Category::Resource);
    assert_eq!(alertium.item.image_name.as_deref(), Some("Alertium.png"));
}

#[test]
fn non_inventory_records_do_not_invalidate_the_aggregate_catalog() {
    let catalog = CatalogIndex::from_wfcd_json(
        br#"[
          {"uniqueName":"SolNode203","name":"Abaddon","type":"Node","category":"Missions"},
          {"uniqueName":"/Lotus/Types/Items/MiscItems/Alertium","name":"Nitain Extract","type":"Misc","category":"Misc","imageName":"Alertium.png"}
        ]"#,
    )
    .unwrap();

    assert!(catalog.resolve("SolNode203").is_none());
    assert_eq!(
        catalog
            .resolve("/Lotus/Types/Items/MiscItems/Alertium")
            .unwrap()
            .image_name(),
        Some("Alertium.png")
    );
}

#[test]
fn unsafe_artwork_names_are_omitted_without_discarding_the_catalog() {
    let catalog = CatalogIndex::from_wfcd_json(
        br#"[{"uniqueName":"/Lotus/Types/Items/MiscItems/Retreat","name":"Retreat","type":"Misc","category":"Misc","imageName":"NewLokaAmaryn'sRetreat.png"}]"#,
    )
    .unwrap();

    assert_eq!(
        catalog
            .resolve("/Lotus/Types/Items/MiscItems/Retreat")
            .unwrap()
            .image_name(),
        None
    );
}

#[test]
fn prime_helmet_recipes_resolve_as_neuroptics_blueprints_with_prices() {
    const RECIPE: &str = "/Lotus/Types/Recipes/WarframeRecipes/XakuPrimeHelmetBlueprint";
    let catalog = CatalogIndex::from_wfcd_json(
        br#"[{
          "uniqueName":"/Lotus/Powersuits/BrokenFrame/XakuPrime","name":"Xaku Prime",
          "type":"Warframe","category":"Warframes","masterable":true,
          "components":[{
            "uniqueName":"/Lotus/Types/Recipes/WarframeRecipes/XakuPrimeHelmetComponent",
            "name":"Neuroptics","tradable":true,"ducats":15,"primeSellingPrice":15,
            "imageName":"GenericWarframePrimeHelmet.png"
          }]
        }]"#,
    )
    .unwrap();
    let payload = format!(
        r#"{{
          "LastInventorySync":1,
          "Suits":[],"LongGuns":[],"Pistols":[],"Melee":[],"Sentinels":[],"MiscItems":[],
          "Recipes":[{{"ItemType":"{RECIPE}","ItemCount":2}}],"PendingRecipes":[],
          "SpaceSuits":[],"SpaceMelee":[],"SpaceGuns":[],"SentinelWeapons":[],
          "KubrowPets":[],"OperatorAmps":[],"MechSuits":[],"XPInfo":[]
        }}"#
    );
    let snapshot = InventoryJsonDecoder::with_catalog(&catalog)
        .decode(payload.as_bytes())
        .unwrap();
    let neuroptics = &snapshot.entries()[0];

    assert_eq!(neuroptics.item.name, "Xaku Prime Neuroptics Blueprint");
    assert_eq!(neuroptics.item.category, Category::PrimePart);
    assert_eq!(
        neuroptics.item.image_name.as_deref(),
        Some("GenericWarframePrimeHelmet.png")
    );
    assert_eq!(catalog.ducat_table().get(RECIPE), Some(15));

    let prices = PriceTable::from_dump_json(
        br#"{"Xaku Prime Neuroptics Blueprint":[{"order_type":"sell","median":12.0,"volume":8}]}"#,
        "2026-09-05",
    )
    .unwrap();
    assert_eq!(prices.price_for(&neuroptics.item.name), Some(12));

    let component = catalog
        .resolve("/Lotus/Types/Recipes/WarframeRecipes/XakuPrimeHelmetComponent")
        .unwrap();
    assert_eq!(component.name(), "Xaku Prime Neuroptics");
    assert_eq!(component.category(), Some(Category::PrimePart));
}

#[test]
fn prime_warframe_component_records_resolve_inventory_blueprint_paths() {
    let catalog = CatalogIndex::from_wfcd_json(
        br#"[{
          "uniqueName":"/Lotus/Powersuits/Lavos/LavosPrime","name":"Lavos Prime",
          "type":"Warframe","category":"Warframes","masterable":true,
          "components":[
            {"uniqueName":"/Lotus/Types/Recipes/Warframes/LavosPrimeChassisComponent","name":"Chassis","tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"LavosPrimeChassis.png"},
            {"uniqueName":"/Lotus/Types/Recipes/Warframes/LavosPrimeSystemsComponent","name":"Systems","tradable":true,"ducats":45,"primeSellingPrice":45,"imageName":"LavosPrimeSystems.png"}
          ]
        }]"#,
    )
    .unwrap();

    for (path, name, ducats, image) in [
        (
            "/Lotus/Types/Recipes/Warframes/LavosPrimeChassisBlueprint",
            "Lavos Prime Chassis Blueprint",
            15,
            "LavosPrimeChassis.png",
        ),
        (
            "/Lotus/Types/Recipes/Warframes/LavosPrimeSystemsBlueprint",
            "Lavos Prime Systems Blueprint",
            45,
            "LavosPrimeSystems.png",
        ),
    ] {
        let recipe = catalog.resolve(path).expect("inventory recipe alias");
        assert_eq!(recipe.name(), name);
        assert_eq!(recipe.category(), Some(Category::PrimePart));
        assert_eq!(recipe.ducats(), ducats);
        assert_eq!(recipe.image_name(), Some(image));
    }
}

#[test]
fn warframe_part_blueprints_find_their_ducat_value() {
    let catalog = CatalogIndex::from_wfcd_json(
        br#"[{
          "uniqueName":"/Lotus/Powersuits/Lavos/LavosPrime","name":"Lavos Prime",
          "type":"Warframe","category":"Warframes","masterable":true,
          "components":[
            {"uniqueName":"/Lotus/Types/Recipes/Warframes/LavosPrimeChassisBlueprint","name":"Chassis","tradable":true,"ducats":15,"primeSellingPrice":15},
            {"uniqueName":"/Lotus/Types/Recipes/Warframes/LavosPrimeBlueprint","name":"Blueprint","tradable":true,"ducats":45,"primeSellingPrice":45}
          ]
        }]"#,
    )
    .unwrap();
    let entries = catalog.reward_entries();
    let ducats = |reward: &str| {
        entries
            .iter()
            .find(|entry| reward_name_matches(&entry.name, reward))
            .map(|entry| entry.ducats)
    };

    assert_eq!(ducats("Lavos Prime Chassis Blueprint"), Some(15));
    // Exact blueprint matches must precede suffix trimming.
    assert_eq!(ducats("Lavos Prime Blueprint"), Some(45));
    assert_eq!(ducats("Ayatan Amber Star"), None);
}

#[test]
fn a_stacked_reward_matches_the_item_it_stacks() {
    assert!(reward_name_matches("Forma Blueprint", "2X Forma Blueprint"));
    // Strip only a numeric stack prefix, not names ending in X.
    assert!(!reward_name_matches("Forma Blueprint", "X Forma Blueprint"));
}

#[test]
fn a_prime_frames_components_are_named_by_their_blueprint() {
    let catalog = CatalogIndex::from_wfcd_json(
        br#"[{
          "uniqueName":"/Lotus/Powersuits/Lavos/LavosPrime","name":"Lavos Prime",
          "type":"Warframe","category":"Warframes","masterable":true,
          "components":[
            {"uniqueName":"/Lotus/Types/Recipes/Warframes/LavosPrimeChassisBlueprint","name":"Chassis","tradable":true,"ducats":15,"primeSellingPrice":15},
            {"uniqueName":"/Lotus/Types/Recipes/Warframes/LavosPrimeNeuropticsBlueprint","name":"Neuroptics","tradable":true,"ducats":15,"primeSellingPrice":15},
            {"uniqueName":"/Lotus/Types/Recipes/Warframes/LavosPrimeBlueprint","name":"Blueprint","tradable":true,"ducats":45,"primeSellingPrice":45}
          ]
        }]"#,
    )
    .unwrap();
    let names: Vec<_> = catalog
        .reward_entries()
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert!(names.contains(&"Lavos Prime Chassis Blueprint".to_owned()));
    assert!(names.contains(&"Lavos Prime Neuroptics Blueprint".to_owned()));
    // Preserve the blueprint suffix when canonicalizing frame parts.
    assert!(names.contains(&"Lavos Prime Blueprint".to_owned()));
    assert!(!names.iter().any(|name| name == "Lavos Prime Chassis"));
}

#[test]
fn an_archwings_wings_are_named_by_their_blueprint() {
    const WINGS_BP: &str =
        "/Lotus/Types/Recipes/ArchwingRecipes/PrimeArchwing/PrimeArchwingWingsBlueprint";
    let catalog = CatalogIndex::from_wfcd_json(
        br#"[{
          "uniqueName":"/Lotus/Powersuits/Archwing/PrimeJetPack/PrimeJetPack","name":"Odonata Prime",
          "type":"Archwing","category":"Archwing","masterable":true,
          "components":[
            {"uniqueName":"/Lotus/Types/Recipes/ArchwingRecipes/PrimeArchwing/PrimeArchwingBlueprint","name":"Blueprint","itemCount":1,"tradable":true,"ducats":45,"primeSellingPrice":45,"imageName":"blueprint.png"},
            {"uniqueName":"/Lotus/Types/Recipes/ArchwingRecipes/PrimeArchwing/PrimeArchwingChassisComponent","name":"Harness","itemCount":1,"tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"GenericArchwingHarnessPrime.png"},
            {"uniqueName":"/Lotus/Types/Recipes/ArchwingRecipes/PrimeArchwing/PrimeArchwingSystemsComponent","name":"Systems","itemCount":1,"tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"GenericArchwingSystemsPrime.png"},
            {"uniqueName":"/Lotus/Types/Recipes/ArchwingRecipes/PrimeArchwing/PrimeArchwingWingsComponent","name":"Wings","itemCount":1,"tradable":true,"ducats":65,"primeSellingPrice":65,"imageName":"GenericArchwingWingsPrime.png"}
          ]
        }]"#,
    )
    .unwrap();
    let names: Vec<_> = catalog
        .reward_entries()
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert!(names.contains(&"Odonata Prime Wings Blueprint".to_owned()));
    assert_eq!(
        catalog.part_path_for_reward("Odonata Prime Wings Blueprint"),
        Some(WINGS_BP)
    );
}

#[test]
fn builds_a_ducat_table_keyed_by_catalog_path() {
    let catalog = CatalogIndex::from_wfcd_json(&wfcd_fixture()).unwrap();
    let table = catalog.ducat_table();

    assert_eq!(
        table.get("/Lotus/Types/Recipes/Weapons/WeaponParts/PrimeBowString"),
        Some(15)
    );
    assert_eq!(
        table.get("/Lotus/Types/Recipes/Kubrow/Collars/PrimeKubrowCollarABlueprint"),
        Some(45)
    );
    assert_eq!(
        table.get("/Lotus/Weapons/Tenno/Bows/PrimeHuntingBow"),
        None,
        "the parent bow is not a ducat holding"
    );
    assert_eq!(
        table.get("/Lotus/Weapons/Tenno/Rifle/Braton"),
        None,
        "plain equipment never was"
    );
    assert_eq!(table.get("/Lotus/Nothing/At/All"), None);
}

#[test]
fn a_zero_ducat_entry_is_absent_from_the_table() {
    let catalog = CatalogIndex::from_wfcd_json(
        br#"[{"uniqueName":"/Lotus/Types/Items/MiscItems/FormaBlueprint","name":"Forma Blueprint","type":"Blueprint","category":"Misc","components":[]}]"#,
    )
    .unwrap();

    assert_eq!(
        catalog
            .ducat_table()
            .get("/Lotus/Types/Items/MiscItems/FormaBlueprint"),
        None
    );
}

#[test]
fn archon_shards_lose_the_icon_tag_and_keep_the_crystal_in_view() {
    let catalog = CatalogIndex::from_wfcd_json(
        br#"[
          {"uniqueName":"/Lotus/Types/Gameplay/NarmerSorties/ArchonCrystalAmar","name":"<Shard_red_simple> Crimson Archon Shard","type":"Misc","category":"Misc","imageName":"ArchonShardAmar.png"},
          {"uniqueName":"/Lotus/Types/Gameplay/NarmerSorties/ArchonCrystalAmarMythic","name":"<Shard_red_simple> Tauforged Crimson Archon Shard","type":"Misc","category":"Misc","imageName":"ArchonShardAmarMythicGlow.png"},
          {"uniqueName":"/Lotus/Types/Gameplay/NarmerSorties/ArchonCrystalGreenMythic","name":"<Shard_green_simple> Tauforged Emerald Archon Shard","type":"Misc","category":"Misc","imageName":"ArchonShardMythicGreenGlow.png"}
        ]"#,
    )
    .unwrap();

    let plain = catalog
        .resolve("/Lotus/Types/Gameplay/NarmerSorties/ArchonCrystalAmar")
        .unwrap();
    assert_eq!(plain.name(), "Crimson Archon Shard");
    assert_eq!(plain.image_name(), Some("ArchonShardAmar.png"));

    let tauforged = catalog
        .resolve("/Lotus/Types/Gameplay/NarmerSorties/ArchonCrystalAmarMythic")
        .unwrap();
    assert_eq!(tauforged.name(), "Tauforged Crimson Archon Shard");
    assert_eq!(tauforged.image_name(), Some("ArchonShardAmar.png"));

    assert_eq!(
        catalog
            .resolve("/Lotus/Types/Gameplay/NarmerSorties/ArchonCrystalGreenMythic")
            .unwrap()
            .image_name(),
        Some("ArchonShardGreen.png")
    );
}

#[test]
fn a_recipe_keeps_per_build_counts_in_canonical_order() {
    let catalog = catalog();
    let recipe = catalog.recipe(GUANDAO).expect("Guandao Prime has a recipe");
    let slots: Vec<_> = recipe
        .components
        .iter()
        .map(|c| (c.name.as_str(), c.per_build, c.kind))
        .collect();
    assert_eq!(
        slots,
        vec![
            ("Blueprint", 1, ComponentKind::Blueprint),
            ("Blade", 2, ComponentKind::Part),
            ("Handle", 1, ComponentKind::Part),
        ],
        "resources are not slots, and the blueprint always leads"
    );
    assert_eq!(recipe.parent_name, "Guandao Prime");
}

#[test]
fn a_warframe_part_resolves_from_its_component_and_its_blueprint() {
    let catalog = catalog();
    let (recipe, chassis) = catalog.part_parent(REVENANT_CHASSIS).expect("component");
    assert_eq!(
        (recipe.parent.as_str(), chassis.name.as_str()),
        (REVENANT, "Chassis")
    );
    let (same, slot) = catalog
        .part_parent(REVENANT_CHASSIS_BP)
        .expect("blueprint sibling");
    assert_eq!(
        (same.parent.as_str(), slot.path.as_str()),
        (REVENANT, REVENANT_CHASSIS)
    );
    let order: Vec<_> = recipe.components.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(order, vec!["Blueprint", "Neuroptics", "Chassis", "Systems"]);
}

#[test]
fn a_duplicated_ingredient_sums_into_one_slot_and_indexes_its_consumer() {
    let catalog = catalog();
    let recipe = catalog
        .recipe(AKBRONCO)
        .expect("Akbronco Prime has a recipe");
    let slots: Vec<_> = recipe
        .components
        .iter()
        .map(|c| (c.name.as_str(), c.per_build, c.kind))
        .collect();
    assert_eq!(
        slots,
        vec![
            ("Blueprint", 1, ComponentKind::Blueprint),
            ("Link", 1, ComponentKind::Part),
            ("Bronco Prime", 2, ComponentKind::Ingredient),
        ],
        "ingredients come last"
    );
    assert_eq!(catalog.consumers_of(BRONCO), &[(AKBRONCO.to_owned(), 2)]);
    assert!(catalog.consumers_of(AKBRONCO).is_empty());
}

#[test]
fn resources_and_non_prime_items_have_no_recipe_relation() {
    let catalog = catalog();
    assert!(catalog.part_parent(OROKIN_CELL).is_none());
    assert!(catalog.part_parent(FORMA_BP).is_none());
    assert!(
        catalog.part_parent(BRONCO).is_none(),
        "an ingredient is not a part of its consumer"
    );
}

#[test]
fn reward_names_resolve_to_parts_with_a_recipe_relation() {
    let catalog = catalog();
    assert_eq!(
        catalog.part_path_for_reward("Guandao Prime Blade"),
        Some(GUANDAO_BLADE)
    );
    let chassis = catalog
        .part_path_for_reward("Revenant Prime Chassis Blueprint")
        .expect("the relic names the blueprint");
    assert_eq!(
        catalog.part_parent(chassis).map(|(r, _)| r.parent.as_str()),
        Some(REVENANT)
    );
    assert_eq!(catalog.part_path_for_reward("Forma Blueprint"), None);
    assert_eq!(catalog.part_path_for_reward("Not An Item"), None);
}

#[test]
fn unowned_masterables_are_the_equipment_the_account_has_never_ranked() {
    let catalog = CatalogIndex::from_wfcd_json(&wfcd_fixture()).unwrap();

    let padding = catalog
        .unowned_masterables(["/Lotus/Weapons/Tenno/Rifle/Braton"])
        .unwrap();

    let names: Vec<&str> = padding
        .iter()
        .map(|entry| entry.item.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "Smeeta Kavat",
            "Adarza Kavat",
            "Bad Baby",
            "Kuva Chakkhurr",
            "Paracesis",
            "Balla",
            "Catchmoon",
            "Agkuza",
            "Arbucep",
            "Paris Prime",
        ],
        "every masterable item but the held Braton, in catalog-path order; mods, arcanes, \
         resources and the unmasterable Kavasa collar are not equipment to master"
    );
    for entry in &padding {
        assert_eq!(entry.quantity, 0, "{} is not owned", entry.item.name);
        assert!(!entry.mastered, "{} has never been ranked", entry.item.name);
        assert_eq!(entry.rank, None, "equipment carries no fusion rank");
    }

    let by_name = |name: &str| {
        padding
            .iter()
            .find(|entry| entry.item.name == name)
            .unwrap_or_else(|| panic!("{name} is padded in"))
    };
    assert_eq!(by_name("Smeeta Kavat").item.category, Category::Companion);
    assert_eq!(by_name("Bad Baby").item.category, Category::Vehicle);
    assert_eq!(by_name("Balla").item.category, Category::Weapon);
    assert_eq!(
        by_name("Paris Prime").item.id.as_str(),
        "/Lotus/Weapons/Tenno/Bows/PrimeHuntingBow",
        "the entry's id is the catalog path, which is what the inventory decoder uses too"
    );
    assert_eq!(
        by_name("Paris Prime").item.image_name.as_deref(),
        Some("ParisPrime.png"),
        "artwork travels with the entry the same way enrichment carries it"
    );
}

#[test]
fn everything_held_or_unmasterable_leaves_nothing_to_pad() {
    let catalog = CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Braton","name":"Braton","type":"Rifle","category":"Primary","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Sentients/OperatorAmplifiers/SentTrainingAmplifier/SentAmpTrainingWeapon","name":"Mote Amp","type":"Amp","category":"Misc","masterable":true},
      {"uniqueName":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod","name":"Serration","type":"Rifle Mod","category":"Mods","masterable":false}
    ]"#).unwrap();

    let padding = catalog
        .unowned_masterables(["/Lotus/Weapons/Tenno/Rifle/Braton"])
        .unwrap();

    assert!(
        padding.is_empty(),
        "Braton is held, Serration earns no mastery, and the Amp is not equipment the index \
         can classify: {padding:?}"
    );
}

#[test]
fn helminth_system_record_is_not_equipment_but_lookup_and_real_items_remain() {
    let system = "/Lotus/Powersuits/PowersuitAbilities/Helminth";
    let charger = "/Lotus/Types/Friendly/Pets/HelminthCharger";
    let frame = "/Lotus/Powersuits/Excalibur/Excalibur";
    let catalog = CatalogIndex::from_wfcd_json(br#"[
        {"uniqueName":"/Lotus/Powersuits/PowersuitAbilities/Helminth","name":"Helminth","type":"Warframe","category":"Warframes","masterable":true},
        {"uniqueName":"/Lotus/Types/Friendly/Pets/HelminthCharger","name":"Helminth Charger","type":"Kubrow","category":"Companions","masterable":true},
        {"uniqueName":"/Lotus/Powersuits/Excalibur/Excalibur","name":"Excalibur","type":"Warframe","category":"Warframes","masterable":true}
    ]"#).unwrap();
    let metadata = catalog
        .resolve(system)
        .expect("system metadata remains searchable");
    assert_eq!(metadata.category(), None);
    assert!(!metadata.masterable());
    assert!(!catalog.classified_items().any(|(path, _)| path == system));
    assert!(catalog.items().any(|(path, _)| path == system));
    for path in [charger, frame] {
        let metadata = catalog.resolve(path).unwrap();
        assert!(metadata.category().is_some());
        assert!(metadata.masterable());
        assert!(catalog.classified_items().any(|(item, _)| item == path));
    }
}

#[test]
fn invalid_ordinary_helper_components_do_not_reject_the_shared_catalogue() {
    const FRAME: &str = "/Lotus/Powersuits/Test/Test";
    const BP: &str = "/Lotus/Types/Recipes/WarframeRecipes/TestBlueprint";
    const PART: &str = "/Lotus/Types/Recipes/WarframeRecipes/TestChassisComponent";
    for invalid in [String::new(), "x".repeat(257)] {
        let data = serde_json::json!([{"uniqueName":FRAME,"name":"Test","type":"Warframe",
            "category":"Warframes","masterable":true,"components":[
                {"uniqueName":BP,"name":"Blueprint"}, {"uniqueName":PART,"name":invalid}
            ]},
            {"uniqueName":"/Lotus/Weapons/Other","name":"Other","type":"Rifle","category":"Primary","masterable":true}
        ]);
        let catalog = CatalogIndex::from_wfcd_json(data.to_string().as_bytes()).unwrap();
        assert!(catalog.resolve(FRAME).unwrap().masterable());
        assert!(
            catalog
                .resolve("/Lotus/Weapons/Other")
                .unwrap()
                .masterable()
        );
        assert!(
            catalog.helper_recipe(FRAME).is_none(),
            "the partial projection is withdrawn"
        );
    }
    let data = serde_json::json!([{"uniqueName":FRAME,"name":"Test","type":"Warframe",
    "category":"Warframes","masterable":true,"components":[
        {"uniqueName":BP,"name":"Blueprint","imageName":"../unsafe.png"}
    ]}]);
    let catalog = CatalogIndex::from_wfcd_json(data.to_string().as_bytes()).unwrap();
    assert_eq!(
        catalog.helper_recipe(FRAME).unwrap().components[0].image_name,
        None
    );
}

#[test]
fn primary_weapon_subtype_is_explicit_and_conflicts_remain_unknown() {
    use warframe_acquisition::{CatalogIndex, PrimaryWeaponSubtype};
    let index = CatalogIndex::from_wfcd_json(
        br#"[
        {"uniqueName":"/Lotus/Weapons/Test/rifle","name":"Rifle","type":"Rifle","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/Test/shotgun","name":"Shotgun","type":"Shotgun","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/ClanTech/Bio/BioWeapon","name":"Torid","type":"Launcher","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/Test/snipetron","name":"Snipetron","type":"Sniper","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/Test/unrecognized","name":"Unrecognized","type":"Unknown Weapon","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/Test/notprimary","name":"Not Primary","type":"Launcher","category":"Secondary"},
        {"uniqueName":"/Lotus/Weapons/Test/bow","name":"Bow","type":"Bow","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/Test/old","name":"Old","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/Test/conflict","name":"Conflict","type":"Rifle","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/Test/conflict","name":"Conflict","type":"Shotgun","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/Test/conflict","name":"Conflict","type":"Rifle","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/Test/launcher-conflict","name":"Conflict Launcher","type":"Launcher","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/Test/launcher-conflict","name":"Conflict Launcher","type":"Shotgun","category":"Primary"}
    ]"#,
    )
    .unwrap();
    assert_eq!(
        index.primary_weapon_subtype("/Lotus/Weapons/Test/rifle"),
        Some(PrimaryWeaponSubtype::Rifle)
    );
    assert_eq!(
        index.primary_weapon_subtype("/Lotus/Weapons/Test/shotgun"),
        Some(PrimaryWeaponSubtype::Shotgun)
    );
    assert_eq!(
        index.primary_weapon_subtype("/Lotus/Weapons/Test/bow"),
        Some(PrimaryWeaponSubtype::Bow)
    );
    for path in [
        "/Lotus/Weapons/ClanTech/Bio/BioWeapon",
        "/Lotus/Weapons/Test/snipetron",
    ] {
        assert_eq!(
            index.primary_weapon_subtype(path),
            Some(PrimaryWeaponSubtype::Rifle)
        );
    }
    for path in [
        "/Lotus/Weapons/Test/unrecognized",
        "/Lotus/Weapons/Test/notprimary",
        "/Lotus/Weapons/Test/launcher-conflict",
    ] {
        assert_eq!(index.primary_weapon_subtype(path), None);
    }
    assert_eq!(
        index.primary_weapon_subtype("/Lotus/Weapons/Test/old"),
        None
    );
    assert_eq!(
        index.primary_weapon_subtype("/Lotus/Weapons/Test/conflict"),
        None
    );
}

#[test]
fn collection_equipment_groups_follow_slots_and_keep_conflicts_unclassified() {
    use warframe_acquisition::EquipmentGroup as G;

    let catalog = CatalogIndex::from_wfcd_json(br#"[
        {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Braton","name":"Braton","type":"Rifle","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/Tenno/Pistol/Lato","name":"Lato","type":"Pistol","category":"Secondary"},
        {"uniqueName":"/Lotus/Weapons/Orokin/BallasSword","name":"Paracesis","type":"Rifle","category":"Melee"},
        {"uniqueName":"/Lotus/Powersuits/Archwing/PrimeJetPack/PrimeJetPack","name":"Odonata Prime","type":"Archwing","category":"Archwing"},
        {"uniqueName":"/Lotus/Weapons/Tenno/Archwing/Primary/Agun","name":"Arbucep","type":"Arch-Gun","category":"Arch-Gun"},
        {"uniqueName":"/Lotus/Weapons/Tenno/Archwing/Melee/Asword","name":"Agkuza","type":"Arch-Melee","category":"Arch-Melee"},
        {"uniqueName":"/Lotus/Types/Sentinels/SentinelWeapons/BurstLaser","name":"Burst Laser","type":"Companion Weapon","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/Operator/Secondary/Sirocco","name":"Sirocco","type":"Pistol","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/SolarisUnited/Secondary/Barrel","name":"Catchmoon","type":"Kitgun Component","category":"Misc"},
        {"uniqueName":"/Lotus/Powersuits/EntratiMech/Mech","name":"Voidrig","type":"Necramech","category":"Necramech"},
        {"uniqueName":"/Lotus/Weapons/Tenno/Conflict","name":"Conflict","type":"Rifle","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/Tenno/Conflict","name":"Conflict","type":"Rifle","category":"Secondary"},
        {"uniqueName":"/Lotus/Weapons/Tenno/Conflict","name":"Conflict","type":"Rifle","category":"Primary"}
    ]"#).unwrap();

    for (path, expected) in [
        ("/Lotus/Weapons/Tenno/Rifle/Braton", G::Primary),
        ("/Lotus/Weapons/Tenno/Pistol/Lato", G::Secondary),
        ("/Lotus/Weapons/Orokin/BallasSword", G::Melee),
        (
            "/Lotus/Powersuits/Archwing/PrimeJetPack/PrimeJetPack",
            G::Archwing,
        ),
        ("/Lotus/Weapons/Tenno/Archwing/Primary/Agun", G::Archwing),
        ("/Lotus/Weapons/Tenno/Archwing/Melee/Asword", G::Archwing),
        (
            "/Lotus/Types/Sentinels/SentinelWeapons/BurstLaser",
            G::OtherWeapon,
        ),
        ("/Lotus/Weapons/Operator/Secondary/Sirocco", G::OtherWeapon),
        (
            "/Lotus/Weapons/SolarisUnited/Secondary/Barrel",
            G::OtherWeapon,
        ),
    ] {
        assert_eq!(catalog.equipment_group(path), Some(expected), "{path}");
    }
    assert_eq!(
        catalog.equipment_group("/Lotus/Powersuits/EntratiMech/Mech"),
        None
    );
    assert_eq!(
        catalog.equipment_group("/Lotus/Weapons/Tenno/Conflict"),
        None
    );
    assert!(catalog.resolve("/Lotus/Weapons/Tenno/Conflict").is_some());
}

#[test]
fn ordinary_weapon_helper_recipe_indexes_tradable_parts_and_unambiguous_market_names() {
    use warframe_acquisition::{ComponentKind, InventoryWeaponPartSection};

    const WEAPON: &str = "/Lotus/Weapons/Tenno/Rifle/VandalSniperRifle";
    const BLUEPRINT: &str = "/Lotus/Types/Recipes/Weapons/SnipetronVandalBlueprint";
    const BARREL: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/SnipetronVandalBarrel";
    const RECEIVER: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/SnipetronVandalReceiver";
    const STOCK: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/SnipetronVandalStock";
    let json = br#"[
      {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/VandalSniperRifle","name":"Snipetron Vandal","type":"Sniper","category":"Primary","masterable":true,"components":[
        {"uniqueName":"/Lotus/Types/Recipes/Weapons/SnipetronVandalBlueprint","name":"Blueprint","tradable":true},
        {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/SnipetronVandalBarrel","name":"Barrel","tradable":true},
        {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/SnipetronVandalReceiver","name":"Receiver","tradable":true},
        {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/SnipetronVandalStock","name":"Stock","tradable":true}
      ]}
    ]"#;
    let catalog = CatalogIndex::from_wfcd_json(json).unwrap();
    let recipe = catalog.helper_recipe(WEAPON).unwrap();
    assert_eq!(recipe.components.len(), 4);
    for (path, name, section, kind) in [
        (
            BLUEPRINT,
            "Snipetron Vandal Blueprint",
            InventoryWeaponPartSection::Blueprint,
            ComponentKind::Blueprint,
        ),
        (
            BARREL,
            "Snipetron Vandal Barrel",
            InventoryWeaponPartSection::Built,
            ComponentKind::Part,
        ),
        (
            RECEIVER,
            "Snipetron Vandal Receiver",
            InventoryWeaponPartSection::Built,
            ComponentKind::Part,
        ),
        (
            STOCK,
            "Snipetron Vandal Stock",
            InventoryWeaponPartSection::Built,
            ComponentKind::Part,
        ),
    ] {
        let slot = recipe
            .components
            .iter()
            .find(|slot| slot.path == path)
            .unwrap();
        assert_eq!(slot.kind, kind);
        assert!(slot.tradable);
        assert_eq!(catalog.inventory_weapon_part_section(path), Some(section));
        assert_eq!(catalog.helper_component_market_name(path), Some(name));
    }
    assert!(catalog.recipe(WEAPON).is_none());
    assert!(catalog.part_parent(BARREL).is_none());

    let mut duplicate: Vec<serde_json::Value> = serde_json::from_slice(json).unwrap();
    let mut other = duplicate[0].clone();
    other["uniqueName"] = "/Lotus/Weapons/Tenno/Rifle/Other".into();
    other["name"] = "Other Weapon".into();
    duplicate.push(other);
    let conflicting =
        CatalogIndex::from_wfcd_json(&serde_json::to_vec(&duplicate).unwrap()).unwrap();
    for path in [BLUEPRINT, BARREL, RECEIVER, STOCK] {
        assert_eq!(conflicting.helper_component_market_name(path), None);
    }
}

#[test]
fn artwork_resolves_unambiguous_component_paths_without_classifying_them() {
    let bytes = br#"[
      {"uniqueName":"/Lotus/Weapons/Test/Gun","name":"Fixture Gun","type":"Rifle","category":"Primary","masterable":true,
       "components":[
         {"uniqueName":"/Lotus/Weapons/Test/Barrel","name":"Barrel","imageName":"Barrel.png"},
         {"uniqueName":"/Lotus/Weapons/Test/Bad","name":"Bad","imageName":"../unsafe.png"},
         {"uniqueName":"/Lotus/Weapons/Test/Conflict","name":"Conflict","imageName":"one.png"},
         {"uniqueName":"/Lotus/Weapons/Test/Direct","name":"Direct","imageName":"component.png"}]},
      {"uniqueName":"/Lotus/Weapons/Test/Gun2","name":"Fixture Gun 2","type":"Rifle","category":"Primary","masterable":true,
       "components":[
         {"uniqueName":"/Lotus/Weapons/Test/Barrel","name":"Barrel","imageName":"Barrel.png"},
         {"uniqueName":"/Lotus/Weapons/Test/Conflict","name":"Conflict","imageName":"two.png"},
         {"uniqueName":"/Lotus/Weapons/Test/Conflict","name":"Conflict","imageName":"one.png"}]},
      {"uniqueName":"/Lotus/Weapons/Test/Direct","name":"Direct","imageName":"direct.png"}
    ]"#;
    let catalog = CatalogIndex::from_wfcd_json(bytes).unwrap();
    assert_eq!(
        catalog.artwork_name("/Lotus/Weapons/Test/Barrel"),
        Some("Barrel.png")
    );
    assert!(catalog.resolve("/Lotus/Weapons/Test/Barrel").is_none());
    assert_eq!(catalog.artwork_name("/Lotus/Weapons/Test/Bad"), None);
    assert_eq!(catalog.artwork_name("/Lotus/Weapons/Test/Conflict"), None);
    assert_eq!(
        catalog.artwork_name("/Lotus/Weapons/Test/Direct"),
        Some("direct.png")
    );
    assert!(catalog.resolve("/Lotus/Weapons/Test/Gun").is_some());
}

#[test]
fn checklist_exceptions_and_upgrade_families_require_catalogue_type_and_path() {
    use warframe_acquisition::ChecklistClassification as C;
    let catalog = CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Powersuits/Trinity/LinkAugmentCard","name":"Abating Link","category":"Mods","type":"Warframe Mod"},
      {"uniqueName":"/Lotus/Weapons/Tenno/Melee/MeleeTrees/GlaiveCmbTwoMeleeTree","name":"Astral Twilight","category":"Mods","type":"Stance Mod"},
      {"uniqueName":"/Lotus/Types/Sentinels/SentinelPrecepts/VoidBond/Copilot","name":"Aerial Bond","category":"Mods","type":"Companion Mod"},
      {"uniqueName":"/Lotus/Types/Friendly/Pets/CreaturePets/CreaturePrecepts/InfestedPredatorSpitAcidPrecept","name":"Acidic Spittle","category":"Mods","type":"Companion Mod"},
      {"uniqueName":"/Lotus/Upgrades/Focus/Tactic/Residual/MeleeXpFocusUpgrade","name":"Affinity Spike","category":"Mods","type":"Focus Way"},
      {"uniqueName":"/Lotus/Weapons/CrewShip/CrewShipInnateDamageRandomMod","name":"Unfused Artifact","category":"Mods","type":"Railjack Mod"},
      {"uniqueName":"/Lotus/Types/Friendly/Pets/CreaturePets/CreaturePetParts/Deimos/InfestedCritterMutagenA","name":"Adra Mutagen","category":"Pets","type":"Pet Parts"},
      {"uniqueName":"/Lotus/Types/Game/CatbrowPet/Colors/CatbrowPetColorTertiaryEntrati","name":"Alchemy Black","category":"Skins","type":"Fur Color"},
      {"uniqueName":"/Lotus/Types/Game/CatbrowPet/Patterns/CatbrowPetPatternA","name":"Hyacinth Fur Pattern","category":"Skins","type":"Fur Pattern"},
      {"uniqueName":"/Lotus/Types/Game/CatbrowPet/BodyTypes/CatbrowPetRegularMaleBodyCustomization","name":"Helmet Or Syandana","category":"Skins","type":"Skin"},
      {"uniqueName":"/Lotus/Types/Game/CatbrowPet/BodyTypes/NotASkin","name":"Other body","category":"Skins","type":"Pets"},
      {"uniqueName":"/Lotus/Types/Game/CatbrowPet/Other/NotABody","name":"Other skin","category":"Skins","type":"Skin"},
      {"uniqueName":"/Lotus/Types/Game/CatbrowPet/CatbrowGeneticSignature","name":"Kavat Genetic Code","category":"Misc","type":"Pet Resource"},
      {"uniqueName":"/Lotus/Types/Game/CatbrowPet/CatbrowGeneticSignatureStarterPack","name":"Kavat Genetic Code","category":"Misc","type":"Pet Resource"},
      {"uniqueName":"/Lotus/Types/Game/CatbrowPet/OtherResource","name":"Other resource","category":"Misc","type":"Pet Resource"},
      {"uniqueName":"/Lotus/Powersuits/Brawler/SummonAvatarHostile","name":"Tomb Guardian","category":"Enemy","type":"Warframe"},
      {"uniqueName":"/Lotus/Types/Enemies/Grineer/AIWeek/Avatars/RifleLancerAvatar","name":"Lancer","category":"Enemy","type":"Rifle"},
      {"uniqueName":"/Lotus/Powersuits/Brawler/Brawler","name":"Atlas","category":"Warframes","type":"Warframe","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Grineer/Rifle/Grakata","name":"Grakata","category":"Primary","type":"Rifle","masterable":true},
      {"uniqueName":"/Lotus/Types/Friendly/Pets/CreaturePets/VulpineInfestedCatbrowPetPowerSuit","name":"Sly Vulpaphyla","category":"Pets","type":"Pets","masterable":true},
      {"uniqueName":"/Lotus/Powersuits/Test/Conflicting","name":"Conflict","category":"Mods","type":"Warframe Mod"},
      {"uniqueName":"/Lotus/Powersuits/Test/Conflicting","name":"Conflict","category":"Mods","type":"Focus Way"},
      {"uniqueName":"/Lotus/Types/Friendly/Pets/CreaturePets/CreaturePetParts/NotAPrecept","name":"Not a precept","category":"Mods","type":"Companion Mod"}
    ]"#).unwrap();
    for path in [
        "/Lotus/Powersuits/Trinity/LinkAugmentCard",
        "/Lotus/Weapons/Tenno/Melee/MeleeTrees/GlaiveCmbTwoMeleeTree",
        "/Lotus/Types/Sentinels/SentinelPrecepts/VoidBond/Copilot",
        "/Lotus/Types/Friendly/Pets/CreaturePets/CreaturePrecepts/InfestedPredatorSpitAcidPrecept",
    ] {
        assert!(catalog.checklist_upgrade_mod(path), "{path}");
    }
    for path in [
        "/Lotus/Upgrades/Focus/Tactic/Residual/MeleeXpFocusUpgrade",
        "/Lotus/Weapons/CrewShip/CrewShipInnateDamageRandomMod",
        "/Lotus/Powersuits/Test/Conflicting",
        "/Lotus/Types/Friendly/Pets/CreaturePets/CreaturePetParts/NotAPrecept",
    ] {
        assert!(!catalog.checklist_upgrade_mod(path), "{path}");
    }
    for (path, expected) in [
        (
            "/Lotus/Types/Friendly/Pets/CreaturePets/CreaturePetParts/Deimos/InfestedCritterMutagenA",
            Some(C::Resource),
        ),
        (
            "/Lotus/Types/Game/CatbrowPet/Colors/CatbrowPetColorTertiaryEntrati",
            Some(C::Cosmetic),
        ),
        (
            "/Lotus/Types/Game/CatbrowPet/Patterns/CatbrowPetPatternA",
            Some(C::Cosmetic),
        ),
        (
            "/Lotus/Types/Game/CatbrowPet/BodyTypes/CatbrowPetRegularMaleBodyCustomization",
            Some(C::Cosmetic),
        ),
        (
            "/Lotus/Types/Game/CatbrowPet/CatbrowGeneticSignature",
            Some(C::Resource),
        ),
        (
            "/Lotus/Types/Game/CatbrowPet/CatbrowGeneticSignatureStarterPack",
            Some(C::Resource),
        ),
        ("/Lotus/Types/Game/CatbrowPet/BodyTypes/NotASkin", None),
        ("/Lotus/Types/Game/CatbrowPet/Other/NotABody", None),
        ("/Lotus/Types/Game/CatbrowPet/OtherResource", None),
        (
            "/Lotus/Powersuits/Brawler/SummonAvatarHostile",
            Some(C::Excluded),
        ),
        (
            "/Lotus/Types/Enemies/Grineer/AIWeek/Avatars/RifleLancerAvatar",
            Some(C::Excluded),
        ),
        ("/Lotus/Powersuits/Brawler/Brawler", None),
        ("/Lotus/Weapons/Grineer/Rifle/Grakata", None),
        (
            "/Lotus/Types/Friendly/Pets/CreaturePets/VulpineInfestedCatbrowPetPowerSuit",
            None,
        ),
    ] {
        assert_eq!(catalog.checklist_classification(path), expected, "{path}");
    }
    // Checklist exceptions do not change the catalogue used by trading or Foundry.
    assert_eq!(catalog.resolve("/Lotus/Types/Friendly/Pets/CreaturePets/CreaturePetParts/Deimos/InfestedCritterMutagenA").unwrap().category(), Some(Category::Companion));
}

#[test]
fn companion_native_precepts_are_told_from_family_wide_ones() {
    let index = CatalogIndex::from_wfcd_json(
        br#"[
        {"uniqueName":"/Lotus/Upgrades/Mods/Sentinel/Charm","name":"Charm","category":"Mods","type":"Companion Mod","compatName":"Smeeta Kavat"},
        {"uniqueName":"/Lotus/Upgrades/Mods/Sentinel/Investigator","name":"Investigator","category":"Mods","type":"Companion Mod","compatName":"Helios"},
        {"uniqueName":"/Lotus/Upgrades/Mods/Sentinel/Maul","name":"Maul","category":"Mods","type":"Companion Mod","compatName":"Claws"},
        {"uniqueName":"/Lotus/Upgrades/Mods/Sentinel/Regen","name":"Primed Regen","category":"Mods","type":"Companion Mod","compatName":"SENTINEL"},
        {"uniqueName":"/Lotus/Upgrades/Mods/Sentinel/Bond","name":"Bond","category":"Mods","type":"Companion Mod","compatName":"COMPANION"},
        {"uniqueName":"/Lotus/Upgrades/Mods/Sentinel/Ambush","name":"Ambush","category":"Mods","type":"Warframe Mod","compatName":"Specific"},
        {"uniqueName":"/Lotus/Upgrades/Mods/Sentinel/Plain","name":"Plain","category":"Mods","type":"Companion Mod"}
    ]"#,
    )
    .unwrap();
    let native = |path: &str| {
        index
            .resolve(&format!("/Lotus/Upgrades/Mods/Sentinel/{path}"))
            .unwrap()
            .companion_native_precept()
    };
    assert!(native("Charm") && native("Investigator"));
    assert!(!native("Maul") && !native("Regen") && !native("Bond"));
    assert!(!native("Ambush") && !native("Plain"));
}

#[test]
fn modular_equipment_checklist_excludes_auxiliary_parts_and_bases() {
    use warframe_acquisition::{ChecklistClassification::Excluded, is_modular_mastery_part};
    let catalog = CatalogIndex::default();
    for path in [
        "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/MoaPetLegA",
        "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetParts/ZanukaPetPartTailC",
        "/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardCorpusA/HoverboardCorpusAEngine",
        "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetPowerSuit",
        "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetBPowerSuit",
        "/Lotus/Types/Vehicles/Hoverboard/HoverboardSuit",
    ] {
        assert_eq!(
            catalog.checklist_classification(path),
            Some(Excluded),
            "{path}"
        );
    }
    assert_eq!(catalog.checklist_classification("/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardCorpusA/HoverboardCorpusADeckBlueprint"), None);
    for path in [
        "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/MoaPetHeadPara",
        "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetParts/ZanukaPetPartHeadC",
        "/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardCorpusA/HoverboardCorpusADeck",
    ] {
        assert!(is_modular_mastery_part(path));
        assert_eq!(catalog.checklist_classification(path), None);
    }
}

#[test]
fn arcane_listeners_are_excluded_only_from_the_checklist() {
    use warframe_acquisition::ChecklistClassification;
    let index = CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/NoCostCastChanceOnCast","name":"Arcane Steadfast","category":"Arcanes","type":"Warframe Arcane"},
      {"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/NoCostCastChanceAbility1Listener","name":"Arcane Steadfast","category":"Arcanes","type":"Warframe Arcane"},
      {"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/NoCostCastChanceAbility2Listener","name":"Arcane Steadfast","category":"Arcanes","type":"Warframe Arcane"},
      {"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/NoCostCastChanceAbility3Listener","name":"Arcane Steadfast","category":"Arcanes","type":"Warframe Arcane"},
      {"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/NoCostCastChanceAbility4Listener","name":"Arcane Steadfast","category":"Arcanes","type":"Warframe Arcane"}
    ]"#).unwrap();
    let real = "/Lotus/Upgrades/CosmeticEnhancers/Utility/NoCostCastChanceOnCast";
    assert_ne!(
        index.checklist_classification(real),
        Some(ChecklistClassification::Excluded)
    );
    for number in 1..=4 {
        let path = format!(
            "/Lotus/Upgrades/CosmeticEnhancers/Utility/NoCostCastChanceAbility{number}Listener"
        );
        assert_eq!(
            index.checklist_classification(&path),
            Some(ChecklistClassification::Excluded)
        );
        assert_eq!(index.resolve(&path).unwrap().name(), "Arcane Steadfast");
    }
    let adjacent = "/Lotus/Upgrades/CosmeticEnhancers/Utility/NoCostCastChanceAbility5Listener";
    assert_ne!(
        index.checklist_classification(adjacent),
        Some(ChecklistClassification::Excluded)
    );
}
