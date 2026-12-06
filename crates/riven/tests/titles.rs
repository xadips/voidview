use riven::{Context, Riven, RivenClass, RivenExport, analyze, parse};
use serde_json::json;

fn export() -> RivenExport {
    let entries = [
        ("WeaponCritDamageMod", "acri", "tis"),
        ("WeaponMeleeDamageMod", "visi", "ata"),
        ("ComboDurationMod", "tempi", "nem"),
        ("WeaponMeleeFactionDamageGrineer", "argi", "con"),
        ("WeaponFireDamageMod", "igni", "pha"),
        ("WeaponGasDamageMod", "cali", "fel"),
    ]
    .into_iter()
    .map(|(tag, prefix, suffix)| {
        json!({
            "tag": tag, "prefixTag": prefix, "suffixTag": suffix,
            "upgradeValues": [{"value": 0.01, "locTag": "|val|%"}]
        })
    })
    .collect::<Vec<_>>();
    let upgrades = json!({"ExportUpgrades":[{"uniqueName":RivenClass::Melee.item_type(),"upgradeEntries":entries}]});
    let weapons = json!({"ExportWeapons":[{"uniqueName":"/weapon","name":"Ether Daggers","omegaAttenuation":1.0,"productCategory":"Melee"}]});
    RivenExport::parse(
        upgrades.to_string().as_bytes(),
        weapons.to_string().as_bytes(),
    )
    .unwrap()
}

fn grade(
    export: Option<&RivenExport>,
    buffs: &[(&str, u32)],
    curses: &[(&str, u32)],
) -> riven::Graded {
    let stats = |entries: &[(&str, u32)]| {
        entries
            .iter()
            .map(|(tag, value)| json!({"Tag":tag,"Value":value}))
            .collect::<Vec<_>>()
    };
    let text = json!({"compat":"/weapon","lvl":8,"pol":"AP_TACTIC","buffs":stats(buffs),"curses":stats(curses)}).to_string();
    let Riven::Unveiled(riven) = parse(RivenClass::Melee.item_type(), Some(&text)).unwrap() else {
        panic!("unveiled")
    };
    analyze(
        &riven,
        &Context {
            export,
            sheet: None,
        },
    )
}

#[test]
fn names_use_roll_order_not_print_order_and_ignore_curses() {
    // Scrubbed comparison.png has Acri-tempiata and Argipha with different displayed row order.
    let export = export();
    let three = grade(
        Some(&export),
        &[
            ("WeaponMeleeDamageMod", 400),
            ("ComboDurationMod", 700),
            ("WeaponCritDamageMod", 900),
        ],
        &[("WeaponMeleeComboPointsOnHitMod", 999)],
    );
    assert_eq!(three.title_affix.as_deref(), Some("Acri-tempiata"));
    let two = grade(
        Some(&export),
        &[
            ("WeaponFireDamageMod", 400),
            ("WeaponMeleeFactionDamageGrineer", 700),
        ],
        &[("WeaponFactionDamageInfested", 900)],
    );
    assert_eq!(two.title_affix.as_deref(), Some("Argipha"));
}

#[test]
fn legacy_and_ambiguous_data_do_not_invent_names() {
    let export = export();
    let mut cached = serde_json::to_value(&export).unwrap();
    cached.as_object_mut().unwrap().remove("affixes");
    let legacy: RivenExport = serde_json::from_value(cached).unwrap();
    let distinct = [("WeaponCritDamageMod", 900), ("WeaponMeleeDamageMod", 700)];
    let legacy_grade = grade(Some(&legacy), &distinct, &[]);
    let refreshed_grade = grade(Some(&export), &distinct, &[]);
    assert_eq!(legacy_grade.title_affix, None);
    assert_eq!(legacy_grade.stats, refreshed_grade.stats);
    assert_eq!(legacy_grade.roll_grade, refreshed_grade.roll_grade);
    assert_eq!(grade(None, &distinct, &[]).title_affix, None);
    let mut unknown_weapon = export.clone();
    unknown_weapon.weapons.clear();
    assert_eq!(
        grade(Some(&unknown_weapon), &distinct, &[]).title_affix,
        None
    );
    let mut bad_fragments = export.clone();
    bad_fragments
        .affixes
        .get_mut(&RivenClass::Melee)
        .unwrap()
        .get_mut("WeaponCritDamageMod")
        .unwrap()
        .prefix = "é".into();
    assert_eq!(
        grade(Some(&bad_fragments), &distinct, &[]).title_affix,
        None
    );
    assert_eq!(
        grade(
            Some(&export),
            &[
                ("WeaponCritDamageMod", u32::MAX),
                ("WeaponMeleeDamageMod", 700)
            ],
            &[]
        )
        .title_affix,
        None
    );
    assert_eq!(
        grade(Some(&export), &distinct, &[("x", 10), ("y", 20)]).title_affix,
        None
    );
    assert_eq!(
        grade(Some(&export), &distinct, &[("WeaponCritDamageMod", 10)]).title_affix,
        None
    );
    assert_eq!(
        grade(Some(&export), &distinct, &[("WeaponGasDamageMod", 100)]).title_affix,
        None
    );
    assert_eq!(
        grade(
            Some(&export),
            &[("WeaponCritDamageMod", 900), ("WeaponMeleeDamageMod", 900)],
            &[]
        )
        .title_affix,
        None
    );
    assert_eq!(
        grade(
            Some(&export),
            &[("WeaponCritDamageMod", 900), ("WeaponCritDamageMod", 700)],
            &[]
        )
        .title_affix,
        None
    );
    assert_eq!(
        grade(
            Some(&export),
            &[("WeaponCritDamageMod", 900), ("unknown", 700)],
            &[]
        )
        .title_affix,
        None
    );
    assert_eq!(
        grade(
            Some(&export),
            &[("WeaponCritDamageMod", 900), ("WeaponGasDamageMod", 700)],
            &[]
        )
        .title_affix,
        None
    );
    assert_eq!(
        grade(Some(&export), &[("WeaponCritDamageMod", 900)], &[]).title_affix,
        None
    );
}

#[test]
fn malformed_rank_keeps_roll_grades_and_max_values_without_current_values() {
    let export = export();
    for rank in [json!(9), json!("bad"), json!(null), json!(-1)] {
        let fingerprint = json!({"compat":"/weapon", "lvl":rank,
            "buffs":[{"Tag":"WeaponCritDamageMod","Value":900}, {"Tag":"WeaponMeleeDamageMod","Value":700}]}).to_string();
        let Riven::Unveiled(riven) =
            parse(RivenClass::Melee.item_type(), Some(&fingerprint)).unwrap()
        else {
            panic!("unveiled")
        };
        let graded = analyze(
            &riven,
            &Context {
                export: Some(&export),
                sheet: None,
            },
        );
        assert_eq!(graded.rank, None);
        assert!(
            graded
                .stats
                .iter()
                .all(|stat| stat.displayed.is_none() && stat.at_max_rank.is_some())
        );
        assert_eq!(graded.stats.len(), 2);
    }
}
