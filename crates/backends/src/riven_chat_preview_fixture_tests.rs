use super::*;

#[test]
fn same_card_retry_can_complete_a_hyphenated_title() {
    let pixels = card();
    let script = recognize::FakeScript::new();
    script.push(Ok(output(&[
        "Kuva Example Parci-",
        "+1% Status Chance",
        "+2% Critical Chance",
    ])));
    script.push(Ok(output(&[
        "Kuva Example Parci-",
        "acricron",
        "+1% Status Chance",
        "+2% Critical Chance",
    ])));
    let mut engine = recognize::FakeEngine::with_script(script);
    let mut cache = Cache::default();
    let data = export();
    let Look::Present(Some(first)) = cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    else {
        panic!("expected partial");
    };
    assert!(!first.complete);
    assert_eq!(first.title, "Kuva Example Parci-");
    cache.retry_at = None;
    let Look::Present(Some(second)) = cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    else {
        panic!("expected completion");
    };
    assert!(second.complete);
    assert_eq!(second.title, "Kuva Example Parci-acricron");
    assert_eq!(second.stats, first.stats);
    assert_eq!(engine.requests().len(), 2);
    assert!(!same_title_or_completion(
        "Kuva Example Parci-",
        "Other Example Parci-acricron"
    ));
    assert!(!same_title_or_completion(
        "Kuva Example Parci-acricron",
        "Kuva Example Parci-acricronextra"
    ));
    assert!(!same_title_or_completion(
        "Kuva Example Parci-",
        "Kuva Example Parci-123"
    ));
}

#[test]
fn hate_preview_keeps_parenthetical_and_wrapped_slide_curse() {
    let percent = Base {
        value: 0.01,
        unit: Unit::Percent,
        reverse: false,
    };
    let mut data = export();
    data.classes.insert(
        RivenClass::Melee,
        BTreeMap::from([
            ("WeaponCritDamageMod".into(), percent),
            ("WeaponCritChanceMod".into(), percent),
            ("WeaponFireRateMod".into(), percent),
            ("SlideAttackCritChanceMod".into(), percent),
        ]),
    );
    let text = "Hate Crita-acridra\n+97.3% Critical Damage\n+217.6% Critical Chance\n(x2 for Heavy Attacks)\n+58% Attack Speed\n-105.3% Critical Chance\nfor Slide Attack";
    let view = project(text, Some(8), true, Some(&data), None).unwrap();
    assert!(view.complete);
    assert_eq!(view.stats.len(), 4);
    assert_eq!(
        view.stats[1].text,
        "+217.6% Critical Chance (x2 for Heavy Attacks)"
    );
    assert_eq!(
        view.stats[3].text,
        "-105.3% Critical Chance for Slide Attack"
    );
    let curse = cycle::parse_stats(&view.stats[3].text).remove(0);
    assert_eq!(curse.value, -105.3);
    assert_eq!(
        crate::riven_overlay::stat_base(&data, RivenClass::Melee, &curse.name).map(|(tag, _)| tag),
        Some("SlideAttackCritChanceMod")
    );
}

#[test]
fn fire_rate_qualifiers_join_across_lines_and_unknown_stays_partial() {
    let mut data = export();
    let percent = Base {
        value: 0.01,
        unit: Unit::Percent,
        reverse: false,
    };
    data.classes
        .get_mut(&RivenClass::Rifle)
        .unwrap()
        .insert("WeaponFireRateMod".into(), percent);
    for qualifier in ["(x2 for Bows/Snipers)", "(x2 for Bows/\nSnipers)"] {
        let text = format!(
            "Paris Crita-test\n+120% Status Chance\n+60% Fire Rate\n{qualifier}\n-40% Critical Chance"
        );
        let view = project(&text, Some(8), true, Some(&data), None).unwrap();
        assert!(view.complete, "{qualifier}");
        assert_eq!(view.stats.len(), 3);
        assert_eq!(view.stats[2].text, "-40% Critical Chance");
        assert_eq!(cycle::parse_stats(&view.stats[1].text)[0].name, "Fire Rate");
    }
    for qualifier in ["(x3 for Bows/Snipers)", "(x2 for Bows", "(x2 for unknown)"] {
        let text = format!(
            "Paris Crita-test\n+120% Status Chance\n+60% Fire Rate\n{qualifier}\n-40% Critical Chance"
        );
        let view = project(&text, Some(8), true, Some(&data), None).unwrap();
        assert!(!view.complete, "{qualifier}");
        assert_eq!(view.stats[2].text, "-40% Critical Chance");
        assert!(view.stats.iter().all(|stat| stat.grade.is_none()));
    }
}

#[test]
fn unresolved_title_retries_and_can_be_corrected_on_the_same_card() {
    let mut pixels = card();
    rectangle(&mut pixels, 1145, 846, 180, 12, [190, 100, 210]);
    // An extra printed row keeps both reads partial until its contents are known.
    rectangle(&mut pixels, 1145, 704, 180, 12, [190, 100, 210]);
    let script = recognize::FakeScript::new();
    let body = [
        "+196.7% Damage",
        "+96.7% Corrosive",
        "+103.4% Multishot",
        "-130.9% Critical Chance",
    ];
    script.push(Ok(output(&[
        "henmor Visi-satior",
        body[0],
        body[1],
        body[2],
        body[3],
    ])));
    script.push(Ok(output(&[
        "Phenmor Visi-satior",
        body[0],
        body[1],
        body[2],
        body[3],
    ])));
    let mut engine = recognize::FakeEngine::with_script(script);
    let (data, catalog) = phenmor_data();
    let catalog = Arc::new(catalog);
    let mut cache = Cache::default();
    let Look::Present(Some(first)) = cache
        .read(
            &frame(&pixels),
            &mut engine,
            Some(&data),
            Some(&catalog),
            || false,
        )
        .unwrap()
    else {
        panic!("expected partial preview");
    };
    assert!(!first.complete);
    assert!(first.stats.iter().all(|stat| stat.grade.is_none()));
    cache.retry_at = None;
    let Look::Present(Some(second)) = cache
        .read(
            &frame(&pixels),
            &mut engine,
            Some(&data),
            Some(&catalog),
            || false,
        )
        .unwrap()
    else {
        panic!("expected corrected preview");
    };
    assert_eq!(second.title, "Phenmor Visi-satior");
    assert!(!second.complete);
    assert!(second.stats.iter().all(|stat| stat.grade.is_none()));
    assert_eq!(engine.requests().len(), 2);
}

#[test]
fn native_preview_text_reaches_projection_with_all_signed_stats() {
    let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
        assert!(std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none());
        return;
    };
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(models)).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let percent = Base {
        value: 0.01,
        unit: Unit::Percent,
        reverse: false,
    };
    let mut data = export();
    data.classes.get_mut(&RivenClass::Rifle).unwrap().extend([
        ("WeaponDamageAmountMod".into(), percent),
        ("WeaponCritDamageMod".into(), percent),
        ("WeaponAmmoEfficiency".into(), percent),
        ("WeaponImpactDamageMod".into(), percent),
    ]);
    data.classes.insert(
        RivenClass::Melee,
        BTreeMap::from([
            ("WeaponCritDamageMod".into(), percent),
            ("WeaponCritChanceMod".into(), percent),
            ("WeaponFireRateMod".into(), percent),
            ("SlideAttackCritChanceMod".into(), percent),
        ]),
    );
    data.weapons.extend([
        (
            "/Lotus/Test/Akarius".into(),
            riven::Weapon {
                name: "Akarius".into(),
                category: "LongGuns".into(),
                attenuation: Some(0.5),
            },
        ),
        (
            "/Lotus/Test/Hate".into(),
            riven::Weapon {
                name: "Hate".into(),
                category: "Melee".into(),
                attenuation: Some(0.5),
            },
        ),
    ]);
    for (fixture, title, curse) in [
        (
            include_bytes!("../../recognize/tests/fixtures/riven-preview/akarius.png").as_slice(),
            "Akarius Visi-acripia",
            "-111.2% Impact",
        ),
        (
            include_bytes!("../../recognize/tests/fixtures/riven-preview/hate.png").as_slice(),
            "Hate Crita-acridra",
            "-105.3% Critical Chance for Slide Attack",
        ),
    ] {
        let decoded = corpus_test_data::decode_png(fixture).unwrap();
        let rgba = decoded.rgba().unwrap();
        let image = ImageView::new(
            decoded.width,
            decoded.height,
            decoded.width as usize * 4,
            recognize::PixelFormat::Rgba8,
            &rgba,
        )
        .unwrap();
        let mut cache = Cache::default();
        let Look::Present(Some(view)) = cache
            .read(&image, engine.as_mut(), Some(&data), None, || false)
            .unwrap()
        else {
            panic!("missing preview for {title}");
        };
        assert_eq!(view.title, title);
        assert!(view.complete, "{view:?}");
        assert_eq!(view.stats.len(), 4);
        assert_eq!(view.stats[3].text, curse);
    }
}

#[test]
fn native_colored_damage_icon_reaches_preview_projection() {
    let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
        assert!(std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none());
        return;
    };
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(models)).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let fixture = include_bytes!("../../recognize/tests/fixtures/riven-preview/laetum.png");
    let decoded = corpus_test_data::decode_png(fixture).unwrap();
    let rgba = decoded.rgba().unwrap();
    let image = ImageView::new(
        decoded.width,
        decoded.height,
        decoded.width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let mut data = export();
    let bases = data.classes.get_mut(&RivenClass::Rifle).unwrap();
    bases.insert(
        "WeaponFireDamageMod".into(),
        Base {
            value: 0.01,
            unit: Unit::Percent,
            reverse: false,
        },
    );
    bases.insert(
        "WeaponFactionDamageGrineer".into(),
        Base {
            value: 0.01,
            unit: Unit::Multiplier,
            reverse: false,
        },
    );
    let mut cache = Cache::default();
    let Look::Present(Some(view)) = cache
        .read(&image, engine.as_mut(), Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing preview");
    };
    assert_eq!(view.rank, Some(0));
    assert!(
        view.stats.iter().any(|row| row.text == "+16.2% Heat"),
        "{view:?}"
    );
    assert!(
        view.stats
            .iter()
            .any(|row| row.text == "x0.97 Damage to Grineer")
    );
    // The malformed native block token has high confidence. A native row reread
    // can still verify its printed digits while the uncertain title remains partial.
    assert!(
        view.stats
            .iter()
            .any(|row| row.text == "x1.07 Damage to Infested")
    );
    assert!(!view.complete);
    assert!(view.stats.iter().all(|row| row.grade.is_none()));
}

#[test]
fn damage_icon_word_boxes_recover_only_a_complete_same_row_name() {
    let percent = Base {
        value: 0.01,
        unit: Unit::Percent,
        reverse: false,
    };
    let mut data = export();
    data.classes
        .get_mut(&RivenClass::Rifle)
        .unwrap()
        .insert("WeaponFireDamageMod".into(), percent);
    let mut raw = output(&[
        "Example Test",
        "+16.2% W Heat",
        "+10% Status Chance",
        "+20% Critical Chance",
    ]);
    let template = raw.lines[1].words[0].clone();
    raw.lines[1].words = ["+16.2%", "W", "Heat"]
        .into_iter()
        .map(|text| {
            let mut word = template.clone();
            word.text = text.into();
            word
        })
        .collect();
    let joined = project(&raw.text(), Some(0), true, Some(&data), None).unwrap();
    assert!(joined.complete);
    assert_eq!(joined.stats[0].text, "+16.2% Heat");
    for broken in [
        "Example Test\n+10% Status Chance\n+16.2% WHeat Extra\n+20% Critical Chance",
        "Example Test\n+10% Status Chance\n+16.2% W\nHeat\n+20% Critical Chance",
        "Example Test\n+10% Status Chance\n+16.2%\nW\nHeat\n+20% Critical Chance",
    ] {
        let partial = project(broken, Some(0), true, Some(&data), None).unwrap();
        assert!(!partial.complete, "{partial:?}");
        assert_eq!(partial.stats.len(), 2, "{partial:?}");
        assert_eq!(partial.stats[0].text, "+10% Status Chance");
        assert_eq!(partial.stats[1].text, "+20% Critical Chance");
    }
}

#[test]
fn icon_rows_project_through_preview_and_cycle_for_every_damage_family() {
    let percent = Base {
        value: 0.01,
        unit: Unit::Percent,
        reverse: false,
    };
    let mut data = export();
    let bases = data.classes.get_mut(&RivenClass::Rifle).unwrap();
    let damage_tags = [
        "WeaponImpactDamageMod",
        "WeaponArmorPiercingDamageMod",
        "WeaponSlashDamageMod",
        "WeaponFreezeDamageMod",
        "WeaponFireDamageMod",
        "WeaponElectricityDamageMod",
        "WeaponToxinDamageMod",
        "WeaponCorrosiveDamageMod",
        "WeaponViralDamageMod",
        "WeaponRadiationDamageMod",
        "WeaponGasDamageMod",
        "WeaponBlastDamageMod",
        "WeaponMagneticDamageMod",
    ];
    for tag in damage_tags {
        bases.insert(tag.into(), percent);
    }
    for tag in damage_tags {
        let name = stat_name(tag, false);
        let text = format!("Example Test\n+16.2% W{name}\n+10% Status Chance");
        let preview = project(&text, Some(0), true, Some(&data), None).unwrap();
        assert!(preview.complete, "{tag}: {preview:?}");
        assert_eq!(preview.stats[0].text, format!("+16.2% {name}"));
        let cycle = crate::riven_overlay::roll(&text, false, Some(0), None, Some(&data));
        assert_eq!(cycle[0].text, preview.stats[0].text);
        assert_eq!(cycle[1].text, preview.stats[1].text);
    }
}

#[test]
fn supported_fire_rate_qualifier_preserves_verified_grade_and_shape() {
    let (mut data, catalog) = phenmor_data();
    data.classes.get_mut(&RivenClass::Rifle).unwrap().insert(
        "WeaponFireRateMod".into(),
        Base {
            value: 0.01,
            unit: Unit::Percent,
            reverse: false,
        },
    );
    let plain = "Phenmor Visi-satior\n+196.7% Damage\n+96.7% Corrosive\n+103.4% Fire Rate\n-130.9% Critical Chance";
    let qualified = plain.replace(
        "+103.4% Fire Rate\n",
        "+103.4% Fire Rate\n(x2 for Bows/Snipers)\n",
    );
    let plain = project(plain, Some(8), true, Some(&data), Some(&catalog)).unwrap();
    let qualified = project(&qualified, Some(8), true, Some(&data), Some(&catalog)).unwrap();
    assert!(qualified.complete);
    assert!(plain.stats.iter().all(|stat| stat.grade.is_some()));
    assert_eq!(
        qualified
            .stats
            .iter()
            .map(|stat| (&stat.grade, &stat.quality, &stat.curse))
            .collect::<Vec<_>>(),
        plain
            .stats
            .iter()
            .map(|stat| (&stat.grade, &stat.quality, &stat.curse))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        qualified.stats[2].text,
        "+103.4% Fire Rate (x2 for Bows/Snipers)"
    );
}

#[test]
fn uncertain_wrapped_suffix_keeps_verified_body_grades_and_weapon() {
    let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
        assert!(std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none());
        return;
    };
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(models)).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let fixture = include_bytes!("../../recognize/tests/fixtures/riven-preview/dual-ichor.png");
    let decoded = corpus_test_data::decode_png(fixture).unwrap();
    let rgba = decoded.rgba().unwrap();
    let image = ImageView::new(
        decoded.width,
        decoded.height,
        decoded.width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let base = |value| Base {
        value,
        unit: Unit::Percent,
        reverse: false,
    };
    let data = RivenExport {
        affixes: BTreeMap::new(),
        classes: BTreeMap::from([(
            RivenClass::Melee,
            BTreeMap::from([
                ("WeaponElectricityDamageMod".into(), base(0.01)),
                ("WeaponStatusDamage".into(), base(0.01)),
                ("WeaponCritDamageMod".into(), base(0.01)),
                ("WeaponMeleeFinisherDamageMod".into(), base(0.0133)),
            ]),
        )]),
        weapons: BTreeMap::from([(
            "/Lotus/Test/dualichor".into(),
            riven::Weapon {
                name: "Dual Ichor".into(),
                category: "Melee".into(),
                attenuation: Some(1.2),
            },
        )]),
    };
    let sheet = riven::Sheet::parse([(
        riven::SheetTab::Melee,
        "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nDual Ichor,CD AS RANGE or CD/RANGE/AS ELEC SDMG,EFF/SLIDE/FIN,\n",
    )])
    .unwrap();
    let mut cache = Cache::default();
    let sheet = Arc::new(sheet);
    cache.set_sheet(Some(sheet.clone()));
    let Look::Present(Some(view)) = cache
        .read(&image, engine.as_mut(), Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing preview")
    };
    assert!(view.complete, "{view:?}");
    assert_eq!(view.title, "Dual Ichor");
    assert_eq!(view.rank, Some(8));
    assert_eq!(
        view.stats
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        [
            "+111% Electricity",
            "+107.3% Status Damage",
            "+105.6% Critical Damage",
            "-111.7% Finisher Damage"
        ]
    );
    assert_eq!(
        view.stats
            .iter()
            .map(|s| s.grade.as_deref())
            .collect::<Vec<_>>(),
        [Some("S"), Some("A"), Some("A-"), Some("C+")]
    );
    assert_eq!(view.verdict.as_deref(), Some("Excellent"), "{view:?}");
    // A later complete weapon-only read may improve a partial garbled suffix,
    // but cannot replace a different weapon, rank or previously read value.
    let mut previous = view.clone();
    previous.complete = false;
    previous.title = "Dual Ichor Vexi-nlaatis".into();
    assert!(accepts_candidate(&previous, &view, Some(&data)));
    previous.rank = Some(0);
    assert!(!accepts_candidate(&previous, &view, Some(&data)));
    previous.rank = Some(8);
    previous.stats[0].text = "+112% Electricity".into();
    assert!(!accepts_candidate(&previous, &view, Some(&data)));
    previous.stats[0].text = "+111% Electricity".into();
    let mut two_weapons = data.clone();
    two_weapons.weapons.insert(
        "/Lotus/Test/other".into(),
        riven::Weapon {
            name: "Other Blade".into(),
            category: "Melee".into(),
            attenuation: Some(1.2),
        },
    );
    previous.title = "Other Blade Vexi-nlaatis".into();
    assert!(!accepts_candidate(&previous, &view, Some(&two_weapons)));

    let recognize::riven_preview::Observation::Present { mut text, .. } =
        recognize::riven_preview::read_unless(engine.as_mut(), image, Interface::Full, || false)
            .unwrap()
    else {
        panic!("missing OCR")
    };
    assert!(recover_ambiguous_title(&text, 3, Some(&data), &Default::default()).is_some());
    let original = text.clone();
    let mut fake = recognize::FakeEngine::always(Ok(original.clone()));
    let mut late = Cache::default();
    let Look::Present(Some(before)) = late.read(&image, &mut fake, None, None, || false).unwrap()
    else {
        panic!("missing offline read")
    };
    assert!(!before.complete);
    late.attempts = 3;
    late.set_sheet(Some(sheet));
    let Look::Present(Some(after)) = late
        .read(&image, &mut fake, Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing late recovery")
    };
    assert!(after.complete, "{after:?}");
    assert_eq!(after.title, "Dual Ichor");
    assert_eq!(after.verdict.as_deref(), Some("Excellent"));
    assert_eq!(
        fake.requests().len(),
        1,
        "late export must reuse the evidence"
    );

    // A low-confidence suffix on the same title line must not weaken the
    // independently confident weapon words or the body.
    let mut one_line_pixels = rgba.clone();
    for y in 750..768 {
        for x in 1150..1410 {
            let at = (y * decoded.width as usize + x) * 4;
            one_line_pixels[at..at + 3].copy_from_slice(&[20, 20, 20]);
        }
    }
    let one_line_image = ImageView::new(
        decoded.width,
        decoded.height,
        decoded.width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &one_line_pixels,
    )
    .unwrap();
    let mut one_line = original.clone();
    one_line.lines.remove(2);
    one_line.lines.remove(1);
    one_line.lines[0].confidence = 0.85;
    one_line.lines[0].words[2].text = "Vexiplagatis".into();
    one_line.lines[0].words[2].confidence = 0.65;
    let mut fake = recognize::FakeEngine::always(Ok(one_line));
    let mut cache = Cache::default();
    let Look::Present(Some(view)) = cache
        .read(&one_line_image, &mut fake, Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing single-line preview")
    };
    assert!(view.complete, "{view:?}");
    assert_eq!(view.title, "Dual Ichor");
    assert_eq!(view.stats[1].grade.as_deref(), Some("A"));

    let mut variants = Vec::new();
    let mut missing_sign = original.clone();
    missing_sign.lines[3].words[0].text = "111%".into();
    variants.push(missing_sign);
    let mut weak_body = original.clone();
    weak_body.lines[3].confidence = 0.5;
    variants.push(weak_body);
    let mut weak_value = original.clone();
    weak_value.lines[3].words[0].confidence = 0.5;
    variants.push(weak_value);
    let mut extra_row = original.clone();
    extra_row
        .lines
        .push(extra_row.lines.last().unwrap().clone());
    variants.push(extra_row);
    let mut weak_weapon = original.clone();
    weak_weapon.lines[0].words[1].confidence = 0.5;
    variants.push(weak_weapon);
    for raw in variants {
        let mut fake = recognize::FakeEngine::always(Ok(raw));
        let mut cache = Cache::default();
        let result = cache
            .read(&image, &mut fake, Some(&data), None, || false)
            .unwrap();
        if let Look::Present(Some(view)) = result {
            assert!(!view.complete, "{view:?}");
            assert!(view.stats.iter().all(|stat| stat.grade.is_none()));
            assert!(view.verdict.is_none());
        }
    }
    let mut no_rank = rgba.clone();
    let pip = (952 * decoded.width as usize + 1220) * 4;
    no_rank[pip..pip + 3].copy_from_slice(&[20, 20, 20]);
    let image_no_rank = ImageView::new(
        decoded.width,
        decoded.height,
        decoded.width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &no_rank,
    )
    .unwrap();
    let mut fake = recognize::FakeEngine::always(Ok(original));
    let mut cache = Cache::default();
    let Look::Present(Some(view)) = cache
        .read(&image_no_rank, &mut fake, Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing unknown-rank preview")
    };
    assert!(view.complete);
    assert_eq!(view.rank, None);
    assert!(view.stats.iter().all(|stat| stat.grade.is_none()));

    text.lines[0].words[1].confidence = 0.5;
    assert!(recover_ambiguous_title(&text, 3, Some(&data), &Default::default()).is_none());
    text.lines[0].words[1].confidence = 0.99;
    text.lines[0].words[1].text = "Unknown".into();
    assert!(recover_ambiguous_title(&text, 3, Some(&data), &Default::default()).is_none());
    assert!(recover_ambiguous_title(&text, 3, None, &Default::default()).is_none());
}

#[test]
fn native_inline_qualifier_keeps_all_boar_stats_and_verdict() {
    let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
        assert!(std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none());
        return;
    };
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(models)).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let decoded = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/boar.png"
    ))
    .unwrap();
    let rgba = decoded.rgba().unwrap();
    let image = ImageView::new(
        decoded.width,
        decoded.height,
        decoded.width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let path = "/Lotus/Weapons/Tenno/Shotgun/FullAutoShotgun";
    let base = |value| Base {
        value,
        unit: Unit::Percent,
        reverse: false,
    };
    let data = RivenExport {
        affixes: BTreeMap::new(),
        classes: BTreeMap::from([(
            RivenClass::Shotgun,
            BTreeMap::from([
                ("WeaponFireRateMod".into(), base(0.01)),
                ("WeaponStatusDamage".into(), base(0.01)),
                ("WeaponStunChanceMod".into(), base(0.01)),
                ("WeaponSlashDamageMod".into(), base(0.013333)),
            ]),
        )]),
        weapons: BTreeMap::from([(
            path.into(),
            riven::Weapon {
                name: "Boar".into(),
                category: "LongGuns".into(),
                attenuation: Some(1.2),
            },
        )]),
    };
    let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(
        br#"[{"uniqueName":"/Lotus/Weapons/Tenno/Shotgun/FullAutoShotgun","name":"Boar","type":"Shotgun","category":"Primary"}]"#,
    ).unwrap();
    let sheet = riven::Sheet::parse([(riven::SheetTab::Primary,
        "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nBoar,CD/MS/DMG/CC/FR CORRO/VIRAL/SDMG,IMP/REC/ZOOM,\n")]).unwrap();
    let mut cache = Cache::default();
    cache.set_sheet(Some(Arc::new(sheet)));
    let Look::Present(Some(view)) = cache
        .read(
            &image,
            engine.as_mut(),
            Some(&data),
            Some(&Arc::new(catalog)),
            || false,
        )
        .unwrap()
    else {
        panic!("missing preview")
    };
    assert!(view.complete, "{view:?}");
    assert_eq!(view.title, "Boar");
    assert_eq!(view.rank, Some(8));
    assert_eq!(
        view.stats
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        [
            "+105.8% Fire Rate (x2 for Bows)",
            "+100.2% Status Damage",
            "+95.7% Status Chance",
            "-104.8% Slash",
        ]
    );
    assert_eq!(
        view.stats
            .iter()
            .map(|s| s.grade.as_deref())
            .collect::<Vec<_>>(),
        [Some("A-"), Some("B"), Some("C+"), Some("B+")]
    );
    assert_eq!(view.verdict.as_deref(), Some("Mixed"));

    // The selected/cycle route uses the same qualifier grammar and complete-shape gate.
    let cycle_text = "Boar Croni-test\n+105.8% Fire Rate (x2 for\nBows)\n+100.2% Status Damage\n+95.7% Status Chance\n-104.8% Slash";
    let no_space = cycle_text.replace("Rate (", "Rate(");
    let preview = project(&no_space, Some(8), true, Some(&data), None).unwrap();
    assert!(preview.complete);
    assert_eq!(preview.stats[0].text, "+105.8% Fire Rate (x2 for Bows)");
    let weapon = data.weapons.get(path).unwrap();
    let cycle_rows = crate::riven_overlay::roll(
        cycle_text,
        true,
        Some(8),
        Some((weapon, RivenClass::Shotgun)),
        Some(&data),
    );
    assert_eq!(
        cycle_rows
            .iter()
            .map(|row| (&row.text, &row.grade))
            .collect::<Vec<_>>(),
        view.stats
            .iter()
            .map(|row| (&row.text, &row.grade))
            .collect::<Vec<_>>()
    );
    for malformed in [
        cycle_text.replace("Bows)", "Bows"),
        cycle_text.replace("x2 for", "x3 for"),
        cycle_text.replace("Bows)", "+17% Multishot"),
    ] {
        assert!(cycle::has_unread_card_stat(&malformed));
        let rows = crate::riven_overlay::roll(
            &malformed,
            true,
            Some(8),
            Some((weapon, RivenClass::Shotgun)),
            Some(&data),
        );
        assert!(rows.iter().all(|row| row.grade.is_none()), "{rows:?}");
        assert!(rows.iter().any(|row| row.text == "+100.2% Status Damage"));
        assert!(rows.iter().any(|row| row.text == "-104.8% Slash"));
        let preview = project(&malformed, Some(8), true, Some(&data), None).unwrap();
        assert!(!preview.complete);
        assert!(preview.stats.iter().all(|row| row.grade.is_none()));
    }
}
