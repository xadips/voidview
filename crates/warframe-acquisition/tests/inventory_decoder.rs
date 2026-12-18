use warframe_acquisition::{
    AcquisitionError, CatalogIndex, InventoryJsonDecoder, MasteryFacts, SnapshotDecoder,
    mastery_rank,
};
use warframe_domain::Category;

#[test]
fn kitgun_and_amp_builds_have_independent_saved_ownership_evidence() {
    const CATCHMOON: &str = "/Lotus/Weapons/SolarisUnited/Secondary/SUModularSecondarySet1/Barrel/SUModularSecondaryBarrelAPart";
    const SPORELACER: &str =
        "/Lotus/Weapons/Infested/Pistols/InfKitGun/Barrels/InfBarrelEgg/InfModularBarrelEggPart";
    const RAPLAK: &str =
        "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Barrel/SentAmpSet1BarrelPartA";
    const PRISMONLY: &str =
        "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Barrel/CorpAmpSet1BarrelPartA";
    let payload = serde_json::json!({"LastInventorySync":1,
        "LongGuns":[{"ItemType":"/Lotus/Weapons/SolarisUnited/Primary/LotusModularPrimaryShotgun", "ModularParts":[CATCHMOON]}],
        "Pistols":[{"ItemType":"/Lotus/Weapons/SolarisUnited/Secondary/LotusModularSecondaryShotgun", "ModularParts":[SPORELACER]}],
        "OperatorAmps":[{"ItemType":"/Lotus/Weapons/Sentients/OperatorAmplifiers/OperatorAmpWeapon", "ModularParts":[RAPLAK]},
          {"ItemType":"/Lotus/Weapons/Sentients/OperatorAmplifiers/SentAmpPreBuiltGun"}],
        "MiscItems":[{"ItemType":PRISMONLY,"ItemCount":3}], "XPInfo":[]});
    let (_, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    assert_eq!(facts.modular_equipment_count(CATCHMOON), Some((1, true)));
    assert_eq!(facts.modular_equipment_count(SPORELACER), Some((1, true)));
    assert_eq!(facts.modular_equipment_count(RAPLAK), Some((1, true)));
    assert_eq!(facts.modular_equipment_count(PRISMONLY), Some((0, true)));
    assert_eq!(facts.foundry_count("MiscItems", PRISMONLY), Some((3, true)));
    let restored = MasteryFacts::decode_snapshot(&facts.encode_snapshot().unwrap()).unwrap();
    assert_eq!(restored.modular_equipment_count(CATCHMOON), Some((1, true)));
    assert_eq!(restored.modular_equipment_count(RAPLAK), Some((1, true)));
    assert_eq!(
        MasteryFacts::default().modular_equipment_count(RAPLAK),
        None
    );

    let partial = serde_json::json!({"LastInventorySync":1, "LongGuns":[], "Pistols":[],
        "OperatorAmps":[{"ItemType":"/Lotus/Weapons/Sentients/OperatorAmplifiers/OperatorAmpWeapon", "ModularParts":[{"ItemType":RAPLAK}]}], "XPInfo":[]});
    let (_, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(&serde_json::to_vec(&partial).unwrap())
        .unwrap();
    assert_eq!(facts.modular_equipment_count(RAPLAK), Some((0, false)));
    assert_eq!(facts.modular_equipment_count(CATCHMOON), Some((0, true)));
}

#[test]
fn zaw_ownership_tracks_assembled_builds_and_survives_saved_facts() {
    const BALLA: &str = "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipOne";
    const DEHTAT: &str = "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipFive";
    const PVP: &str = "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/PvPVariantTipFive";
    const BASE: &str = "/Lotus/Weapons/Ostron/Melee/LotusModularWeapon";
    let payload = serde_json::json!({"LastInventorySync":1,
        "Melee":[{"ItemType":BASE,"ModularParts":[BALLA]}, {"ItemType":BASE,"ModularParts":[PVP]}],
        "MiscItems":[{"ItemType":DEHTAT,"ItemCount":5}],
        "XPInfo":[{"ItemType":PVP,"XP":450000}]
    });
    let (snapshot, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    assert_eq!(facts.zaw_count(BALLA), Some((1, true)));
    assert_eq!(facts.zaw_count(DEHTAT), Some((1, true)));
    assert_eq!(facts.xp(DEHTAT), 450000);
    assert_eq!(facts.xp(PVP), 0);
    assert_eq!(facts.foundry_count("MiscItems", DEHTAT), Some((5, true)));
    assert!(
        snapshot
            .entries()
            .iter()
            .any(|entry| entry.item.id.as_str() == DEHTAT)
    );
    let restored = MasteryFacts::decode_snapshot(&facts.encode_snapshot().unwrap()).unwrap();
    assert_eq!(restored.zaw_count(DEHTAT), Some((1, true)));
    assert_eq!(MasteryFacts::default().zaw_count(DEHTAT), None);

    let partial = serde_json::json!({"LastInventorySync":1,
        "Melee":[{"ItemType":BASE,"ModularParts":[BALLA]}, {"ItemType":BASE,"ModularParts":[]}],
        "XPInfo":[]});
    let (_, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(&serde_json::to_vec(&partial).unwrap())
        .unwrap();
    assert_eq!(facts.zaw_count(BALLA), Some((1, false)));
    assert_eq!(facts.zaw_count(DEHTAT), Some((0, false)));
}

fn complete_payload() -> Vec<u8> {
    br#"{
      "LastInventorySync":{"$date":{"$numberLong":"1753392000000"}},
      "Suits":[{"ItemType":"/Lotus/Powersuits/Excalibur/Excalibur"}],
      "LongGuns":[
        {"ItemType":"/Lotus/Weapons/Tenno/Rifle/Braton"},
        {"ItemType":"/Lotus/Weapons/Tenno/Rifle/Braton"}
      ],
      "Pistols":[],"Melee":[],
      "Sentinels":[{"ItemType":"/Lotus/Types/Sentinels/SentinelTypes/Carrier"}],
      "MiscItems":[
        {"ItemType":"/Lotus/Types/Items/MiscItems/ArgonCrystal","ItemCount":4},
        {"ItemType":"/Lotus/Types/Items/MiscItems/ZeroMarker","ItemCount":0},
        {"ItemType":"/Lotus/Types/Projections/LithA1Bronze","ItemCount":3}
      ],
      "Recipes":[{"ItemType":"/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint","ItemCount":2}],
      "PendingRecipes":[{"ItemType":"/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint","ItemCount":1}],
      "SentinelWeapons":[{"ItemType":"/Lotus/Types/Sentinels/SentinelWeapons/BurstLaser"}],
      "SpaceSuits":[],"SpaceMelee":[],"SpaceGuns":[],
      "KubrowPets":[],"OperatorAmps":[],"MechSuits":[],
      "XPInfo":[
        {"ItemType":"/Lotus/Powersuits/Excalibur/Excalibur","XP":900000},
        {"ItemType":"/Lotus/Types/Sentinels/SentinelWeapons/BurstLaser","XP":450000},
        {"ItemType":"/Lotus/Weapons/Tenno/Pistol/Lato","XP":450000}
      ]
    }"#.to_vec()
}

#[test]
fn complete_payload_becomes_one_coherent_aggregated_snapshot() {
    let snapshot = InventoryJsonDecoder::default()
        .decode(&complete_payload())
        .unwrap();
    let entries = snapshot.entries();

    assert_eq!(entries.len(), 8);
    let by_id = |id: &str| {
        entries
            .iter()
            .find(|entry| entry.item.id.as_str() == id)
            .unwrap()
    };

    let excalibur = by_id("/Lotus/Powersuits/Excalibur/Excalibur");
    assert_eq!(excalibur.item.name, "Excalibur");
    assert_eq!(excalibur.item.category, Category::Frame);
    assert_eq!(excalibur.quantity, 1);
    assert!(!excalibur.mastered);

    let braton = by_id("/Lotus/Weapons/Tenno/Rifle/Braton");
    assert_eq!(braton.quantity, 2);
    assert_eq!(braton.item.name, "Braton");
    assert_eq!(braton.item.category, Category::Weapon);

    let recipe = by_id("/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint");
    assert_eq!(recipe.quantity, 1);
    assert_eq!(recipe.item.name, "Lex Prime Blueprint");
    assert_eq!(recipe.item.category, Category::PrimePart);

    let resource = by_id("/Lotus/Types/Items/MiscItems/ArgonCrystal");
    assert_eq!(resource.item.category, Category::Resource);

    let relic = by_id("/Lotus/Types/Projections/LithA1Bronze");
    assert_eq!(relic.item.category, Category::Relic);

    let lato = by_id("/Lotus/Weapons/Tenno/Pistol/Lato");
    assert_eq!(lato.quantity, 0);
    assert!(!lato.mastered);

    let sentinel_weapon = by_id("/Lotus/Types/Sentinels/SentinelWeapons/BurstLaser");
    assert_eq!(sentinel_weapon.item.category, Category::Weapon);
    assert!(!sentinel_weapon.mastered);
    assert!(
        entries
            .iter()
            .all(|entry| !entry.item.id.as_str().ends_with("ZeroMarker"))
    );
}

#[test]
fn incarnon_genesis_evidence_comes_from_valid_weapon_copy_flags_and_survives_cache() {
    const BRATON: &str = "/Lotus/Weapons/Tenno/Rifle/Braton";
    const LATO: &str = "/Lotus/Weapons/Tenno/Pistol/Lato";
    const SKANA: &str = "/Lotus/Weapons/Tenno/Melee/Skana";
    const FRAME: &str = "/Lotus/Powersuits/Excalibur/Excalibur";
    let payload = serde_json::json!({
        "LastInventorySync": 1,
        "Suits": [{"ItemType": FRAME, "Features": 512}],
        "LongGuns": [
            {"ItemType": BRATON, "Features": 1},
            {"ItemType": BRATON, "Features": 513}
        ],
        "Pistols": [
            {"ItemType": LATO, "Features": "512"},
            {"ItemType": LATO, "Features": -512},
            {"ItemType": LATO, "Features": 512.0}
        ],
        "Melee": [{"ItemType": SKANA, "Features": 512}]
    });
    let (_, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    assert!(facts.incarnon_installed(BRATON));
    assert!(facts.incarnon_installed(SKANA));
    assert!(!facts.incarnon_installed(LATO));
    assert!(!facts.incarnon_installed(FRAME));

    let restored = MasteryFacts::decode_snapshot(&facts.encode_snapshot().unwrap()).unwrap();
    assert!(restored.incarnon_installed(BRATON));
    assert!(restored.incarnon_installed(SKANA));
    assert!(!restored.incarnon_installed(LATO));
}

#[test]
fn ordinary_recipes_remain_blueprints_without_catalog_metadata() {
    let payload = br#"{
      "LastInventorySync":1,
      "Suits":[],"LongGuns":[],"Pistols":[],"Melee":[],"Sentinels":[],"MiscItems":[],
      "Recipes":[{"ItemType":"/Lotus/Types/Recipes/Components/FormaBlueprint","ItemCount":1}],
      "PendingRecipes":[],"SentinelWeapons":[],"SpaceSuits":[],"SpaceMelee":[],"SpaceGuns":[],
      "KubrowPets":[],"OperatorAmps":[],"MechSuits":[],"XPInfo":[]
    }"#;

    let snapshot = InventoryJsonDecoder::default().decode(payload).unwrap();

    assert_eq!(snapshot.entries()[0].item.category, Category::Blueprint);
}

#[test]
fn mastery_uses_category_specific_rank_thirty_thresholds() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["LongGuns"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"ItemType":"/Lotus/Gear/SectionClassifiedWeapon"}));
    payload["XPInfo"] = serde_json::json!([
        {"ItemType":"/Lotus/Weapons/Tenno/Rifle/AtThreshold","XP":450000},
        {"ItemType":"/Lotus/Weapons/Tenno/Rifle/BelowThreshold","XP":449999},
        {"ItemType":"/Lotus/Powersuits/AtThreshold/AtThreshold","XP":900000},
        {"ItemType":"/Lotus/Powersuits/BelowThreshold/BelowThreshold","XP":899999},
        {"ItemType":"/Lotus/Types/Sentinels/SentinelTypes/Carrier","XP":900000},
        {"ItemType":"/Lotus/Gear/SectionClassifiedWeapon","XP":450000}
    ]);
    let catalog = mastery_catalog();
    let snapshot = InventoryJsonDecoder::with_catalog(&catalog)
        .decode(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    let mastered = |suffix: &str| {
        snapshot
            .entries()
            .iter()
            .find(|entry| entry.item.id.as_str().ends_with(suffix))
            .unwrap()
            .mastered
    };

    assert!(mastered("Rifle/AtThreshold"));
    assert!(!mastered("Rifle/BelowThreshold"));
    assert!(mastered("AtThreshold/AtThreshold"));
    assert!(!mastered("BelowThreshold/BelowThreshold"));
    assert!(mastered("SentinelTypes/Carrier"));
    assert!(mastered("Gear/SectionClassifiedWeapon"));
}

#[test]
fn pet_path_companion_weapons_use_the_weapon_affinity_curve() {
    const AKATEN: &str = "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetMeleeWeaponPS";
    const HOUND: &str = "/Lotus/Types/Friendly/Pets/ZanukaPets/HecHound";
    let catalog = CatalogIndex::from_wfcd_json(
        br#"[
          {"uniqueName":"/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetMeleeWeaponPS","name":"Akaten","type":"Companion Weapon","category":"Primary","masterable":true},
          {"uniqueName":"/Lotus/Types/Friendly/Pets/ZanukaPets/HecHound","name":"Hec Hound","type":"Pets","category":"Pets","masterable":true}
        ]"#,
    )
    .unwrap();
    assert_eq!(
        catalog.resolve(AKATEN).unwrap().category(),
        Some(Category::Weapon)
    );
    assert_eq!(
        catalog.resolve(HOUND).unwrap().category(),
        Some(Category::Companion)
    );
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["SentinelWeapons"] = serde_json::json!([{"ItemType":AKATEN}]);
    payload["KubrowPets"] = serde_json::json!([{"ItemType":HOUND}]);
    payload["XPInfo"] = serde_json::json!([
        {"ItemType":AKATEN,"XP":449_999},
        {"ItemType":HOUND,"XP":450_000}
    ]);
    let decode = |payload: &serde_json::Value| {
        InventoryJsonDecoder::with_catalog(&catalog)
            .decode(&serde_json::to_vec(payload).unwrap())
            .unwrap()
    };
    let below = decode(&payload);
    assert!(
        !below
            .entries()
            .iter()
            .find(|e| e.item.id.as_str() == AKATEN)
            .unwrap()
            .mastered
    );
    assert!(
        !below
            .entries()
            .iter()
            .find(|e| e.item.id.as_str() == HOUND)
            .unwrap()
            .mastered
    );
    payload["XPInfo"][0]["XP"] = serde_json::json!(550_000);
    let above = decode(&payload);
    let akaten = above
        .entries()
        .iter()
        .find(|e| e.item.id.as_str() == AKATEN)
        .unwrap();
    assert_eq!(akaten.item.category, Category::Weapon);
    assert!(akaten.mastered);
}

#[test]
fn known_rank_forty_items_require_the_rank_forty_threshold() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["XPInfo"] = serde_json::json!([
        {"ItemType":"/Lotus/Weapons/Tenno/Melee/Paracesis","XP":799999}
    ]);
    let catalog = mastery_catalog();
    let below = InventoryJsonDecoder::with_catalog(&catalog)
        .decode(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    assert!(
        !below
            .entries()
            .iter()
            .find(|entry| entry.item.id.as_str().ends_with("Paracesis"))
            .unwrap()
            .mastered
    );

    payload["XPInfo"][0]["XP"] = serde_json::json!(800000);
    let complete = InventoryJsonDecoder::with_catalog(&catalog)
        .decode(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    assert!(
        complete
            .entries()
            .iter()
            .find(|entry| entry.item.id.as_str().ends_with("Paracesis"))
            .unwrap()
            .mastered
    );
}

#[test]
fn incomplete_truncated_or_structurally_wrong_payload_is_rejected() {
    let decoder = InventoryJsonDecoder::default();
    let truncated = &complete_payload()[..complete_payload().len() - 3];
    assert_eq!(
        decoder.decode(truncated),
        Err(AcquisitionError::SnapshotInvalid)
    );

    let missing_section = br#"{"Suits":[],"LongGuns":[],"Pistols":[],"Melee":[],"Sentinels":[],"MiscItems":[],"Recipes":[],"PendingRecipes":[]}"#;
    assert_eq!(
        decoder.decode(missing_section),
        Err(AcquisitionError::SnapshotInvalid)
    );

    let wrong_shape = br#"{"Suits":{},"LongGuns":[],"Pistols":[],"Melee":[],"Sentinels":[],"MiscItems":[],"Recipes":[],"PendingRecipes":[],"XPInfo":[]}"#;
    assert_eq!(
        decoder.decode(wrong_shape),
        Err(AcquisitionError::SnapshotInvalid)
    );
}

#[test]
fn mods_arcanes_sculptures_and_armaments_are_tracked_and_each_rank_is_its_own_row() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["RawUpgrades"] = serde_json::json!([
        {"ItemType":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod","ItemCount":3,
         "LastAdded":{"$oid":"6889f4a4a1b2c3d4e5f60718"}},
        {"ItemType":"/Lotus/Upgrades/CosmeticEnhancers/Melee/ArcaneAvenger","ItemCount":2},
        {"ItemType":"/Lotus/Powersuits/Trinity/LinkAugmentCard","ItemCount":1}
    ]);
    payload["Upgrades"] = serde_json::json!([
        {"ItemId":{"$oid":"6889f4a4a1b2c3d4e5f60719"},
         "ItemType":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod",
         "UpgradeFingerprint":"{\"lvl\":5}"},
        {"ItemId":{"$oid":"6889f4a4a1b2c3d4e5f6071c"},
         "ItemType":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod",
         "UpgradeFingerprint":"{\"lvl\":5}"},
        {"ItemId":{"$oid":"6889f4a4a1b2c3d4e5f6071d"},
         "ItemType":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod",
         "UpgradeFingerprint":"{\"lvl\":10}"},
        {"ItemId":{"$oid":"6889f4a4a1b2c3d4e5f6071a"},
         "ItemType":"/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare",
         "UpgradeFingerprint":"{\"compat\":\"/Lotus/Weapons/Tenno/Rifle/Braton\"}"}
    ]);
    payload["FusionTreasures"] = serde_json::json!([{"ItemType":"/Lotus/Types/Items/FusionTreasures/OroFusexF",
                            "ItemCount":2,"Sockets":1}]);
    payload["CrewShipWeapons"] = serde_json::json!([{"ItemId":{"$oid":"6889f4a4a1b2c3d4e5f6071b"},
                            "ItemType":"/Lotus/Weapons/CrewShip/Turret/Zetki/ZetkiPhoton",
                            "UpgradeFingerprint":"{}","UpgradeType":"","UpgradeVer":101}]);

    let snapshot = InventoryJsonDecoder::default()
        .decode(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    let by_id = |id: &str| {
        snapshot
            .entries()
            .iter()
            .find(|entry| entry.item.id.as_str() == id)
            .unwrap_or_else(|| panic!("no entry for {id}"))
            .clone()
    };

    // Each rank is a separate holding and has its own market quote.
    let unranked = by_id("/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod");
    assert_eq!(unranked.quantity, 3);
    assert_eq!(unranked.rank, None);
    assert_eq!(unranked.item.category, Category::Mod);
    assert!(!unranked.mastered);

    let rank_five = by_id("/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod#5");
    assert_eq!(
        rank_five.quantity, 2,
        "two copies at the same rank share a row"
    );
    assert_eq!(rank_five.rank, Some(5));
    assert_eq!(rank_five.item.name, "Weapon Damage Amount Mod");
    assert_eq!(rank_five.item.category, Category::Mod);

    assert_eq!(
        by_id("/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod#10").rank,
        Some(10)
    );

    // Rivens omit `lvl` when unranked.
    let riven = by_id("/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare");
    assert_eq!(riven.quantity, 1);
    assert_eq!(riven.rank, None);

    assert_eq!(
        by_id("/Lotus/Upgrades/CosmeticEnhancers/Melee/ArcaneAvenger")
            .item
            .category,
        Category::Arcane
    );

    // Mod classification must precede the Warframe path check.
    let augment = by_id("/Lotus/Powersuits/Trinity/LinkAugmentCard");
    assert_eq!(augment.item.category, Category::Mod);
    assert_eq!(augment.quantity, 1);

    let sculpture = by_id("/Lotus/Types/Items/FusionTreasures/OroFusexF");
    assert_eq!(sculpture.quantity, 2);
    assert_eq!(sculpture.item.category, Category::Resource);

    assert_eq!(
        by_id("/Lotus/Weapons/CrewShip/Turret/Zetki/ZetkiPhoton")
            .item
            .category,
        Category::Weapon
    );
}

#[test]
fn ranked_copies_carry_the_ceiling_the_catalogue_can_vouch_for() {
    let catalog = CatalogIndex::from_wfcd_json(
        br#"[
          {"uniqueName":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod","name":"Serration","type":"Rifle Mod","category":"Mods","masterable":false,"fusionLimit":10},
          {"uniqueName":"/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare","name":"Rifle Riven Mod","type":"Rifle Mod","category":"Mods","masterable":false,"fusionLimit":515}
        ]"#,
    )
    .unwrap();
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["Upgrades"] = serde_json::json!([
        {"ItemType":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod","UpgradeFingerprint":"{\"lvl\":10}"},
        {"ItemType":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod","UpgradeFingerprint":"{\"lvl\":8}"},
        {"ItemType":"/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare","UpgradeFingerprint":"{\"lvl\":3}"}
    ]);
    let snapshot = InventoryJsonDecoder::with_catalog(&catalog)
        .decode(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    let by_id = |id: &str| {
        snapshot
            .entries()
            .iter()
            .find(|entry| entry.item.id.as_str() == id)
            .unwrap_or_else(|| panic!("no entry for {id}"))
    };

    let maxed = by_id("/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod#10");
    assert_eq!(maxed.max_rank, Some(10));
    assert_eq!(maxed.at_max_rank(), Some(true));
    assert_eq!(maxed.item.name, "Serration");

    let partial = by_id("/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod#8");
    assert_eq!(partial.at_max_rank(), Some(false));

    // 515 is a sentinel, not a plausible riven rank ceiling.
    let riven = by_id("/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare#3");
    assert_eq!(riven.max_rank, None);
    assert_eq!(riven.at_max_rank(), None);
}

#[test]
fn a_section_the_account_has_nothing_in_is_omitted_not_broken() {
    // Empty families are omitted from the response, so sections are optional.
    let optional = [
        "Suits",
        "LongGuns",
        "Pistols",
        "Melee",
        "Sentinels",
        "MiscItems",
        "Recipes",
        "PendingRecipes",
        "XPInfo",
        "SpaceSuits",
        "SpaceMelee",
        "SpaceGuns",
        "SentinelWeapons",
        "KubrowPets",
        "OperatorAmps",
        "MechSuits",
    ];
    for field in optional {
        let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
        payload.as_object_mut().unwrap().remove(field);
        let snapshot = InventoryJsonDecoder::default()
            .decode(&serde_json::to_vec(&payload).unwrap())
            .unwrap_or_else(|error| panic!("omitting {field} must still decode, got {error:?}"));
        assert!(
            !snapshot.entries().is_empty(),
            "omitting {field} must keep every other section"
        );
    }

    let no_mechs: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    let with_mechs = InventoryJsonDecoder::default()
        .decode(&serde_json::to_vec(&no_mechs).unwrap())
        .unwrap();
    let mut stripped = no_mechs;
    stripped.as_object_mut().unwrap().remove("MechSuits");
    assert_eq!(
        InventoryJsonDecoder::default()
            .decode(&serde_json::to_vec(&stripped).unwrap())
            .unwrap()
            .entries(),
        with_mechs.entries(),
        "an omitted empty section decodes the same as an explicitly empty one"
    );
}

#[test]
fn the_sync_marker_is_required_and_a_snapshot_holding_nothing_is_not_believed() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload.as_object_mut().unwrap().remove("LastInventorySync");
    assert_eq!(
        InventoryJsonDecoder::default().decode(&serde_json::to_vec(&payload).unwrap()),
        Err(AcquisitionError::SnapshotInvalid),
        "without the sync marker this is not an inventory response"
    );

    // An entirely empty result indicates an unrecognized response, not an empty account.
    assert_eq!(
        InventoryJsonDecoder::default()
            .decode(br#"{"LastInventorySync":{"$date":{"$numberLong":"1753392000000"}}}"#),
        Err(AcquisitionError::SnapshotInvalid),
        "a snapshot with no holdings at all must not read as an empty collection"
    );
}

#[test]
fn one_unreadable_row_is_skipped_rather_than_failing_the_account() {
    let decoder = InventoryJsonDecoder::default();
    let unreadable_rows = [
        r#"{"ItemType":null}"#,
        "null",
        r#"{"ItemCount":3}"#,
        r#"{"ItemType":"not-a-canonical-item-path"}"#,
        r#"{"ItemType":"/Lotus/Types/Items/MiscItems/Negative","ItemCount":-1}"#,
        r#"{"ItemType":"/Lotus/Types/Items/MiscItems/Wrong","ItemCount":"four"}"#,
    ];
    for row in unreadable_rows {
        let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
        payload["MiscItems"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::from_str(row).unwrap());
        let snapshot = decoder
            .decode(&serde_json::to_vec(&payload).unwrap())
            .unwrap_or_else(|error| panic!("row {row} must be skipped, got {error:?}"));
        assert_eq!(
            snapshot.entries().len(),
            8,
            "row {row} must cost only itself"
        );
    }
}

#[test]
fn a_null_section_reads_as_an_empty_one() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["MechSuits"] = serde_json::Value::Null;
    payload["Pistols"] = serde_json::Value::Null;

    let snapshot = InventoryJsonDecoder::default()
        .decode(&serde_json::to_vec(&payload).unwrap())
        .unwrap();

    assert_eq!(snapshot.entries().len(), 8);
}

#[test]
fn a_wholly_unreadable_document_is_still_rejected() {
    let decoder = InventoryJsonDecoder::default();
    let truncated = &complete_payload()[..complete_payload().len() - 3];
    assert_eq!(
        decoder.decode(truncated),
        Err(AcquisitionError::SnapshotInvalid)
    );

    let every_row_unreadable = br#"{"LastInventorySync":1,"Suits":[{"ItemType":null},null],"MiscItems":[{"ItemType":"nope"}]}"#;
    assert_eq!(
        decoder.decode(every_row_unreadable),
        Err(AcquisitionError::SnapshotInvalid),
        "understanding no row at all is a failed read, not an empty account"
    );
}

#[test]
fn stable_ids_preserve_paths_and_labels_split_acronyms_and_digits() {
    let payload = String::from_utf8(complete_payload()).unwrap().replace(
        "/Lotus/Weapons/Tenno/Rifle/Braton",
        "/Lotus/Weapons/Tenno/Rifle/SomaPrimeMK2",
    );
    let snapshot = InventoryJsonDecoder::default()
        .decode(payload.as_bytes())
        .unwrap();
    let entry = snapshot
        .entries()
        .iter()
        .find(|entry| entry.item.id.as_str().ends_with("SomaPrimeMK2"))
        .unwrap();
    assert_eq!(
        entry.item.id.as_str(),
        "/Lotus/Weapons/Tenno/Rifle/SomaPrimeMK2"
    );
    assert_eq!(entry.item.name, "Soma Prime MK 2");
}

fn mastery_catalog() -> CatalogIndex {
    CatalogIndex::from_wfcd_json(
        br#"[
          {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/AtThreshold","name":"At Threshold","type":"Rifle","category":"Primary","masterable":true},
          {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/BelowThreshold","name":"Below Threshold","type":"Rifle","category":"Primary","masterable":true},
          {"uniqueName":"/Lotus/Powersuits/AtThreshold/AtThreshold","name":"At Threshold","type":"Warframe","category":"Warframes","masterable":true},
          {"uniqueName":"/Lotus/Powersuits/BelowThreshold/BelowThreshold","name":"Below Threshold","type":"Warframe","category":"Warframes","masterable":true},
          {"uniqueName":"/Lotus/Types/Sentinels/SentinelTypes/Carrier","name":"Carrier","type":"Sentinel","category":"Companions","masterable":true},
          {"uniqueName":"/Lotus/Gear/SectionClassifiedWeapon","name":"Section Classified Weapon","type":"Rifle","category":"Primary","masterable":true},
          {"uniqueName":"/Lotus/Weapons/Tenno/Melee/Paracesis","name":"Paracesis","type":"Melee","category":"Melee","masterable":true}
        ]"#,
    )
    .unwrap()
}

#[test]
fn decoding_with_facts_keeps_affinity_and_pending_builds() {
    let payload = complete_payload();
    let (_, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(&payload)
        .expect("decodes");
    assert_eq!(facts.xp("/Lotus/Powersuits/Excalibur/Excalibur"), 900_000);
    assert_eq!(facts.xp("/Lotus/Not/In/The/Payload"), 0);
    assert_eq!(
        facts.pending("/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint"),
        1
    );
}

#[test]
fn mastery_rank_follows_the_affinity_curve_and_caps_at_max_rank() {
    assert_eq!(mastery_rank(Category::Weapon, 0, 30), Some(0));
    assert_eq!(mastery_rank(Category::Weapon, 449_999, 30), Some(29));
    assert_eq!(mastery_rank(Category::Weapon, 450_000, 30), Some(30));
    assert_eq!(mastery_rank(Category::Weapon, 9_999_999, 30), Some(30));
    assert_eq!(mastery_rank(Category::Weapon, 800_000, 40), Some(40));
    assert_eq!(mastery_rank(Category::Frame, 196_000, 30), Some(14));
    assert_eq!(mastery_rank(Category::PrimePart, 10, 30), None);
}

#[test]
fn held_rank_forty_caps_respect_copy_and_section_evidence() {
    const MECH: &str = "/Lotus/Powersuits/EntratiMech/NechroTech";
    const PISTOL: &str = "/Lotus/Weapons/Infested/Coda/DualTorxica";
    let catalog = CatalogIndex::from_wfcd_json(
        serde_json::json!([
            {"uniqueName":MECH,"name":"Voidrig","type":"Necramech","category":"Warframes","masterable":true},
            {"uniqueName":PISTOL,"name":"Dual Coda Torxica","type":"Pistol","category":"Secondary","masterable":true}
        ]).to_string().as_bytes(),
    ).unwrap();
    assert_eq!(catalog.resolve(PISTOL).unwrap().max_rank(), 40);
    let decode = |mechs: serde_json::Value, pistols: serde_json::Value| {
        let payload = serde_json::json!({
            "LastInventorySync":1, "MechSuits":mechs, "Pistols":pistols,
            "XPInfo":[{"ItemType":MECH,"XP":1_225_000},{"ItemType":PISTOL,"XP":612_500}]
        });
        InventoryJsonDecoder::with_catalog(&catalog)
            .decode_with_facts(payload.to_string().as_bytes())
            .unwrap()
            .1
    };
    let facts = decode(
        serde_json::json!([{"ItemType":MECH,"XP":0,"Polarized":2}]),
        serde_json::json!([{"ItemType":PISTOL,"Polarized":0}]),
    );
    assert_eq!(facts.rank_cap(MECH), Some((34, true)));
    assert_eq!(facts.rank_cap(PISTOL), Some((30, true)));
    assert_eq!(facts.xp(MECH), 1_225_000);
    let facts = decode(
        serde_json::json!([{"ItemType":MECH,"Polarized":2},{"ItemType":MECH}]),
        serde_json::json!([{"ItemType":PISTOL,"Polarized":"3"}]),
    );
    assert_eq!(facts.rank_cap(MECH), Some((34, false)));
    assert_eq!(facts.rank_cap(PISTOL), Some((30, false)));
    let facts = decode(
        serde_json::json!([{"ItemType":MECH,"Polarized":5},{"ItemType":MECH,"Polarized":null}]),
        serde_json::json!([{"ItemType":PISTOL,"Polarized":3},{"ItemType":null}]),
    );
    assert_eq!(facts.rank_cap(MECH), Some((40, true)));
    assert_eq!(facts.rank_cap(PISTOL), Some((36, false)));
    let facts = decode(
        serde_json::json!([{"ItemType":MECH,"ItemCount":0,"Polarized":5}]),
        serde_json::json!([{"ItemType":PISTOL,"ItemCount":-1,"Polarized":5}]),
    );
    assert_eq!(facts.rank_cap(MECH), None);
    assert_eq!(facts.rank_cap(PISTOL), None);
    let facts = decode(
        serde_json::json!([{"ItemType":PISTOL,"Polarized":5}]),
        serde_json::json!([{"ItemType":MECH,"Polarized":5}]),
    );
    assert_eq!(facts.rank_cap(MECH), None);
    assert_eq!(facts.rank_cap(PISTOL), None);
}

const SERRATION: &str = "/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod";
const VITALITY: &str = "/Lotus/Upgrades/Mods/Warframe/AvatarHealthMaxMod";

/// One `Upgrades` row: a fused copy, named in a build by its id.
fn fused_copy(id: &str, path: &str, rank: u32) -> serde_json::Value {
    serde_json::json!({
        "ItemId": {"$oid": id},
        "ItemType": path,
        "UpgradeFingerprint": format!("{{\"lvl\":{rank}}}"),
    })
}

fn decode_value(payload: &serde_json::Value) -> warframe_domain::InventorySnapshot {
    InventoryJsonDecoder::default()
        .decode(&serde_json::to_vec(payload).unwrap())
        .unwrap()
}

fn equipped(snapshot: &warframe_domain::InventorySnapshot, id: &str) -> Option<u32> {
    snapshot
        .entries()
        .iter()
        .find(|entry| entry.item.id.as_str() == id)
        .unwrap_or_else(|| panic!("no entry for {id}"))
        .equipped
}

#[test]
fn installed_copies_count_once_per_copy_on_the_row_they_belong_to() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["RawUpgrades"] = serde_json::json!([{"ItemType": SERRATION, "ItemCount": 3}]);
    payload["Upgrades"] = serde_json::json!([
        fused_copy("6889f4a4a1b2c3d4e5f60a01", SERRATION, 10),
        fused_copy("6889f4a4a1b2c3d4e5f60a02", SERRATION, 10),
        fused_copy("6889f4a4a1b2c3d4e5f60a03", SERRATION, 0),
        fused_copy("6889f4a4a1b2c3d4e5f60a04", VITALITY, 3),
    ]);
    payload["Suits"][0]["Configs"] = serde_json::json!([
        {"Upgrades": ["6889f4a4a1b2c3d4e5f60a01", {"$oid": "6889f4a4a1b2c3d4e5f60a04"}, SERRATION, "", null]},
        {"Upgrades": ["6889f4a4a1b2c3d4e5f60a01"]},
    ]);
    // Copies used only by Conclave builds are still in use.
    payload["LongGuns"][0]["Configs"] = serde_json::json!([
        {"Upgrades": ["6889f4a4a1b2c3d4e5f60a01", SERRATION],
         "PvpUpgrades": [{"$id": "6889f4a4a1b2c3d4e5f60a03"}]},
    ]);

    let snapshot = decode_value(&payload);

    // Count the raw stack once, plus the distinct rank-0 instance.
    assert_eq!(equipped(&snapshot, SERRATION), Some(2));
    assert_eq!(
        equipped(&snapshot, &format!("{SERRATION}#10")),
        Some(1),
        "one id in three slots is one copy"
    );
    assert_eq!(equipped(&snapshot, &format!("{VITALITY}#3")), Some(1));
    // Gear is in use by sitting in a loadout, which this count does not read.
    assert_eq!(
        equipped(&snapshot, "/Lotus/Powersuits/Excalibur/Excalibur"),
        None
    );
    assert_eq!(
        equipped(&snapshot, "/Lotus/Weapons/Tenno/Rifle/Braton"),
        None
    );
    // Nothing can be installed in a resource, a relic or a blueprint, so none of one is in use.
    for id in [
        "/Lotus/Types/Items/MiscItems/ArgonCrystal",
        "/Lotus/Types/Projections/LithA1Bronze",
        "/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint",
    ] {
        assert_eq!(equipped(&snapshot, id), Some(0), "{id}");
    }
}

#[test]
fn builds_on_exalted_weapons_the_parazon_and_operator_loadouts_count() {
    let requiem = "/Lotus/Upgrades/Mods/DataSpike/Potency/GainAntivirusAndSpeedOnUseMod";
    let pressure_point = "/Lotus/Upgrades/Mods/Melee/WeaponMeleeDamageMod";
    let arcane = "/Lotus/Upgrades/CosmeticEnhancers/OperatorArmour/ArmourOnOperatorMode";
    let exalted = "/Lotus/Powersuits/Excalibur/DoomSword";
    let parazon = "/Lotus/Weapons/Tenno/HackingDevices/TnHackingDevice/TnHackingDeviceWeapon";
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["RawUpgrades"] = serde_json::json!([{"ItemType": requiem, "ItemCount": 2}]);
    payload["Upgrades"] = serde_json::json!([
        fused_copy("6889f4a4a1b2c3d4e5f60a05", pressure_point, 5),
        fused_copy("6889f4a4a1b2c3d4e5f60a06", arcane, 2),
    ]);
    payload["SpecialItems"] = serde_json::json!([{
        "ItemType": exalted,
        "ItemId": {"$oid": "6889f4a4a1b2c3d4e5f60b01"},
        "Configs": [{"Upgrades": [{"$oid": "6889f4a4a1b2c3d4e5f60a05"}]}],
    }]);
    payload["DataKnives"] = serde_json::json!([{
        "ItemType": parazon,
        "Configs": [{"Upgrades": [requiem]}],
    }]);
    payload["OperatorLoadOuts"] = serde_json::json!([{
        "ItemId": {"$oid": "6889f4a4a1b2c3d4e5f60b02"},
        "Upgrades": ["6889f4a4a1b2c3d4e5f60a06"],
    }]);

    let snapshot = decode_value(&payload);

    assert_eq!(equipped(&snapshot, &format!("{pressure_point}#5")), Some(1));
    assert_eq!(equipped(&snapshot, requiem), Some(1));
    let arcane_row = snapshot
        .entries()
        .iter()
        .find(|entry| entry.item.id.as_str() == format!("{arcane}#2"))
        .unwrap();
    assert_eq!(arcane_row.item.category, Category::Arcane);
    assert_eq!(arcane_row.equipped, Some(1));
    // Read for their builds only: neither is a holding the collection lists.
    for id in [exalted, parazon] {
        assert!(
            snapshot
                .entries()
                .iter()
                .all(|entry| entry.item.id.as_str() != id),
            "{id} must not become a holding"
        );
    }
}

#[test]
fn an_unreadable_slot_or_build_changes_no_row() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["RawUpgrades"] = serde_json::json!([{"ItemType": SERRATION, "ItemCount": 2}]);
    payload["Suits"][0]["Configs"] = serde_json::json!([
        {"Upgrades": ["6889f4a4a1b2c3d4e5f60aff", 42, {"foo": 1}, ["x"], "NotAPath", SERRATION]},
        {"Upgrades": 7},
    ]);
    payload["LongGuns"][0]["Configs"] = serde_json::json!("not a list");

    let snapshot = decode_value(&payload);

    assert_eq!(equipped(&snapshot, SERRATION), Some(1));
    assert_eq!(
        equipped(&snapshot, "/Lotus/Types/Items/MiscItems/ArgonCrystal"),
        Some(0)
    );
}

#[test]
fn equip_state_stays_unknown_when_no_build_reference_resolves() {
    let base = || {
        let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
        payload["RawUpgrades"] = serde_json::json!([{"ItemType": SERRATION, "ItemCount": 2}]);
        payload
    };
    let no_configs = base();
    let mut empty_builds = base();
    // What a post-tutorial account sends.
    empty_builds["Suits"][0]["Configs"] = serde_json::json!([{}, {}, {}]);
    let mut nothing_held = base();
    nothing_held["Suits"][0]["Configs"] = serde_json::json!([
        {"Upgrades": ["6889f4a4a1b2c3d4e5f60aff", "/Lotus/Upgrades/Mods/Never/Held"]},
    ]);

    for (case, payload) in [
        ("no Configs", no_configs),
        ("empty builds", empty_builds),
        ("nothing held", nothing_held),
    ] {
        let snapshot = decode_value(&payload);
        for entry in snapshot.entries() {
            assert_eq!(entry.equipped, None, "{case}: {}", entry.item.id.as_str());
        }
    }
}

#[test]
fn installed_copies_never_exceed_the_copies_held() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["Upgrades"] = serde_json::json!([fused_copy("6889f4a4a1b2c3d4e5f60a03", VITALITY, 0)]);
    payload["Suits"][0]["Configs"] = serde_json::json!([
        {"Upgrades": ["6889f4a4a1b2c3d4e5f60a03"]},
        {"Upgrades": [VITALITY]},
    ]);

    let snapshot = decode_value(&payload);

    let vitality = snapshot
        .entries()
        .iter()
        .find(|entry| entry.item.id.as_str() == VITALITY)
        .unwrap();
    assert_eq!(vitality.quantity, 1);
    assert_eq!(vitality.equipped, Some(1));
}

#[test]
fn every_section_that_holds_a_build_is_read() {
    let equipment = [
        "Suits",
        "LongGuns",
        "Pistols",
        "Melee",
        "SpecialItems",
        "Sentinels",
        "SentinelWeapons",
        "SpaceSuits",
        "SpaceGuns",
        "SpaceMelee",
        "Hoverboards",
        "OperatorAmps",
        "Antiques",
        "MoaPets",
        "Scoops",
        "Horses",
        "DrifterGuns",
        "DrifterMelee",
        "Motorcycles",
        "CrewShips",
        "DataKnives",
        "MechSuits",
        "CrewShipHarnesses",
        "KubrowPets",
        "CrewShipWeapons",
        "CrewShipSalvagedWeapons",
        "OperatorSuits",
    ];
    let loadouts = ["OperatorLoadOuts", "AdultOperatorLoadOuts", "KahlLoadOuts"];
    let base = || {
        let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
        payload["RawUpgrades"] = serde_json::json!([{"ItemType": SERRATION, "ItemCount": 1}]);
        payload
    };
    let builds = equipment
        .into_iter()
        .map(|section| {
            let mut payload = base();
            payload[section] = serde_json::json!([{
                "ItemType": "/Lotus/Types/Game/BuildHolder",
                "Configs": [{"Upgrades": [SERRATION]}],
            }]);
            (section, payload)
        })
        .chain(loadouts.into_iter().map(|section| {
            let mut payload = base();
            payload[section] = serde_json::json!([{"Upgrades": [SERRATION]}]);
            (section, payload)
        }));

    for (section, payload) in builds {
        assert_eq!(
            equipped(&decode_value(&payload), SERRATION),
            Some(1),
            "{section}"
        );
    }
}

fn riven_payload() -> Vec<u8> {
    let unveiled = serde_json::json!({
        "compat": "/Lotus/Weapons/Tenno/Rifle/Braton", "lvl": 2,
        "buffs": [{"Tag": "WeaponCritChanceMod", "Value": 1}]
    })
    .to_string();
    let revealed =
        serde_json::json!({"challenge": {"Type": "/x/RandomizedKill", "Required": 4}}).to_string();
    serde_json::json!({
        "LastInventorySync": {"$date": {"$numberLong": "1753392000000"}},
        "Suits": [{"ItemType": "/Lotus/Powersuits/Excalibur/Excalibur"}],
        "RawUpgrades": [
            {"ItemType": "/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod", "ItemCount": 3},
            {"ItemType": "/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod"},
            {"ItemType": "/Lotus/Upgrades/Mods/Randomized/RawMeleeRandomMod", "ItemCount": 0},
            {"ItemType": "/Lotus/Upgrades/Mods/Serration", "ItemCount": 5}
        ],
        "Upgrades": [
            {"ItemType": "/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare",
             "ItemId": {"$oid": "0123456789abcdef01234567"}, "UpgradeFingerprint": unveiled},
            {"ItemType": "/Lotus/Upgrades/Mods/Randomized/LotusPistolRandomModRare",
             "UpgradeFingerprint": revealed},
            {"ItemType": "/Lotus/Upgrades/Mods/Randomized/LotusShotgunRandomModRare"},
            {"ItemType": "/Lotus/Upgrades/Mods/Serration", "UpgradeFingerprint": "{\"lvl\":4}"}
        ]
    })
    .to_string()
    .into_bytes()
}

#[test]
fn rivens_come_out_of_the_same_parse_as_the_snapshot() {
    let (snapshot, _, rivens) = InventoryJsonDecoder::default()
        .decode_all(&riven_payload())
        .expect("decodes");
    assert!(!snapshot.entries().is_empty());

    let rows = rivens.rows();
    assert_eq!(rows.len(), 3, "mods that are not rivens stay out");
    assert_eq!(
        rows[0].item_type(),
        "/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare"
    );
    assert!(
        rows[0]
            .fingerprint()
            .expect("kept")
            .contains("WeaponCritChanceMod")
    );
    assert!(rows[1].fingerprint().expect("kept").contains("challenge"));
    assert_eq!(rows[2].fingerprint(), None);

    let veiled = rivens.veiled();
    assert_eq!(
        veiled.get("/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod"),
        Some(&4),
        "stacks add up, a missing count is one"
    );
    assert_eq!(
        veiled.len(),
        1,
        "a zero count and a plain mod are not veiled rivens"
    );
}

#[test]
fn riven_holdings_never_print_their_contents() {
    let (_, _, rivens) = InventoryJsonDecoder::default()
        .decode_all(&riven_payload())
        .expect("decodes");
    let text = format!("{rivens:?}");
    assert!(
        !text.contains("WeaponCritChanceMod") && !text.contains("0123456789abcdef"),
        "{text}"
    );
    assert!(text.contains("rows: 3"), "{text}");
}

#[test]
fn a_payload_without_rivens_yields_no_holdings() {
    let (_, _, rivens) = InventoryJsonDecoder::default()
        .decode_all(&complete_payload())
        .expect("decodes");
    assert!(rivens.is_empty());
}

#[test]
fn oversized_fingerprints_are_dropped_not_kept() {
    let huge = "x".repeat(10_000);
    let payload = serde_json::json!({
        "LastInventorySync": {"$date": {"$numberLong": "1753392000000"}},
        "Suits": [{"ItemType": "/Lotus/Powersuits/Excalibur/Excalibur"}],
        "Upgrades": [{"ItemType": "/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare",
                      "UpgradeFingerprint": huge}]
    })
    .to_string();
    let (_, _, rivens) = InventoryJsonDecoder::default()
        .decode_all(payload.as_bytes())
        .expect("decodes");
    assert_eq!(rivens.rows().len(), 1);
    assert_eq!(rivens.rows()[0].fingerprint(), None);
}

#[test]
fn checklist_coverage_requires_valid_present_sections_and_xp_rows() {
    let base = serde_json::json!({
        "LastInventorySync": 1,
        "Suits": [],
        "LongGuns": [{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Braton"}],
        "MiscItems": [], "RawUpgrades": [], "Upgrades": [], "XPInfo": []
    });
    let decode = |payload: &serde_json::Value| {
        InventoryJsonDecoder::default()
            .decode_with_facts(&serde_json::to_vec(payload).unwrap())
            .unwrap()
            .1
    };
    let facts = decode(&base);
    assert!(facts.xp_complete());
    assert!(facts.checklist_absence_known(
        "/Lotus/Powersuits/Excalibur/Excalibur",
        Some(Category::Frame),
        true
    ));
    assert!(!facts.checklist_absence_known(
        "/Lotus/Types/Friendly/Pets/MoaPets/Test",
        Some(Category::Companion),
        false
    ));
    assert!(facts.checklist_absence_known(
        "/Lotus/Types/Projections/LithA1Bronze",
        Some(Category::Relic),
        false
    ));
    assert!(facts.checklist_absence_known(
        "/Lotus/Types/Game/Projections/T1VoidProjectionAxiA1Bronze",
        Some(Category::Relic),
        false
    ));
    assert!(!facts.checklist_absence_known(
        "/Lotus/Types/Game/Projections/T1VoidProjectionAxiA1Bronze",
        Some(Category::Resource),
        false
    ));
    assert!(facts.checklist_absence_known(
        "/Lotus/Upgrades/Mods/Rifle/Test",
        Some(Category::Mod),
        false
    ));
    for invalid in [
        serde_json::Value::Null,
        serde_json::json!({}),
        serde_json::json!([{"ItemType":null,"XP":2}]),
        serde_json::json!([{"ItemType":"/Lotus/Powersuits/Test/Test"}]),
    ] {
        let mut payload = base.clone();
        payload["XPInfo"] = invalid;
        assert!(!decode(&payload).xp_complete());
    }
    let mut missing = base.clone();
    missing.as_object_mut().unwrap().remove("XPInfo");
    missing.as_object_mut().unwrap().remove("Suits");
    let facts = decode(&missing);
    assert!(!facts.xp_complete());
    assert!(!facts.checklist_absence_known(
        "/Lotus/Powersuits/Excalibur/Excalibur",
        Some(Category::Frame),
        true
    ));
    let mut invalid = base;
    invalid["Suits"] = serde_json::json!([{"ItemType":null}]);
    invalid["MiscItems"] = serde_json::json!([{"ItemType":null}]);
    invalid["Upgrades"] = serde_json::json!([{"ItemType":null}]);
    let facts = decode(&invalid);
    assert!(!facts.checklist_absence_known(
        "/Lotus/Powersuits/Excalibur/Excalibur",
        Some(Category::Frame),
        true
    ));
    assert!(!facts.checklist_absence_known(
        "/Lotus/Upgrades/Mods/Rifle/Test",
        Some(Category::Mod),
        false
    ));
    assert!(!facts.checklist_absence_known(
        "/Lotus/Types/Game/Projections/T1VoidProjectionAxiA1Bronze",
        Some(Category::Relic),
        false
    ));
}

#[test]
fn dropped_overflow_entries_invalidate_only_their_family_coverage() {
    let relic = "/Lotus/Types/Game/Projections/T1VoidProjectionAxiA1Bronze";
    let mod_path = "/Lotus/Upgrades/Mods/Rifle/Test";
    let payload = serde_json::json!({
        "LastInventorySync":1,
        "Suits":[],
        "LongGuns":[{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Braton"}],
        "MiscItems":[{"ItemType":relic,"ItemCount":4294967295u64}, {"ItemType":relic,"ItemCount":1}],
        "RawUpgrades":[{"ItemType":mod_path,"ItemCount":4294967296u64}],
        "Upgrades":[], "XPInfo":[]
    });
    let (snapshot, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    assert!(
        !snapshot
            .entries()
            .iter()
            .any(|entry| entry.item.id.as_str() == relic || entry.item.id.as_str() == mod_path)
    );
    assert!(!facts.checklist_absence_known(relic, Some(Category::Relic), false));
    assert!(!facts.checklist_absence_known(mod_path, Some(Category::Mod), false));
    assert!(facts.checklist_absence_known(
        "/Lotus/Powersuits/Excalibur/Excalibur",
        Some(Category::Frame),
        true
    ));
    assert!(facts.xp_complete());
}

#[test]
fn tracked_prime_parts_require_all_three_well_formed_inventory_sections() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    let decode = |payload: &serde_json::Value| {
        InventoryJsonDecoder::default()
            .decode_with_facts(payload.to_string().as_bytes())
            .unwrap()
            .1
    };
    assert!(decode(&payload).prime_parts_complete());
    for section in ["MiscItems", "Recipes", "PendingRecipes"] {
        let original = payload[section].clone();
        payload[section] = serde_json::json!([{"ItemType":null}]);
        assert!(
            !decode(&payload).prime_parts_complete(),
            "{section} malformed"
        );
        payload.as_object_mut().unwrap().remove(section);
        assert!(!decode(&payload).prime_parts_complete(), "{section} absent");
        payload[section] = original;
    }
    let mut overflow = payload.clone();
    overflow["PendingRecipes"] = serde_json::json!([
        {"ItemType":"/Lotus/Types/Recipes/TestPrimeBlueprint","ItemCount":4294967295_u64},
        {"ItemType":"/Lotus/Types/Recipes/TestPrimeBlueprint","ItemCount":1}
    ]);
    let facts = decode(&overflow);
    assert!(!facts.pending_complete());
    assert!(!facts.prime_parts_complete());
    assert_eq!(
        facts.pending("/Lotus/Types/Recipes/TestPrimeBlueprint"),
        u32::MAX
    );
    for section in ["MiscItems", "Recipes"] {
        let mut overflow = payload.clone();
        overflow[section] = serde_json::json!([
            {"ItemType":"/Lotus/Types/Recipes/TestPrimeBlueprint","ItemCount":4294967295_u64},
            {"ItemType":"/Lotus/Types/Recipes/TestPrimeBlueprint","ItemCount":1}
        ]);
        assert!(
            !decode(&overflow).prime_parts_complete(),
            "{section} overflow"
        );
    }
}

#[test]
fn foundry_path_evidence_tracks_invalid_rows_and_legacy_snapshots() {
    const GOOD: &str = "/Lotus/Items/Good";
    const BAD: &str = "/Lotus/Items/Bad";
    const ABSENT: &str = "/Lotus/Items/Absent";
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["MiscItems"] = serde_json::json!([
        {"ItemType":GOOD,"ItemCount":2},
        {"ItemType":BAD,"ItemCount":-1},
        {"ItemType":BAD,"ItemCount":1}
    ]);
    let decode = |value: &serde_json::Value| {
        InventoryJsonDecoder::default()
            .decode_with_facts(value.to_string().as_bytes())
            .unwrap()
            .1
    };
    let facts = decode(&payload);
    assert!(!facts.misc_stacks_complete());
    assert_eq!(facts.foundry_count("MiscItems", GOOD), Some((2, true)));
    assert_eq!(facts.foundry_count("MiscItems", BAD), Some((1, false)));
    assert_eq!(facts.foundry_count("MiscItems", ABSENT), Some((0, true)));
    let saved = facts.encode_snapshot().unwrap();
    let mut restored = MasteryFacts::decode_snapshot(&saved).unwrap();
    restored
        .apply_modular_equipment(&facts.encode_modular_equipment().unwrap())
        .unwrap();
    assert_eq!(restored, facts);
    let mut legacy: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    legacy.as_object_mut().unwrap().remove("foundry");
    let legacy = MasteryFacts::decode_snapshot(&serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert_eq!(legacy.foundry_count("MiscItems", GOOD), None);
    assert!(!legacy.misc_stacks_complete());
    let encoded: serde_json::Value =
        serde_json::from_slice(&legacy.encode_snapshot().unwrap()).unwrap();
    assert!(encoded.get("foundry").is_none());
    payload["MiscItems"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"ItemType":null}));
    assert_eq!(
        decode(&payload).foundry_count("MiscItems", ABSENT),
        Some((0, false))
    );
    payload["MiscItems"] = serde_json::json!([]);
    assert_eq!(
        decode(&payload).foundry_count("MiscItems", ABSENT),
        Some((0, true))
    );
    payload.as_object_mut().unwrap().remove("MiscItems");
    assert_eq!(
        decode(&payload).foundry_count("MiscItems", ABSENT),
        Some((0, false))
    );
    payload["MiscItems"] = serde_json::json!([
        {"ItemType":BAD,"ItemCount":u32::MAX}, {"ItemType":BAD,"ItemCount":1}
    ]);
    let overflow = decode(&payload);
    assert_eq!(
        overflow.foundry_count("MiscItems", BAD),
        Some((u32::MAX, false))
    );
    assert_eq!(overflow.foundry_count("MiscItems", ABSENT), Some((0, true)));
}

#[test]
fn riven_coverage_requires_both_valid_sections_and_retains_observations() {
    let mut base = serde_json::json!({
        "LastInventorySync": 1,
        "Suits": [{"ItemType":"/Lotus/Powersuits/Excalibur/Excalibur"}],
        "Upgrades": [], "RawUpgrades": []
    });
    let decode = |value: &serde_json::Value| {
        InventoryJsonDecoder::default()
            .decode_all(value.to_string().as_bytes())
            .unwrap()
            .2
    };
    let empty = decode(&base);
    assert!(empty.complete() && empty.is_empty());
    base.as_object_mut().unwrap().remove("Upgrades");
    assert!(!decode(&base).complete());
    base["Upgrades"] =
        serde_json::json!([{"ItemType":"/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare"}]);
    base["RawUpgrades"] = serde_json::json!({});
    let partial = decode(&base);
    assert!(!partial.complete());
    assert_eq!(partial.rows().len(), 1);
    base["RawUpgrades"] = serde_json::json!([
        {"ItemType":"/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod", "ItemCount":"invalid"}
    ]);
    let malformed = decode(&base);
    assert!(!malformed.complete());
    assert!(malformed.veiled().is_empty());
    base["RawUpgrades"] = serde_json::json!([
        {"ItemType":"/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod", "ItemCount":4294967295u64},
        {"ItemType":"/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod", "ItemCount":1}
    ]);
    assert!(!decode(&base).complete());
    base["RawUpgrades"] = serde_json::json!([]);
    base["Upgrades"][0]["UpgradeFingerprint"] = serde_json::json!("x".repeat(4097));
    assert!(!decode(&base).complete());
    base["Upgrades"] = serde_json::json!(vec![
        serde_json::json!({"ItemType":"/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare"});
        10_001
    ]);
    let clipped = decode(&base);
    assert_eq!(clipped.rows().len(), 10_000);
    assert!(!clipped.complete());
}

fn tradable(snapshot: &warframe_domain::InventorySnapshot, id: &str) -> Option<u32> {
    snapshot
        .entries()
        .iter()
        .find(|entry| entry.item.id.as_str() == id)
        .unwrap_or_else(|| panic!("no entry for {id}"))
        .tradable_copies
}

#[test]
fn gear_counts_only_the_copies_still_as_issued() {
    const SHADE: &str = "/Lotus/Types/Sentinels/SentinelTypes/PrismaShade";
    const BURST_LASER: &str = "/Lotus/Types/Sentinels/SentinelWeapons/PrismaBurstLaser";
    const SHEDU: &str = "/Lotus/Weapons/Tenno/Rifle/Shedu";
    const SUNIKA: &str = "/Lotus/Types/Game/KubrowPet/SunikaKubrowPetPowerSuit";
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["Sentinels"] = serde_json::json!([
        {"ItemType": SHADE, "XP": 0},
        {"ItemType": SHADE, "XP": 1200},
        {"ItemType": SHADE, "Polarized": 1, "XP": 0},
        {"ItemType": SHADE, "Features": 1},
        {"ItemType": SHADE, "Features": 2},
        {"ItemType": SHADE},
    ]);
    payload["SentinelWeapons"] = serde_json::json!([{"ItemType": BURST_LASER, "XP": 0}]);
    payload["LongGuns"] = serde_json::json!([
        {"ItemType": SHEDU, "ModularParts": ["/Lotus/Weapons/Part"]},
        {"ItemType": SHEDU, "ModularParts": []},
        {"ItemType": SHEDU, "FocusLens": "/Lotus/Upgrades/Focus/Lens"},
    ]);
    payload["KubrowPets"] = serde_json::json!([{"ItemType": SUNIKA}]);
    payload["Suits"] = serde_json::json!([{"ItemType": "/Lotus/Powersuits/Excalibur/Excalibur"}]);

    let snapshot = decode_value(&payload);

    let shade = snapshot
        .entries()
        .iter()
        .find(|entry| entry.item.id.as_str() == SHADE)
        .unwrap();
    assert_eq!((shade.quantity, shade.tradable_copies), (6, Some(2)));
    assert_eq!(
        tradable(&snapshot, SHEDU),
        Some(1),
        "an empty parts list is no parts; a lens or parts is not tradable"
    );
    assert_eq!(tradable(&snapshot, BURST_LASER), Some(1));
    assert_eq!(
        tradable(&snapshot, SUNIKA),
        Some(0),
        "a live companion is never tradable as it is"
    );
    assert_eq!(
        tradable(&snapshot, "/Lotus/Powersuits/Excalibur/Excalibur"),
        Some(1)
    );
    // Stackable holdings have no per-copy restriction.
    assert_eq!(
        tradable(&snapshot, "/Lotus/Types/Items/MiscItems/ArgonCrystal"),
        None
    );
}

#[test]
fn only_counted_riven_stacks_are_veiled_and_a_rolled_copy_never_is() {
    const RIVEN: &str = "/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare";
    let rolled = serde_json::json!({"compat": "/x", "lvl": 2, "buffs": [{"Tag": "T", "Value": 1}]})
        .to_string();
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["Upgrades"] = serde_json::json!([
        {"ItemType": RIVEN, "UpgradeFingerprint": rolled},
        {"ItemType": RIVEN, "UpgradeFingerprint": "{\"buffs\":[{\"Tag\":\"T\",\"Value\":1}]}"},
    ]);
    // Only rolled copies: they share the path with the veiled listing but none is veiled.
    let snapshot = decode_value(&payload);
    assert_eq!(snapshot_quantity(&snapshot, RIVEN), 1);
    assert_eq!(tradable(&snapshot, RIVEN), Some(0));
    assert_eq!(tradable(&snapshot, &format!("{RIVEN}#2")), None);

    // A veiled stack beside them keeps its own count.
    payload["RawUpgrades"] = serde_json::json!([{"ItemType": RIVEN, "ItemCount": 2}]);
    let snapshot = decode_value(&payload);
    assert_eq!(snapshot_quantity(&snapshot, RIVEN), 3);
    assert_eq!(tradable(&snapshot, RIVEN), Some(2));
}

fn snapshot_quantity(snapshot: &warframe_domain::InventorySnapshot, id: &str) -> u32 {
    snapshot
        .entries()
        .iter()
        .find(|entry| entry.item.id.as_str() == id)
        .unwrap_or_else(|| panic!("no entry for {id}"))
        .quantity
}

#[test]
fn modular_companions_and_kdrives_keep_independent_assembled_evidence() {
    const MOA: &str = "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/MoaPetHeadLambeo";
    const HOUND: &str = "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetParts/ZanukaPetPartHeadB";
    const DECK: &str = "/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardCorpusA/HoverboardCorpusADeck";
    const OTHER: &str = "/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardCorpusB/HoverboardCorpusBDeck";
    let payload = serde_json::json!({"LastInventorySync":1,
        "MoaPets":[
          {"ItemType":"/Lotus/Types/Friendly/Pets/MoaPets/MoaPetPowerSuit","ModularParts":[MOA]},
          {"ItemType":"/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetBPowerSuit","ModularParts":[HOUND]}],
        "Hoverboards":[{"ItemType":"/Lotus/Types/Vehicles/Hoverboard/HoverboardSuit","ModularParts":[DECK]}],
        "MiscItems":[{"ItemType":OTHER,"ItemCount":5}], "XPInfo":[{"ItemType":OTHER,"XP":900000}]
    });
    let (_, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    for path in [MOA, HOUND, DECK] {
        assert_eq!(facts.modular_equipment_count(path), Some((1, true)));
    }
    assert_eq!(facts.modular_equipment_count(OTHER), Some((0, true)));
    let encoded = facts.encode_snapshot().unwrap();
    let value: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
    assert!(value.get("modular_companion").is_none());
    assert!(value.get("modular_kdrive").is_none());
    let mut restored = MasteryFacts::decode_snapshot(&encoded).unwrap();
    restored
        .apply_modular_equipment(&facts.encode_modular_equipment().unwrap())
        .unwrap();
    assert_eq!(restored.modular_equipment_count(HOUND), Some((1, true)));
    assert_eq!(restored.modular_equipment_count(DECK), Some((1, true)));
    assert!(restored.apply_modular_equipment(b"{bad").is_none());
    assert_eq!(restored.modular_equipment_count(DECK), Some((1, true)));
    let old = MasteryFacts::decode_snapshot(&facts.encode_legacy_snapshot().unwrap()).unwrap();
    assert_eq!(old.modular_equipment_count(MOA), None);
    assert_eq!(old.modular_equipment_count(DECK), None);
    let partial = serde_json::json!({"LastInventorySync":1,
        "MoaPets":[{"ItemType":"/Lotus/Types/Friendly/Pets/MoaPets/MoaPetPowerSuit","ModularParts":[]}], "Hoverboards":[], "MiscItems":[{"ItemType":OTHER}]});
    let (_, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(&serde_json::to_vec(&partial).unwrap())
        .unwrap();
    assert_eq!(facts.modular_equipment_count(MOA), Some((0, false)));
    assert_eq!(facts.modular_equipment_count(DECK), Some((0, true)));
    let mixed = serde_json::json!({"LastInventorySync":1,
        "MoaPets":[{"ItemType":"/Lotus/Types/Friendly/Pets/MoaPets/MoaPetPowerSuit","ModularParts":[MOA,HOUND]},
          {"ItemType":"/Lotus/Types/Friendly/Pets/MoaPets/MoaPetPowerSuit","ModularParts":[HOUND]}],
        "Hoverboards":[{"ItemType":"/Lotus/Types/Vehicles/Hoverboard/UnrecognizedSuit","ModularParts":[DECK]}], "MiscItems":[{"ItemType":OTHER}]});
    let (_, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(&serde_json::to_vec(&mixed).unwrap())
        .unwrap();
    assert_eq!(facts.modular_equipment_count(HOUND), Some((0, false)));
    assert_eq!(facts.modular_equipment_count(MOA), Some((0, false)));
    assert_eq!(facts.modular_equipment_count(DECK), Some((0, false)));
}

#[test]
fn official_resource_names_resolve_held_unknowns_without_promoting_them() {
    let mut catalog = CatalogIndex::default();
    let frames = br#"{"ExportWarframes":[{"uniqueName":"/Lotus/Powersuits/X","name":"Frame","productCategory":"Suits"}]}"#;
    let weapons = br#"{"ExportWeapons":[{"uniqueName":"/Lotus/Weapons/X","name":"Weapon","productCategory":"LongGuns"}]}"#;
    let resources = br#"{"ExportResources":[
        {"uniqueName":"/Lotus/Types/Future/Something","name":"Future Token"},
        {"uniqueName":"/Lotus/Types/Future/Ambiguous","name":"First"},
        {"uniqueName":"/Lotus/Types/Future/Ambiguous","name":"Second"}
    ]}"#;
    catalog
        .merge_public_exports(frames, weapons, resources)
        .unwrap();
    assert_eq!(
        catalog.public_item_name("/Lotus/Types/Future/Something"),
        Some("Future Token")
    );
    assert_eq!(
        catalog.public_item_name("/Lotus/Types/Future/Ambiguous"),
        None
    );
    assert!(catalog.resolve("/Lotus/Types/Future/Something").is_none());
    let payload = br#"{"LastInventorySync":1,"MiscItems":[{"ItemType":"/Lotus/Types/Future/Something","ItemCount":2}]}"#;
    let snapshot = InventoryJsonDecoder::with_catalog(&catalog)
        .decode(payload)
        .unwrap();
    assert_eq!(snapshot.entries()[0].item.name, "Future Token");
    assert_eq!(snapshot.entries()[0].quantity, 2);
}
