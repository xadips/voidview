use super::*;
use riven::{Base, RivenClass};
use std::collections::BTreeMap;

#[test]
fn rank_zero_launcher_preview_uses_rifle_bases_and_primary_sheet() {
    let path = "/Lotus/Weapons/ClanTech/Bio/BioWeapon";
    let percent = Base {
        value: 0.01,
        unit: Unit::Percent,
        reverse: false,
    };
    let data = RivenExport {
        affixes: BTreeMap::new(),
        classes: BTreeMap::from([(
            RivenClass::Rifle,
            BTreeMap::from([
                ("WeaponFireIterationsMod".into(), percent),
                ("WeaponFreezeDamageMod".into(), percent),
                (
                    "WeaponPunctureDepthMod".into(),
                    Base {
                        value: 0.03,
                        unit: Unit::Flat,
                        ..percent
                    },
                ),
                (
                    "WeaponRecoilReductionMod".into(),
                    Base {
                        value: -0.01,
                        ..percent
                    },
                ),
            ]),
        )]),
        weapons: BTreeMap::from([(
            path.into(),
            riven::Weapon {
                name: "Torid".into(),
                category: "LongGuns".into(),
                attenuation: Some(1.2),
            },
        )]),
    };
    let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(
        br#"[{"uniqueName":"/Lotus/Weapons/ClanTech/Bio/BioWeapon","name":"Torid","type":"Launcher","category":"Primary"}]"#,
    ).unwrap();
    let sheet = riven::Sheet::parse([(
        riven::SheetTab::Primary,
        "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\ntorid,CD/MS/DMG/CC/FR CORRO/VIRAL/SDMG,ZOOM/REC/MAG,\n",
    )]).unwrap();
    let text =
        "Torid Sati-lexido\n+11.3% Multishot\n+10.1% Cold\n+0.3 Punch Through\n+9.1% Weapon Recoil";
    let mut preview = project(text, Some(0), true, Some(&data), Some(&catalog)).unwrap();
    assert!(preview.complete);
    assert_eq!(preview.rank, Some(0));
    assert_eq!(preview.stats.len(), 4);
    assert!(
        preview.stats.iter().any(|stat| stat.grade.is_some()),
        "{:?}",
        preview.stats
    );
    apply_verdict(&mut preview, Some(&data), Some(&catalog), Some(&sheet));
    assert!(preview.verdict.is_some());
    let verdict = preview.verdict.clone();
    assert_eq!(preview.stats[0].printed.text, "+11.3% Multishot");
    assert!((preview.stats[0].printed.half_step - 0.05).abs() < 1e-9);
    // Presentation text can change without changing the OCR evidence used for advice.
    preview.stats[0].text = "display text".into();
    apply_verdict(&mut preview, Some(&data), Some(&catalog), Some(&sheet));
    assert_eq!(preview.verdict, verdict);

    // The export's LongGuns category alone is not evidence of the Riven class.
    for subtype in ["Unknown", "Shotgun"] {
        let json = format!(
            r#"[{{"uniqueName":"{path}","name":"Torid","type":"{subtype}","category":"Primary"}}]"#
        );
        let decoy = warframe_acquisition::CatalogIndex::from_wfcd_json(json.as_bytes()).unwrap();
        let mut preview = project(text, Some(0), true, Some(&data), Some(&decoy)).unwrap();
        assert!(preview.stats.iter().all(|stat| stat.grade.is_none()));
        apply_verdict(&mut preview, Some(&data), Some(&decoy), Some(&sheet));
        assert_eq!(preview.verdict, None);
    }
}

#[test]
fn companion_weapon_never_uses_a_fallback_primary_sheet_row() {
    let weapon = riven::Weapon {
        name: "Example Sentinel".into(),
        category: "SentinelWeapons".into(),
        attenuation: None,
    };
    let csv = "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nExample Sentinel,CD MS,ZOOM,\n";
    let primary = riven::Sheet::parse([(riven::SheetTab::Primary, csv)]).unwrap();
    let entry = primary
        .lookup(
            &weapon.name,
            riven::RivenClass::Rifle,
            Some(&weapon.category),
        )
        .unwrap();
    assert!(!expected_sheet_entry(
        &weapon,
        riven::RivenClass::Rifle,
        entry
    ));
    let companion = riven::Sheet::parse([(riven::SheetTab::Companion, csv)]).unwrap();
    let entry = companion
        .lookup(
            &weapon.name,
            riven::RivenClass::Rifle,
            Some(&weapon.category),
        )
        .unwrap();
    assert!(expected_sheet_entry(
        &weapon,
        riven::RivenClass::Rifle,
        entry
    ));
}
