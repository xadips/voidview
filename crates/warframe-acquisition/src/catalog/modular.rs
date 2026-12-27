/// Publicly identified mastery-granting Kitgun chambers.
pub fn is_kitgun_chamber(path: &str) -> bool {
    matches!(
        path,
        "/Lotus/Weapons/SolarisUnited/Secondary/SUModularSecondarySet1/Barrel/SUModularSecondaryBarrelAPart"
            | "/Lotus/Weapons/SolarisUnited/Secondary/SUModularSecondarySet1/Barrel/SUModularSecondaryBarrelBPart"
            | "/Lotus/Weapons/SolarisUnited/Secondary/SUModularSecondarySet1/Barrel/SUModularSecondaryBarrelCPart"
            | "/Lotus/Weapons/SolarisUnited/Secondary/SUModularSecondarySet1/Barrel/SUModularSecondaryBarrelDPart"
            | "/Lotus/Weapons/Infested/Pistols/InfKitGun/Barrels/InfBarrelEgg/InfModularBarrelEggPart"
            | "/Lotus/Weapons/Infested/Pistols/InfKitGun/Barrels/InfBarrelBeam/InfModularBarrelBeamPart"
    )
}

pub(super) fn is_amp_auxiliary_part(path: &str) -> bool {
    matches!(
        path,
        "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set2/Grip/SentAmpSet2GripPartA"
            | "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Grip/CorpAmpSet1GripPartC"
            | "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/SentAmpSet1GripPartA"
            | "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Chassis/CorpAmpSet1ChassisPartB"
            | "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Chassis/CorpAmpSet1ChassisPartA"
            | "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/SentAmpSet1GripPartB"
            | "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Chassis/SentAmpSet1ChassisPartC"
            | "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Grip/SentAmpSet1GripPartC"
            | "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Chassis/SentAmpSet1ChassisPartA"
            | "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set2/Chassis/SentAmpSet2ChassisPartA"
            | "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Grip/CorpAmpSet1GripPartB"
            | "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Chassis/CorpAmpSet1ChassisPartC"
            | "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Chassis/SentAmpSet1ChassisPartB"
            | "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Grip/CorpAmpSet1GripPartA"
    )
}

/// Publicly identified modular Amp prisms. Prebuilt Amps keep their own identities.
pub fn is_amp_prism(path: &str) -> bool {
    matches!(
        path,
        "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Barrel/SentAmpSet1BarrelPartA"
            | "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Barrel/SentAmpSet1BarrelPartB"
            | "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Barrel/SentAmpSet1BarrelPartC"
            | "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set2/Barrel/SentAmpSet2BarrelPartA"
            | "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Barrel/CorpAmpSet1BarrelPartA"
            | "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Barrel/CorpAmpSet1BarrelPartB"
            | "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Barrel/CorpAmpSet1BarrelPartC"
    )
}

/// Mastery identities for modular companions and K-Drives.
pub(crate) fn is_modular_companion_part(path: &str) -> bool {
    matches!(
        path,
        "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/MoaPetHeadLambeo"
            | "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/MoaPetHeadMelee"
            | "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/MoaPetHeadOloro"
            | "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/MoaPetHeadPara"
            | "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetParts/ZanukaPetPartHeadA"
            | "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetParts/ZanukaPetPartHeadB"
            | "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetParts/ZanukaPetPartHeadC"
    )
}

pub(crate) fn is_modular_kdrive_part(path: &str) -> bool {
    matches!(
        path,
        "/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardSolarisA/HoverboardSolarisADeck"
            | "/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardCorpusA/HoverboardCorpusADeck"
            | "/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardCorpusB/HoverboardCorpusBDeck"
            | "/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardCorpusC/HoverboardCorpusCDeck"
            | "/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardInfestedB/HoverboardInfestedBDeck"
    )
}

/// Whether a path identifies the mastery-granting part of assembled modular equipment.
pub fn is_modular_mastery_part(path: &str) -> bool {
    super::canonical_zaw_strike(path).is_some()
        || is_kitgun_chamber(path)
        || is_amp_prism(path)
        || is_modular_companion_part(path)
        || is_modular_kdrive_part(path)
}

pub(super) fn is_auxiliary_equipment_part(path: &str) -> bool {
    [
        "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/",
        "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetParts/",
        "/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix))
        && !path.ends_with("Blueprint")
        && !is_modular_companion_part(path)
        && !is_modular_kdrive_part(path)
}

pub(crate) fn is_modular_equipment_base(path: &str) -> bool {
    matches!(
        path,
        "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetPowerSuit"
            | "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetPowerSuit"
            | "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetAPowerSuit"
            | "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetBPowerSuit"
            | "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetCPowerSuit"
            | "/Lotus/Types/Vehicles/Hoverboard/HoverboardSuit"
    )
}
