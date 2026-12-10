use super::*;

fn laetum_data() -> RivenExport {
    let mut data = dual_data();
    data.weapons.clear();
    data.weapons.insert(
        "/Lotus/Laetum".into(),
        riven::Weapon {
            name: "Laetum".into(),
            category: "Pistols".into(),
            attenuation: Some(1.0),
        },
    );
    data.affixes.insert(
        RivenClass::Pistol,
        BTreeMap::from([
            (
                "heat".into(),
                riven::export::Affixes {
                    prefix: "igni".into(),
                    suffix: "pha".into(),
                },
            ),
            (
                "infested".into(),
                riven::export::Affixes {
                    prefix: "pura".into(),
                    suffix: "ada".into(),
                },
            ),
        ]),
    );
    data
}

#[test]
fn requires_models_tight_title_repairs_high_confidence_degraded_suffix_without_changing_body() {
    let Some(mut engine) = model() else { return };
    let (width, height, rgba) = fixture(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/laetum.png"
    ));
    let image = ImageView::new(
        width,
        height,
        width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let riven_preview::Observation::Present { located, mut text } =
        riven_preview::read_unless(engine.as_mut(), image, Interface::Full, || false).unwrap()
    else {
        panic!("missing preview")
    };
    let data = laetum_data();
    text = retry::repair_unless(&image, &located, text, engine.as_mut(), Some(&data), || {
        false
    })
    .unwrap();
    text = riven_preview::remove_off_band_noise(&image, &located, text);
    let (_, prefix) = riven_preview::tight_title_bands(&image, &located, &text)
        .unwrap_or_else(|| panic!("{}", text.text()));
    let body = text.lines[prefix..].to_vec();
    let mut same_but_weak = text.clone();
    same_but_weak.lines[0].words[1].text = "Igniada".into();
    same_but_weak.lines[0].words[1].confidence = 0.55;
    let same_repaired = tight_title::repair_unless(
        &image,
        &located,
        same_but_weak,
        engine.as_mut(),
        Some(&data),
        (&Default::default(), None),
        || false,
    )
    .unwrap();
    assert!(same_repaired.lines[0].words[1].confidence >= 0.90);
    let mut valid_but_weak = text.clone();
    valid_but_weak.lines[0].words[1].text = "Purapha".into();
    valid_but_weak.lines[0].words[1].confidence = 0.55;
    assert_eq!(
        tight_title::repair_unless(
            &image,
            &located,
            valid_but_weak.clone(),
            engine.as_mut(),
            Some(&data),
            (&Default::default(), None),
            || false
        ),
        Some(valid_but_weak)
    );
    let mut conflicting = text.clone();
    conflicting.lines[0].words[1].text = "Vexicron".into();
    conflicting.lines[0].words[1].confidence = 0.99;
    assert_eq!(
        tight_title::repair_unless(
            &image,
            &located,
            conflicting.clone(),
            engine.as_mut(),
            Some(&data),
            (&Default::default(), None),
            || false
        ),
        Some(conflicting)
    );
    assert_eq!(
        tight_title::repair_unless(
            &image,
            &located,
            text.clone(),
            engine.as_mut(),
            Some(&data),
            (&Default::default(), None),
            || true
        ),
        None
    );
    text.lines[0].words[1].text = "Igniad".into();
    text.lines[0].words[1].confidence = 0.99;
    let repaired = tight_title::repair_unless(
        &image,
        &located,
        text,
        engine.as_mut(),
        Some(&data),
        (&Default::default(), None),
        || false,
    )
    .unwrap();
    assert!(
        repaired.text().starts_with("Laetum Igniada"),
        "{}",
        repaired.text()
    );
    assert_eq!(&repaired.lines[1..], body.as_slice());
}

#[test]
fn requires_models_standalone_affix_on_scrubbed_chakkhurr_preserves_stats() {
    let Some(mut engine) = model() else { return };
    let (width, height, rgba) = fixture(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/kuva-chakkhurr-scrubbed.png"
    ));
    let image = ImageView::new(
        width,
        height,
        width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let mut data = RivenExport::default();
    data.weapons.insert(
        "/Lotus/Chakkhurr".into(),
        riven::Weapon {
            name: "Kuva Chakkhurr".into(),
            category: "LongGuns".into(),
            attenuation: Some(1.0),
        },
    );
    let pct = Base {
        value: 0.01,
        unit: Unit::Percent,
        reverse: false,
    };
    data.classes.insert(
        RivenClass::Rifle,
        BTreeMap::from([
            ("WeaponCritChanceMod".into(), pct),
            ("WeaponClipMaxMod".into(), pct),
            (
                "WeaponFactionDamageInfested".into(),
                Base {
                    unit: Unit::Multiplier,
                    ..pct
                },
            ),
        ]),
    );
    data.affixes.insert(
        RivenClass::Rifle,
        BTreeMap::from([
            (
                "WeaponCritChanceMod".into(),
                riven::export::Affixes {
                    prefix: "crita".into(),
                    suffix: "cron".into(),
                },
            ),
            (
                "WeaponFactionDamageInfested".into(),
                riven::export::Affixes {
                    prefix: "pura".into(),
                    suffix: "ada".into(),
                },
            ),
        ]),
    );
    let catalog = Arc::new(warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Chakkhurr","name":"Kuva Chakkhurr","type":"Rifle","category":"Primary"}]"#).unwrap());
    let Look::Present(Some(view)) = Cache::default()
        .read(&image, engine.as_mut(), Some(&data), Some(&catalog), || {
            false
        })
        .unwrap()
    else {
        panic!("missing view")
    };
    assert_eq!(view.title, "Kuva Chakkhurr Critaada", "{view:?}");
    let mut late = Cache::default();
    let Look::Present(Some(cold)) = late
        .read(&image, engine.as_mut(), None, None, || false)
        .unwrap()
    else {
        panic!("missing cold preview")
    };
    assert!(!cold.complete);
    late.retry_at = None;
    late.attempts = 3;
    let Look::Present(Some(warmed)) = late
        .read(&image, engine.as_mut(), Some(&data), Some(&catalog), || {
            false
        })
        .unwrap()
    else {
        panic!("missing late preview")
    };
    assert_eq!(warmed.title, view.title);
    assert!(warmed.complete, "{warmed:?}");
    assert_eq!(
        warmed.stats.iter().map(|s| &s.text).collect::<Vec<_>>(),
        view.stats.iter().map(|s| &s.text).collect::<Vec<_>>()
    );
    assert_eq!(view.rank, Some(0));
    assert_eq!(
        view.stats
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        [
            "x1.07 Damage to Infested",
            "+24.2% Critical Chance",
            "-3.4% Magazine Capacity"
        ]
    );
}

#[test]
fn cached_weapon_only_accepts_verified_affix_only_with_identical_stats() {
    let data = laetum_data();
    let best = Preview {
        title: "Laetum".into(),
        rank: Some(0),
        complete: true,
        verdict: None,
        stats: vec![RivenStatView {
            text: "+10% Critical Chance".into(),
            identity: None,
            grade: None,
            range: None,
            curse: None,
            quality: None,
        }],
    };
    let mut improved = best.clone();
    improved.title = "Laetum Igniada".into();
    let side = Default::default();
    assert!(tight_title::improves_cached(
        &best,
        &improved,
        Some(&data),
        &side,
        true,
        None
    ));
    let mut partial = best.clone();
    partial.complete = false;
    assert!(tight_title::improves_cached(
        &partial,
        &improved,
        Some(&data),
        &side,
        true,
        None
    ));
    improved.stats[0].text = "+11% Critical Chance".into();
    assert!(!tight_title::improves_cached(
        &best,
        &improved,
        Some(&data),
        &side,
        true,
        None
    ));
}

#[test]
fn requires_models_vectis_confusable_title_retries_without_changing_body() {
    let Some(mut engine) = model() else { return };
    let (width, height, rgba) = fixture(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/vectis-scrubbed.png"
    ));
    let image = ImageView::new(
        width,
        height,
        width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let mut data = RivenExport::default();
    data.weapons.insert(
        "/Lotus/Vectis".into(),
        riven::Weapon {
            name: "Vectis".into(),
            category: "LongGuns".into(),
            attenuation: Some(1.0),
        },
    );
    let pct = Base {
        value: 0.01,
        unit: Unit::Percent,
        reverse: false,
    };
    data.classes.insert(
        RivenClass::Rifle,
        BTreeMap::from([
            ("WeaponCritChanceMod".into(), pct),
            ("WeaponFireRateMod".into(), pct),
            ("WeaponFireDamageMod".into(), pct),
            ("WeaponReloadSpeedMod".into(), pct),
        ]),
    );
    data.affixes.insert(
        RivenClass::Rifle,
        BTreeMap::from([
            (
                "WeaponCritChanceMod".into(),
                riven::export::Affixes {
                    prefix: "crita".into(),
                    suffix: "cron".into(),
                },
            ),
            (
                "WeaponFireRateMod".into(),
                riven::export::Affixes {
                    prefix: "croni".into(),
                    suffix: "dra".into(),
                },
            ),
            (
                "WeaponFireDamageMod".into(),
                riven::export::Affixes {
                    prefix: "igni".into(),
                    suffix: "pha".into(),
                },
            ),
        ]),
    );
    let catalog = Arc::new(warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Vectis","name":"Vectis","type":"Rifle","category":"Primary"}]"#).unwrap());
    let Look::Present(Some(view)) = Cache::default()
        .read(&image, engine.as_mut(), Some(&data), Some(&catalog), || {
            false
        })
        .unwrap()
    else {
        panic!("missing view")
    };
    assert_eq!(view.title, "Vectis Igni-cronicron", "{view:?}");
    assert_eq!(view.rank, Some(8));
    assert_eq!(
        view.stats
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        [
            "+160% Critical Chance",
            "+66.4% Fire Rate (x2 for Bows)",
            "+102.9% Heat",
            "-45.7% Reload Speed"
        ]
    );
}

#[test]
fn requires_models_jaw_sword_wrapped_confusable_title_preserves_all_stats() {
    let Some(mut engine) = replay_model() else {
        return;
    };
    let (width, height, rgba) = fixture(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/jaw-sword-scrubbed.png"
    ));
    let image = ImageView::new(
        width,
        height,
        width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let mut data = RivenExport::default();
    data.weapons.insert(
        "/Lotus/JawSword".into(),
        riven::Weapon {
            name: "Jaw Sword".into(),
            category: "Melee".into(),
            attenuation: Some(1.0),
        },
    );
    let pct = Base {
        value: 0.01,
        unit: Unit::Percent,
        reverse: false,
    };
    data.classes.insert(
        RivenClass::Melee,
        BTreeMap::from([
            ("WeaponMeleeComboEfficiencyMod".into(), pct),
            ("WeaponSlashDamageMod".into(), pct),
            (
                "WeaponMeleeFactionDamageGrineer".into(),
                Base {
                    unit: Unit::Multiplier,
                    ..pct
                },
            ),
        ]),
    );
    data.affixes.insert(
        RivenClass::Melee,
        BTreeMap::from([
            (
                "WeaponMeleeComboEfficiencyMod".into(),
                riven::export::Affixes {
                    prefix: "forti".into(),
                    suffix: "us".into(),
                },
            ),
            (
                "WeaponMeleeFactionDamageGrineer".into(),
                riven::export::Affixes {
                    prefix: "argi".into(),
                    suffix: "con".into(),
                },
            ),
            (
                "WeaponSlashDamageMod".into(),
                riven::export::Affixes {
                    prefix: "sci".into(),
                    suffix: "sus".into(),
                },
            ),
        ]),
    );
    let Look::Present(Some(view)) = Cache::default()
        .read(&image, engine.as_mut(), Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing view")
    };
    assert_eq!(view.title, "Jaw Sword Forti-argisus", "{view:?}");
    let mut late = Cache::default();
    let Look::Present(Some(cold)) = late
        .read(&image, engine.as_mut(), None, None, || false)
        .unwrap()
    else {
        panic!("missing cold preview")
    };
    assert!(!cold.complete);
    late.retry_at = None;
    let Look::Present(Some(warmed)) = late
        .read(&image, engine.as_mut(), Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing late preview")
    };
    assert_eq!(warmed.title, view.title, "{warmed:?}");
    assert!(warmed.complete, "{warmed:?}");
    assert_eq!(
        warmed.stats.iter().map(|s| &s.text).collect::<Vec<_>>(),
        view.stats.iter().map(|s| &s.text).collect::<Vec<_>>()
    );
    assert_eq!(view.rank, Some(0));
    assert_eq!(
        view.stats
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        [
            "x1.04 Damage to Grineer",
            "+7.8% Heavy Attack Efficiency",
            "+11.2% Slash"
        ]
    );
}

#[test]
fn requires_models_sporelacer_confirms_weak_valid_wrapped_affix() {
    let Some(mut engine) = model() else { return };
    let (width, height, rgba) = fixture(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/sporelacer.png"
    ));
    let image = ImageView::new(
        width,
        height,
        width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let mut data = RivenExport::default();
    data.weapons.insert(
        "/Lotus/Weapons/Infested/Pistols/InfKitGun/Barrels/InfBarrelEgg/InfModularBarrelEggPart"
            .into(),
        riven::Weapon {
            name: "Sporelacer".into(),
            category: "Pistols".into(),
            attenuation: Some(1.2),
        },
    );
    let pct = Base {
        value: 0.01,
        unit: Unit::Percent,
        reverse: false,
    };
    data.classes.insert(
        RivenClass::Kitgun,
        BTreeMap::from([
            ("WeaponFireIterationsMod".into(), pct),
            ("WeaponCritDamageMod".into(), pct),
            ("WeaponDamageAmountMod".into(), pct),
            ("WeaponImpactDamageMod".into(), pct),
        ]),
    );
    data.affixes.insert(
        RivenClass::Kitgun,
        BTreeMap::from([
            (
                "WeaponFireIterationsMod".into(),
                riven::export::Affixes {
                    prefix: "sati".into(),
                    suffix: "can".into(),
                },
            ),
            (
                "WeaponDamageAmountMod".into(),
                riven::export::Affixes {
                    prefix: "visi".into(),
                    suffix: "ata".into(),
                },
            ),
            (
                "WeaponCritDamageMod".into(),
                riven::export::Affixes {
                    prefix: "acri".into(),
                    suffix: "tis".into(),
                },
            ),
        ]),
    );
    let Look::Present(Some(view)) = Cache::default()
        .read(&image, engine.as_mut(), Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing view")
    };
    assert_eq!(view.title, "Sporelacer Sati-visitis", "{view:?}");
    assert_eq!(view.rank, Some(8));
    assert_eq!(
        view.stats
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        [
            "+144.9% Multishot",
            "+92% Critical Damage",
            "+264.5% Damage",
            "-104.8% Impact"
        ]
    );
}
