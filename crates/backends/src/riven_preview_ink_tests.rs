use super::*;

#[path = "riven_preview_inline_icon_tests.rs"]
mod inline_icon_tests;

#[path = "riven_preview_damage_replay_tests.rs"]
mod damage_replay_tests;

fn fixture(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let decoded = corpus_test_data::decode_png(bytes).unwrap();
    (decoded.width, decoded.height, decoded.rgba().unwrap())
}

fn model() -> Option<Box<dyn recognize::OcrEngine>> {
    let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
        assert!(std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none());
        return None;
    };
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(models)).unwrap();
    Some(chosen.factory.create().unwrap())
}

#[path = "riven_preview_text_replay_tests.rs"]
mod text_replay_tests;
use text_replay_tests::replay_model;
fn dual_data() -> RivenExport {
    let percent = |value| Base {
        value,
        unit: Unit::Percent,
        reverse: false,
    };
    RivenExport {
        affixes: BTreeMap::new(),
        classes: BTreeMap::from([(
            RivenClass::Pistol,
            BTreeMap::from([
                ("WeaponCritDamageMod".into(), percent(0.01)),
                ("WeaponCritChanceMod".into(), percent(0.016666)),
                ("WeaponRecoilReductionMod".into(), percent(-0.01)),
            ]),
        )]),
        weapons: BTreeMap::from([(
            "/Lotus/Weapons/Infested/Pistols/InfVomitGun/InfVomitGunWep".into(),
            riven::Weapon {
                name: "Dual Toxocyst".into(),
                category: "Pistols".into(),
                attenuation: Some(1.2),
            },
        )]),
    }
}

#[test]
fn native_dual_toxocyst_filters_only_weak_off_band_noise() {
    let Some(mut engine) = model() else { return };
    let (width, height, rgba) = fixture(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/dual-toxocyst.png"
    ));
    let image = ImageView::new(
        width,
        height,
        width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let riven_preview::Observation::Present { located, text: raw } =
        riven_preview::read_unless(engine.as_mut(), image, Interface::Full, || false).unwrap()
    else {
        panic!("missing card")
    };
    assert_eq!(raw.lines.len(), 7, "{:?}", raw.text());
    assert_eq!(raw.lines[0].words[0].text, "1YA");
    assert_eq!(raw.lines[3].words[0].text, "2");
    let filtered = riven_preview::remove_off_band_noise(&image, &located, raw.clone());
    assert_eq!(filtered.lines.len(), 5);
    assert!(riven_preview::complete_card(&image, &located, &filtered));
    let mut extra = raw.clone();
    extra.lines[3].words[0].text = "+2".into();
    assert_eq!(
        riven_preview::remove_off_band_noise(&image, &located, extra.clone()),
        extra,
        "signed row remains evidence"
    );
    let mut strong = raw.clone();
    strong.lines[3].confidence = 0.91;
    assert_eq!(
        riven_preview::remove_off_band_noise(&image, &located, strong.clone()),
        strong,
        "strong conflict remains evidence"
    );
    let mut overlaps = raw.clone();
    overlaps.lines[3].bbox.y = 125;
    assert_eq!(
        riven_preview::remove_off_band_noise(&image, &located, overlaps.clone()),
        overlaps,
        "band intersection stays"
    );
    let mut word_overlaps = raw.clone();
    word_overlaps.lines[3].words[0].bbox.y = 125;
    assert_eq!(
        riven_preview::remove_off_band_noise(&image, &located, word_overlaps.clone()),
        word_overlaps,
        "a word touching a band remains"
    );
    let mut missing = raw.clone();
    missing.lines.remove(5);
    assert_eq!(
        riven_preview::remove_off_band_noise(&image, &located, missing.clone()),
        missing,
        "missing printed row remains partial"
    );
    let mut weak = raw.clone();
    weak.lines[4].words[0].confidence = 0.89;
    assert_eq!(
        riven_preview::remove_off_band_noise(&image, &located, weak.clone()),
        weak,
        "weak real row remains partial"
    );
    let mut empty = raw.clone();
    empty.lines[4].words.clear();
    assert_eq!(
        riven_preview::remove_off_band_noise(&image, &located, empty.clone()),
        empty,
        "empty real row remains partial"
    );
    let sheet=riven::Sheet::parse([(riven::SheetTab::Secondary,"WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nDual Toxocyst,CD/MS/DMG/FR/CC/PT CORRO/VIRAL/WeakDMG,ZOOM/PUNC/PFS,\n")]).unwrap();
    let mut cache = Cache::default();
    cache.set_sheet(Some(Arc::new(sheet)));
    let Look::Present(Some(view)) = cache
        .read(&image, engine.as_mut(), Some(&dual_data()), None, || false)
        .unwrap()
    else {
        panic!("missing projection")
    };
    println!("Dual Toxocyst projected: {view:?}");
    assert!(view.complete, "{view:?}");
    assert_eq!(view.title, "Dual Toxocyst Crita-acrimag");
    assert_eq!(view.rank, Some(8));
    assert_eq!(
        view.stats
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        [
            "+84.4% Critical Damage",
            "-76.3% Weapon Recoil",
            "+144.9% Critical Chance"
        ]
    );
    assert!(view.stats.iter().any(|s| s.grade.is_some()));
    assert!(view.verdict.is_some());
}

#[test]
fn late_companion_labels_retry_without_replacing_body_and_stop_at_budget() {
    let mut pixels = card();
    rectangle(&mut pixels, 2250, 975, 100, 14, [230, 230, 230]);
    let mut data = export();
    data.weapons.insert(
        "/Lotus/Test/verglas".into(),
        riven::Weapon {
            name: "Verglas".into(),
            category: "SentinelWeapons".into(),
            attenuation: Some(1.2),
        },
    );
    data.classes.get_mut(&RivenClass::Rifle).unwrap().insert(
        "WeaponFactionDamageGrineer".into(),
        Base {
            value: 0.005,
            unit: Unit::Multiplier,
            reverse: false,
        },
    );
    let sheet = riven::Sheet::parse([(
        riven::SheetTab::Companion,
        "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nVerglas,CC SC DTG,DTI,\n",
    )])
    .unwrap();
    for title in ["Verglas Name", "Veralas Name"] {
        let script = recognize::FakeScript::new();
        let rows = [
            title,
            "+12% Status Chance",
            "+10% Critical Chance",
            "x1.10 Damage to Grineer",
        ];
        for (index, class) in ["Rifle Riven", "Rifle Riven Mod", "Rifle Riven Mod"]
            .into_iter()
            .enumerate()
        {
            let mut observed = rows;
            if index == 1 {
                observed[1] = "+13% Status Chance";
            }
            script.push(Ok(output(&observed)));
            script.push(Ok(output(&["FITS IN"])));
            script.push(Ok(output(&["Verglas"])));
            script.push(Ok(output(&[class])));
        }
        let mut fake = recognize::FakeEngine::with_script(script);
        let mut cache = Cache::default();
        cache.set_sheet(Some(Arc::new(sheet.clone())));
        let Look::Present(Some(first)) = cache
            .read(&frame(&pixels), &mut fake, Some(&data), None, || false)
            .unwrap()
        else {
            panic!("missing first read")
        };
        assert!(first.complete);
        assert!(first.verdict.is_none());
        cache.retry_at = None;
        let Look::Present(Some(second)) = cache
            .read(&frame(&pixels), &mut fake, Some(&data), None, || false)
            .unwrap()
        else {
            panic!("missing second read")
        };
        assert_eq!(
            second, first,
            "a side read cannot replace conflicting stats"
        );
        cache.retry_at = None;
        let Look::Present(Some(third)) = cache
            .read(&frame(&pixels), &mut fake, Some(&data), None, || false)
            .unwrap()
        else {
            panic!("missing third read")
        };
        assert_eq!(third.title, "Verglas Name");
        assert_eq!(first.rank, third.rank);
        assert!(
            first
                .stats
                .iter()
                .map(|s| &s.text)
                .eq(third.stats.iter().map(|s| &s.text))
        );
        assert!(third.verdict.is_some(), "{third:?}");
        assert_eq!(fake.requests().len(), 12);
    }
    let script = recognize::FakeScript::new();
    for _ in 0..3 {
        script.push(Ok(output(&[
            "Verglas Name",
            "+12% Status Chance",
            "+10% Critical Chance",
            "x1.10 Damage to Grineer",
        ])));
        script.push(Ok(output(&["FITS IN"])));
        script.push(Ok(output(&["Verglas"])));
        script.push(Ok(output(&["Rifle Riven"])));
    }
    let mut fake = recognize::FakeEngine::with_script(script);
    let mut cache = Cache::default();
    for _ in 0..4 {
        cache.retry_at = None;
        cache
            .read(&frame(&pixels), &mut fake, Some(&data), None, || false)
            .unwrap();
    }
    assert_eq!(fake.requests().len(), 12, "three bounded observations");
}

#[test]
fn malformed_multiplier_retry_requires_same_row_confidence_and_visible_characters() {
    let Some(mut engine) = model() else { return };
    let (width, height, rgba) = fixture(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/ogris.png"
    ));
    let image = ImageView::new(
        width,
        height,
        width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let riven_preview::Observation::Present {
        located,
        text: mut raw,
    } = riven_preview::read_unless(engine.as_mut(), image, Interface::Full, || false).unwrap()
    else {
        panic!("missing card")
    };
    let at = raw
        .lines
        .iter()
        .position(|line| line.words.first().is_some_and(|word| word.text == "xO.62"))
        .expect("native malformed multiplier");
    let mut data = export();
    data.classes.get_mut(&RivenClass::Rifle).unwrap().insert(
        "WeaponFactionDamageGrineer".into(),
        Base {
            value: 0.005,
            unit: Unit::Multiplier,
            reverse: false,
        },
    );
    let mut fake = recognize::FakeEngine::always(Ok(output(&[])));
    let normalized = retry::repair_unless(
        &image,
        &located,
        raw.clone(),
        &mut fake,
        Some(&data),
        || false,
    )
    .unwrap();
    assert_eq!(normalized.lines[at].words[0].text, "x0.62");
    assert!(
        fake.requests().is_empty(),
        "the printed O/0 pattern needs no reread"
    );
    raw.lines[at].words[0].text = "xG.62".into();
    let mut good = raw.lines[at].clone();
    good.bbox.y = 0;
    for word in &mut good.words {
        word.bbox.y = 0;
    }
    good.words[0].text = "x0.62".into();
    good.words[0].confidence = 0.98;
    good.confidence = 0.98;
    let response = |line: recognize::OcrLine| recognize::OcrOutput {
        lines: vec![line],
        elapsed: Duration::ZERO,
    };
    let mut fake = recognize::FakeEngine::always(Ok(response(good.clone())));
    let fixed = retry::repair_unless(
        &image,
        &located,
        raw.clone(),
        &mut fake,
        Some(&data),
        || false,
    )
    .unwrap();
    assert_eq!(fixed.lines[at].words[0].text, "x0.62");
    assert_eq!(fixed.lines[at].words[0].confidence, 0.98);
    assert_eq!(fake.requests().len(), 1);

    for (name, mutated) in [
        ("visible digit", "x0.63"),
        ("prefix", "X0.62"),
        ("precision", "x0.6"),
        ("malformed", "x0..62"),
        ("new sign", "x-0.62"),
    ] {
        let mut candidate = good.clone();
        candidate.words[0].text = mutated.into();
        let mut fake = recognize::FakeEngine::always(Ok(response(candidate)));
        let result = retry::repair_unless(
            &image,
            &located,
            raw.clone(),
            &mut fake,
            Some(&data),
            || false,
        )
        .unwrap();
        assert_eq!(result, raw, "{name}");
    }
    for n in 0..5 {
        let mut candidate = good.clone();
        match n {
            0 => candidate.words[0].confidence = 0.89,
            1 => candidate.words[3].text = "Corpus".into(),
            2 => candidate.confidence = 0.89,
            3 => candidate.bbox.y = 195,
            _ => candidate.words[0].bbox.y = 195,
        }
        let mut fake = recognize::FakeEngine::always(Ok(response(candidate)));
        assert_eq!(
            retry::repair_unless(
                &image,
                &located,
                raw.clone(),
                &mut fake,
                Some(&data),
                || false
            )
            .unwrap(),
            raw
        );
    }
    let mut overlapping = raw.clone();
    overlapping.lines[at].bbox.y = 150;
    overlapping.lines[at].bbox.height = 45;
    let mut fake = recognize::FakeEngine::always(Ok(response(good.clone())));
    assert_eq!(
        retry::repair_unless(
            &image,
            &located,
            overlapping.clone(),
            &mut fake,
            Some(&data),
            || false
        )
        .unwrap(),
        overlapping
    );
    assert_eq!(
        fake.requests().len(),
        0,
        "adjacent printed rows forbid a reread"
    );
    let mut unknown = raw.clone();
    unknown.lines[at].words[3].text = "Unknown".into();
    assert_eq!(
        retry::repair_unless(
            &image,
            &located,
            unknown.clone(),
            &mut fake,
            Some(&data),
            || false
        )
        .unwrap(),
        unknown
    );
    assert_eq!(fake.requests().len(), 0);

    let calls = std::cell::Cell::new(0);
    let mut fake = recognize::FakeEngine::always(Ok(response(good.clone())));
    let cancelled = retry::repair_unless(
        &image,
        &located,
        raw.clone(),
        &mut fake,
        Some(&data),
        || {
            calls.set(calls.get() + 1);
            calls.get() >= 2
        },
    );
    assert!(cancelled.is_none());
    assert_eq!(fake.requests().len(), 1);
    let mut many = raw.clone();
    many.lines = vec![raw.lines[at].clone(); 5];
    let mut fake = recognize::FakeEngine::always(Ok(response(good)));
    retry::repair_unless(&image, &located, many, &mut fake, Some(&data), || false).unwrap();
    assert_eq!(
        fake.requests().len(),
        4,
        "at most four rereads per observation"
    );
}

#[test]
fn weak_signed_row_requires_bounded_confirming_read_and_exact_number() {
    let mut pixels = card();
    rectangle(&mut pixels, 1145, 846, 180, 12, [190, 100, 210]);
    let image = frame(&pixels);
    let located = riven_preview::locate(&image, Interface::Full).unwrap();
    let mut raw = output(&[
        "Paris Name",
        "+1% Status Chance",
        "+2% Critical Chance",
        "+3% Multishot",
        "-6%Z0om",
    ]);
    raw.lines[4].confidence = 0.86;
    raw.lines[4].words[0].confidence = 0.86;
    let mut data = export();
    data.classes.get_mut(&RivenClass::Rifle).unwrap().insert(
        "WeaponZoomFovMod".into(),
        Base {
            value: 0.01,
            unit: Unit::Percent,
            reverse: false,
        },
    );
    data.classes.get_mut(&RivenClass::Rifle).unwrap().insert(
        "WeaponImpactDamageMod".into(),
        Base {
            value: 0.01,
            unit: Unit::Percent,
            reverse: false,
        },
    );
    let response = |text: &str, confidence: f32| {
        let mut row = output(&[text]);
        row.lines[0].bbox.y = 0;
        row.lines[0].confidence = confidence;
        row.lines[0].words[0].bbox.y = 0;
        row.lines[0].words[0].confidence = confidence;
        row
    };
    let mut fake = recognize::FakeEngine::always(Ok(response("-6% Zoom", 0.99)));
    let result = retry::repair_unless(
        &image,
        &located,
        raw.clone(),
        &mut fake,
        Some(&data),
        || false,
    )
    .unwrap();
    assert_eq!(result.lines[4].words[0].text, "-6% Zoom");
    assert!(riven_preview::complete_card(&image, &located, &result));
    assert_eq!(fake.requests().len(), 1);
    for reread in [
        "+6% Zoom",
        "-6.0% Zoom",
        "-7% Zoom",
        "6% Zoom",
        "-6% Unknown",
    ] {
        let mut fake = recognize::FakeEngine::always(Ok(response(reread, 0.99)));
        assert_eq!(
            retry::repair_unless(
                &image,
                &located,
                raw.clone(),
                &mut fake,
                Some(&data),
                || false
            )
            .unwrap(),
            raw,
            "{reread}"
        );
    }
    let mut weak = recognize::FakeEngine::always(Ok(response("-6% Zoom", 0.89)));
    assert_eq!(
        retry::repair_unless(
            &image,
            &located,
            raw.clone(),
            &mut weak,
            Some(&data),
            || false
        )
        .unwrap(),
        raw
    );
    let mut unsigned = raw.clone();
    unsigned.lines[4].words[0].text = "6%Z0om".into();
    let mut fake = recognize::FakeEngine::always(Ok(response("-6% Zoom", 0.99)));
    assert_eq!(
        retry::repair_unless(
            &image,
            &located,
            unsigned.clone(),
            &mut fake,
            Some(&data),
            || false
        )
        .unwrap(),
        unsigned
    );
    assert_eq!(fake.requests().len(), 0);
    let mut leading = raw;
    leading.lines[4].words[0].text = "+6% 1mpact".into();
    let mut fake = recognize::FakeEngine::always(Ok(response("+6% Impact", 0.99)));
    let confirmed =
        retry::repair_unless(&image, &located, leading, &mut fake, Some(&data), || false).unwrap();
    assert_eq!(confirmed.lines[4].words[0].text, "+6% Impact");
    assert!(riven_preview::complete_card(&image, &located, &confirmed));
    let mut overlapping = confirmed.clone();
    overlapping.lines[4].words[0].text = "-6%Z0om".into();
    overlapping.lines[4].words[0].confidence = 0.86;
    overlapping.lines[4].confidence = 0.86;
    overlapping.lines[4].bbox.y -= 14;
    overlapping.lines[4].bbox.height += 14;
    let mut fake = recognize::FakeEngine::always(Ok(response("-6% Zoom", 0.99)));
    assert_eq!(
        retry::repair_unless(
            &image,
            &located,
            overlapping.clone(),
            &mut fake,
            Some(&data),
            || false
        )
        .unwrap(),
        overlapping
    );
    assert!(fake.requests().is_empty());
    let mut many = confirmed;
    many.lines = vec![overlapping.lines[4].clone(); 5];
    for line in &mut many.lines {
        line.bbox.y += 14;
        line.bbox.height -= 14;
    }
    let mut fake = recognize::FakeEngine::always(Ok(response("-6% Zoom", 0.99)));
    retry::repair_unless(&image, &located, many, &mut fake, Some(&data), || false).unwrap();
    assert_eq!(fake.requests().len(), 4);
}

#[test]
fn sparse_preview_titles_and_stats_are_verified() {
    let Some(mut engine) = replay_model() else {
        return;
    };
    let percent = |value| Base {
        value,
        unit: Unit::Percent,
        reverse: false,
    };
    let data = RivenExport {
        affixes: BTreeMap::new(),
        classes: BTreeMap::from([
            (
                RivenClass::Pistol,
                BTreeMap::from([
                    ("WeaponDamageAmountMod".into(), percent(0.0244)),
                    ("WeaponZoomFovMod".into(), percent(0.0089)),
                ]),
            ),
            (
                RivenClass::Melee,
                BTreeMap::from([
                    ("WeaponMeleeComboEfficiencyMod".into(), percent(0.00816)),
                    (
                        "WeaponMeleeFactionDamageGrineer".into(),
                        Base {
                            value: 0.005,
                            unit: Unit::Multiplier,
                            reverse: false,
                        },
                    ),
                ]),
            ),
        ]),
        weapons: BTreeMap::from([
            (
                "/Lotus/Weapons/Grineer/Pistols/GrineerCrossbow/GrineerGooGun".into(),
                riven::Weapon {
                    name: "Stug".into(),
                    category: "Pistols".into(),
                    attenuation: Some(1.2),
                },
            ),
            (
                "/Lotus/Weapons/Grineer/Melee/GrnKuvaLichScythe/GrnKuvaLichScytheWeapon".into(),
                riven::Weapon {
                    name: "Kuva Shildeg".into(),
                    category: "Melee".into(),
                    attenuation: Some(1.2),
                },
            ),
        ]),
    };
    for (bytes, title, stats) in [
        (
            include_bytes!("../../recognize/tests/fixtures/riven-preview/stug.png").as_slice(),
            "Stug Visilis",
            [("+9.9% Zoom", Some("C")), ("+31.5% Damage", Some("A+"))],
        ),
        (
            include_bytes!("../../recognize/tests/fixtures/riven-preview/kuva-shildeg.png")
                .as_slice(),
            "Kuva Shildeg Argius",
            [
                ("+9.6% Heavy Attack Efficiency", Some("B")),
                ("x1.06 Damage to Grineer", Some("B")),
            ],
        ),
    ] {
        let (width, height, rgba) = fixture(bytes);
        let image = ImageView::new(
            width,
            height,
            width as usize * 4,
            recognize::PixelFormat::Rgba8,
            &rgba,
        )
        .unwrap();
        let riven_preview::Observation::Present { located, text } =
            riven_preview::read_unless(engine.as_mut(), image, Interface::Full, || false).unwrap()
        else {
            panic!("missing OCR for {title}");
        };
        if title.starts_with("Stug") {
            assert_eq!(text.lines[0].words[0].text, "Stuq");
            for fits_in in [None, Some("Kuva Shildeg".into())] {
                let side = riven_preview::SideLabels {
                    fits_in,
                    card_type: Some("Pistol Riven Mod".into()),
                };
                assert!(!preview_text(&image, &located, text.clone(), Some(&data), &side).1);
            }
        } else {
            assert!(text.lines[0].words[0].text.starts_with('/'));
            let mut possible_stat = text.clone();
            possible_stat.lines[0].words[0].text = "/1.06".into();
            let mut on_title = text.clone();
            on_title.lines[0].bbox.height += 10;
            let mut missing_body = text;
            missing_body.lines.pop();
            for unresolved in [possible_stat, on_title, missing_body] {
                assert_eq!(
                    riven_preview::remove_off_band_noise(&image, &located, unresolved.clone()),
                    unresolved
                );
            }
        }
        let Look::Present(Some(view)) = Cache::default()
            .read(&image, engine.as_mut(), Some(&data), None, || false)
            .unwrap()
        else {
            panic!("missing {title}");
        };
        assert!(view.complete, "{view:?}");
        assert_eq!(view.title, title);
        assert_eq!(view.rank, Some(0));
        assert_eq!(
            view.stats
                .iter()
                .map(|stat| (stat.text.as_str(), stat.grade.as_deref()))
                .collect::<Vec<_>>(),
            stats
        );
    }
}

#[test]
fn optional_preview_suffixes_do_not_gate_verified_grades() {
    let Some(mut engine) = model() else { return };
    let base = |value, unit| Base {
        value,
        unit,
        reverse: false,
    };
    let percent = |value| base(value, Unit::Percent);
    let kitgun_path =
        "/Lotus/Weapons/Infested/Pistols/InfKitGun/Barrels/InfBarrelEgg/InfModularBarrelEggPart";
    let rifle_path = "/Lotus/Weapons/Corpus/LongGuns/CrpArSniper/CrpArSniperRifle";
    let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(
        format!(r#"[{{"uniqueName":"{rifle_path}","name":"Ambassador","type":"Rifle","category":"Primary"}}]"#).as_bytes(),
    ).unwrap();
    let data = RivenExport {
        affixes: BTreeMap::from([(
            RivenClass::Rifle,
            BTreeMap::from([(
                "WeaponDamageAmountMod".into(),
                riven::export::Affixes {
                    prefix: "argi".into(),
                    suffix: "con".into(),
                },
            )]),
        )]),
        classes: BTreeMap::from([
            (
                RivenClass::Kitgun,
                BTreeMap::from([
                    ("WeaponFireIterationsMod".into(), percent(0.0133)),
                    ("WeaponCritDamageMod".into(), percent(0.01)),
                    ("WeaponDamageAmountMod".into(), percent(0.0244)),
                    ("WeaponImpactDamageMod".into(), percent(0.013333)),
                ]),
            ),
            (
                RivenClass::Rifle,
                BTreeMap::from([
                    ("WeaponDamageAmountMod".into(), percent(0.0183333)),
                    ("WeaponReloadSpeedMod".into(), percent(0.005555)),
                    (
                        "WeaponFactionDamageGrineer".into(),
                        base(0.005, Unit::Multiplier),
                    ),
                    (
                        "WeaponFactionDamageInfested".into(),
                        base(0.005, Unit::Multiplier),
                    ),
                ]),
            ),
        ]),
        weapons: BTreeMap::from([
            (
                kitgun_path.into(),
                riven::Weapon {
                    name: "Sporelacer".into(),
                    category: "Pistols".into(),
                    attenuation: Some(1.2),
                },
            ),
            (
                rifle_path.into(),
                riven::Weapon {
                    name: "Ambassador".into(),
                    category: "LongGuns".into(),
                    attenuation: Some(1.2),
                },
            ),
        ]),
    };
    for (bytes, title, rank, printed, grades) in [
        (
            include_bytes!("../../recognize/tests/fixtures/riven-preview/sporelacer.png")
                .as_slice(),
            "Sporelacer",
            8,
            [
                "+144.9% Multishot",
                "+92% Critical Damage",
                "+264.5% Damage",
                "-104.8% Impact",
            ],
            ["A+", "C-", "A", "B+"],
        ),
        (
            include_bytes!("../../recognize/tests/fixtures/riven-preview/ambassador-alt.png")
                .as_slice(),
            "Ambassador",
            0,
            [
                "+22.4% Damage",
                "+6.7% Reload Speed",
                "x1.06 Damage to Grineer",
                "x0.96 Damage to Infested",
            ],
            ["A+", "A", "A-", "A-"],
        ),
    ] {
        let (width, height, rgba) = fixture(bytes);
        let image = ImageView::new(
            width,
            height,
            width as usize * 4,
            recognize::PixelFormat::Rgba8,
            &rgba,
        )
        .unwrap();
        let catalog = Arc::new(catalog.clone());
        let Look::Present(Some(view)) = Cache::default()
            .read(&image, engine.as_mut(), Some(&data), Some(&catalog), || {
                false
            })
            .unwrap()
        else {
            panic!("missing {title}");
        };
        assert!(view.complete, "{view:?}");
        assert_eq!(view.title, title);
        assert_eq!(view.rank, Some(rank));
        assert_eq!(
            view.stats
                .iter()
                .map(|stat| stat.text.as_str())
                .collect::<Vec<_>>(),
            printed
        );
        assert_eq!(
            view.stats
                .iter()
                .map(|stat| stat.grade.as_deref())
                .collect::<Vec<_>>(),
            grades.map(Some)
        );
        let riven_preview::Observation::Present { located, mut text } =
            riven_preview::read_unless(engine.as_mut(), image, Interface::Full, || false).unwrap()
        else {
            panic!("missing OCR");
        };
        let side =
            riven_preview::side_labels_unless(engine.as_mut(), image, Interface::Full, || false)
                .unwrap()
                .unwrap();
        let wrong_side = riven_preview::SideLabels {
            fits_in: Some(
                if rank == 8 {
                    "Ambassador"
                } else {
                    "Sporelacer"
                }
                .into(),
            ),
            card_type: Some(
                if rank == 8 {
                    "Rifle Riven Mod"
                } else {
                    "Kitgun Riven Mod"
                }
                .into(),
            ),
        };
        assert!(!preview_text(&image, &located, text.clone(), Some(&data), &wrong_side).1);
        text.lines.pop();
        assert!(!preview_text(&image, &located, text, Some(&data), &side).1);
    }
}

#[path = "riven_preview_joined_weapon_tests.rs"]
mod joined_weapon_tests;

#[path = "riven_preview_title_noise_tests.rs"]
mod title_noise_tests;

#[path = "riven_preview_faction_tests.rs"]
mod faction_tests;

#[path = "riven_preview_title_retry_tests.rs"]
mod title_retry_tests;

#[path = "riven_preview_tight_title_tests.rs"]
mod tight_title_tests;
