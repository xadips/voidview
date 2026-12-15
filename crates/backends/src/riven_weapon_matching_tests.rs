use super::identity::joined_title_boundary;
use super::*;
use crate::riven_overlay::{exact_weapon_prefix, identified_weapon, weapon_family};
use recognize::riven_preview::SideLabels;

fn weapon(name: &str, category: &str) -> riven::Weapon {
    riven::Weapon {
        name: name.into(),
        category: category.into(),
        attenuation: Some(1.2),
    }
}

fn data() -> RivenExport {
    let mut data = export();
    data.weapons = [
        ("ogris", weapon("Ogris", "LongGuns")),
        ("kuva", weapon("Kuva Ogris", "LongGuns")),
        ("verglas", weapon("Verglas", "SentinelWeapons")),
        ("verglas_prime", weapon("Verglas Prime", "SentinelWeapons")),
        ("other", weapon("Different", "Pistols")),
    ]
    .into_iter()
    .map(|(key, value)| (format!("/Lotus/Test/{key}"), value))
    .collect();
    data
}

#[test]
fn identical_export_aliases_require_known_matching_grading_inputs() {
    let mut data = data();
    data.weapons
        .insert("/Lotus/Test/a".into(), weapon("Test Pistol", "Pistols"));
    data.weapons
        .insert("/Lotus/Test/b".into(), weapon("Test Pistol", "Pistols"));
    let side = SideLabels {
        fits_in: Some("Test Pistol".into()),
        card_type: Some("Pistol Riven Mod".into()),
    };
    assert_eq!(
        find_with_side(&data, "Test Pistol Acri", None, &side).map(|(_, c)| c),
        Some(RivenClass::Pistol)
    );
    assert!(exact_weapon_prefix(&data, "Test Pistol Acri"));
    for (category, attenuation, path) in [
        ("Melee", Some(1.2), "/Lotus/Test/b"),
        ("Pistols", Some(0.8), "/Lotus/Test/b"),
        ("Pistols", None, "/Lotus/Test/b"),
        ("Pistols", Some(1.2), "/Lotus/Modular/b"),
    ] {
        let mut bad = data.clone();
        bad.weapons.remove("/Lotus/Test/b");
        let mut other = weapon("Test Pistol", category);
        other.attenuation = attenuation;
        bad.weapons.insert(path.into(), other);
        assert!(identified_weapon(&bad, "Test Pistol Acri").is_none());
        assert!(identity::exact_side_weapon(&bad, &side).is_none());
    }
    let mut unknown = data.clone();
    for item in unknown
        .weapons
        .values_mut()
        .filter(|w| w.name == "Test Pistol")
    {
        item.category = "Unknown".into();
    }
    assert!(identified_weapon(&unknown, "Test Pistol Acri").is_none());
}

#[test]
fn matching_is_bounded_unique_exact_first_and_ignores_affixes() {
    let mut data = data();
    data.weapons
        .insert("/Lotus/Test/mk1".into(), weapon("MK1-Braton", "LongGuns"));
    data.weapons
        .insert("/Lotus/Test/efv".into(), weapon("EFV-5 Jupiter", "Pistols"));
    for (read, expected) in [
        ("Oqris Parci-satiata", "Ogris"),
        ("oqris", "Ogris"),
        ("Veralas Crita-argitin", "Verglas"),
        ("VErglaS Crita-argitin", "Verglas"),
        ("Kuva Oqris Test", "Kuva Ogris"),
        ("Verglas Prime Acri", "Verglas Prime"),
        ("MK1-Braton Acri", "MK1-Braton"),
        ("MK1-Bratonz Acri", "MK1-Braton"),
        ("MK1Braton Acri", "MK1-Braton"),
        ("EFV-5 Jupitar Crita", "EFV-5 Jupiter"),
    ] {
        assert_eq!(
            identified_weapon(&data, read).map(|(_, w)| w.name.as_str()),
            Some(expected),
            "{read}"
        );
    }
    let text = "EFV-5 Jupitar Crita\n+1% Status Chance\n+2% Critical Chance";
    assert_eq!(
        project(text, Some(0), true, Some(&data), None)
            .unwrap()
            .title,
        "EFV-5 Jupiter Crita"
    );
    assert!(!exact_weapon_prefix(&data, "Oqris Parci"));
    assert!(exact_weapon_prefix(&data, "OGRIS Parci"));
    assert_eq!(
        weapon_family(&data, &weapon("Verglas Prime", "SentinelWeapons")),
        "verglas"
    );
    assert_eq!(
        weapon_family(&data, &weapon("Unknown Verglas", "SentinelWeapons")),
        "unknown verglas"
    );
    assert_eq!(
        weapon_family(
            &RivenExport::default(),
            &weapon("Verglas Prime", "SentinelWeapons")
        ),
        "verglas prime"
    );
    assert!(identified_weapon(&data, "oqrix Parci").is_none());
    assert!(identified_weapon(&data, "O%gris Parci").is_none());
    assert!(identified_weapon(&data, "Unknown Ogris").is_none());
    data.weapons.insert(
        "/Lotus/Test/other_ogris".into(),
        weapon("Opris", "LongGuns"),
    );
    assert!(
        identified_weapon(&data, "Oqris Test").is_none(),
        "two families tie"
    );
    assert_eq!(
        identified_weapon(&data, "Ogris Test").unwrap().1.name,
        "Ogris",
        "exact wins"
    );
    data.weapons.insert(
        "/Lotus/Modular/weapon".into(),
        weapon("Varglas", "SentinelWeapons"),
    );
    assert_eq!(
        identified_weapon(&data, "Veralas Test").unwrap().1.name,
        "Verglas"
    );
    data.weapons
        .insert("/Lotus/Test/duplicate".into(), weapon("Ogris", "LongGuns"));
    assert!(identified_weapon(&data, "Ogris Test").is_none());
}

#[test]
fn fuzzy_current_and_cycle_share_the_identity_gate() {
    let mut data = data();
    data.weapons
        .insert("/Lotus/Test/melee".into(), weapon("Ether Daggers", "Melee"));
    let card = recognize::riven::Current {
        text: "Ether Daggerz Acri\n+10% Status Chance\n+20% Critical Chance".into(),
        complete: true,
        rank: Some(8),
    };
    let view = crate::riven_overlay::current_view(&card, Some(&data), None);
    assert_eq!(view.old_details.weapon.as_deref(), Some("Ether Daggers"));
    assert_eq!(view.old_details.suffix.as_deref(), Some("Acri"));
    let comparison = recognize::riven::Comparison {
        old: card.text.clone(),
        new: card.text.replace("Daggerz", "Daggers"),
        old_complete: true,
        new_complete: true,
        rank: Some(8),
    };
    let view = crate::riven_overlay::view(&comparison, Some(&data), None);
    assert_eq!(view.old_details.weapon.as_deref(), Some("Ether Daggers"));
    assert_eq!(view.new_details.weapon.as_deref(), Some("Ether Daggers"));
}

#[test]
fn companion_class_requires_exact_labels_and_consistent_family() {
    let data = data();
    let side = SideLabels {
        fits_in: Some("Verglas Prime".into()),
        card_type: Some("Rifle Riven Mod".into()),
    };
    let lookup = |side: &SideLabels| find_with_side(&data, "Veralas Crita", None, side);
    assert_eq!(
        lookup(&side).map(|(w, c)| (w.name.as_str(), c)),
        Some(("Verglas", RivenClass::Rifle))
    );
    let mut x = side.clone();
    x.fits_in = Some("Vergla".into());
    assert!(lookup(&x).is_none());
    x.fits_in = Some("Different".into());
    assert!(lookup(&x).is_none());
    assert!(find_with_side(&data, "Verglas Crita", None, &x).is_none());
    x = side.clone();
    x.card_type = Some("Rifle Riven Mod extra".into());
    assert!(lookup(&x).is_none());
    x.card_type = None;
    assert!(lookup(&x).is_none());

    let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(
        br#"[
        {"uniqueName":"/Lotus/Test/ogris","name":"Ogris","type":"Rifle","category":"Primary"},
        {"uniqueName":"/Lotus/Test/kuva","name":"Kuva Ogris","type":"Shotgun","category":"Primary"}
    ]"#,
    )
    .unwrap();
    let primary = SideLabels {
        fits_in: Some("Kuva Ogris".into()),
        card_type: Some("Rifle Riven Mod".into()),
    };
    assert!(find_with_side(&data, "Oqris Test", Some(&catalog), &primary).is_none());
    let mut different_type = primary;
    different_type.fits_in = Some("Ogris".into());
    different_type.card_type = Some("Pistol Riven Mod".into());
    assert!(find_with_side(&data, "Ogris Test", Some(&catalog), &different_type).is_none());
}

#[test]
fn side_labels_require_header_confidence_and_stop_on_cancellation() {
    let mut pixels = card();
    rectangle(&mut pixels, 2250, 975, 100, 14, [230, 230, 230]);
    let image = frame(&pixels);
    let script = recognize::FakeScript::new();
    script.push(Ok(output(&["FITS OUT"])));
    let mut engine = recognize::FakeEngine::with_script(script);
    let side = riven_preview::side_labels_unless(&mut engine, image, Interface::Full, || false)
        .unwrap()
        .unwrap();
    assert_eq!(side, SideLabels::default());
    assert_eq!(engine.requests().len(), 1);

    let mut weak = output(&["FITS IN"]);
    weak.lines[0].words[0].confidence = 0.89;
    let mut engine = recognize::FakeEngine::always(Ok(weak));
    assert_eq!(
        riven_preview::side_labels_unless(&mut engine, image, Interface::Full, || false)
            .unwrap()
            .unwrap(),
        SideLabels::default()
    );
    assert_eq!(engine.requests().len(), 1);

    let script = recognize::FakeScript::new();
    script.push(Ok(output(&["FITS IN"])));
    let mut engine = recognize::FakeEngine::with_script(script);
    let calls = std::cell::Cell::new(0);
    let result = riven_preview::side_labels_unless(&mut engine, image, Interface::Full, || {
        calls.set(calls.get() + 1);
        calls.get() >= 3
    })
    .unwrap();
    assert!(result.is_none());
    assert_eq!(engine.requests().len(), 1);
}

#[test]
fn requires_models_pinned_native_weapon_labels_and_bounded_multiplier_retry() {
    let Some(mut engine) = crate::test_models::model() else {
        return;
    };
    let decode = |bytes| corpus_test_data::decode_png(bytes).unwrap();
    let decoded = decode(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/verglas.png"
    ));
    let rgba = decoded.rgba().unwrap();
    let image = ImageView::new(
        decoded.width,
        decoded.height,
        decoded.width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let side = riven_preview::side_labels_unless(engine.as_mut(), image, Interface::Full, || false)
        .unwrap()
        .unwrap();
    println!("side labels: {side:?}");
    assert_eq!(side.fits_in.as_deref(), Some("Verglas"));
    assert_eq!(side.card_type.as_deref(), Some("Rifle Riven Mod"));
    let read =
        riven_preview::read_unless(engine.as_mut(), image, Interface::Full, || false).unwrap();
    let riven_preview::Observation::Present { text, located } = read else {
        panic!("missing Verglas card")
    };
    println!(
        "Verglas OCR: {:?}; uncertain={:?} complete={}",
        text.text(),
        riven_preview::uncertain_title_rows(&image, &located, &text),
        riven_preview::complete_card(&image, &located, &text)
    );
    let mut data = data();
    let percent = |value| Base {
        value,
        unit: Unit::Percent,
        reverse: false,
    };
    let multiplier = Base {
        value: 0.005,
        unit: Unit::Multiplier,
        reverse: false,
    };
    data.classes.insert(
        RivenClass::Rifle,
        BTreeMap::from([
            ("WeaponClipMaxMod".into(), percent(0.005555)),
            ("WeaponCritChanceMod".into(), percent(0.016666)),
            ("WeaponFactionDamageGrineer".into(), multiplier),
        ]),
    );
    let (recovered, covered, _) = preview_text(&image, &located, text.clone(), Some(&data), &side);
    assert!(covered);
    assert!(recovered.starts_with("Verglas\n"));
    let mut absent = side.clone();
    absent.fits_in = None;
    assert!(!preview_text(&image, &located, text.clone(), Some(&data), &absent).1);
    let mut conflicting = side.clone();
    conflicting.fits_in = Some("Different".into());
    assert!(!preview_text(&image, &located, text.clone(), Some(&data), &conflicting).1);
    let mut weak_alternate = text.clone();
    weak_alternate.lines[1].words[0].confidence = 0.84;
    assert!(!preview_text(&image, &located, weak_alternate, Some(&data), &side).1);
    let mut missing_body = text.clone();
    missing_body.lines.remove(3);
    assert!(!preview_text(&image, &located, missing_body, Some(&data), &side).1);
    let mut conflicting_title = text.clone();
    conflicting_title.lines[0].words[0].text = "Different".into();
    assert!(!preview_text(&image, &located, conflicting_title, Some(&data), &side).1);
    let sheet = riven::Sheet::parse([(riven::SheetTab::Companion, "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nVerglas,CC MS CD/FR/DMG or MS FR DMG/SC/ELEMENT,DTI,\n")]).unwrap();
    let sheet = Arc::new(sheet);
    let mut cache = Cache::default();
    cache.set_sheet(Some(sheet.clone()));
    let Look::Present(Some(view)) = cache
        .read(&image, engine.as_mut(), Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing preview")
    };
    println!("Verglas projected: {view:?}");
    assert!(view.title.starts_with("Verglas"));
    assert_eq!(view.stats.len(), 3);
    assert_eq!(view.rank, Some(0));
    assert!(view.complete);
    assert!(view.verdict.is_some());

    // The validated geometry and same-frame labels survive until a late export arrives.
    let script = recognize::FakeScript::new();
    script.push(Ok(text.clone()));
    script.push(Ok(output(&["FITS IN"])));
    script.push(Ok(output(&["Verglas"])));
    script.push(Ok(output(&["Rifle Riven Mod"])));
    let mut fake = recognize::FakeEngine::with_script(script);
    let mut late = Cache::default();
    late.set_sheet(Some(sheet));
    let Look::Present(Some(before)) = late.read(&image, &mut fake, None, None, || false).unwrap()
    else {
        panic!("missing partial card")
    };
    assert!(!before.complete);
    late.retry_at = None;
    let Look::Present(Some(after)) = late
        .read(&image, &mut fake, Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing reprojection")
    };
    assert!(after.complete);
    assert_eq!(after.title, "Verglas");
    assert_eq!(after.verdict.as_deref(), Some("Poor"));
    assert_eq!(fake.requests().len(), 4);

    let decoded = decode(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/ogris.png"
    ));
    let rgba = decoded.rgba().unwrap();
    let image = ImageView::new(
        decoded.width,
        decoded.height,
        decoded.width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    data.classes.get_mut(&RivenClass::Rifle).unwrap().extend([
        ("WeaponDamageAmountMod".into(), percent(0.018333)),
        ("WeaponFireIterationsMod".into(), percent(0.01)),
        ("WeaponAmmoEfficiency".into(), percent(-0.005)),
    ]);
    let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(
        br#"[
        {"uniqueName":"/Lotus/Test/ogris","name":"Ogris","type":"Rifle","category":"Primary"}
    ]"#,
    )
    .unwrap();
    let sheet = riven::Sheet::parse([(riven::SheetTab::Primary, "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nOgris,MS DMG MAG/PFS or AEFF DMG/MS/SC/TOX/MAG/PFS,ZOOM/REC/CC/SC/SD/DTI/DTG/DTC,\n")]).unwrap();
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
        panic!("missing Ogris preview")
    };
    println!("Ogris projected: {view:?}");
    assert!(view.title.starts_with("Ogris"));
    assert!(view.complete, "{view:?}");
    assert_eq!(view.stats.len(), 4);
    assert_eq!(view.stats[3].text, "x0.62 Damage to Grineer");
    assert!(view.stats.iter().any(|s| s.grade.is_some()));
    assert!(view.verdict.is_some());
}

#[test]
fn joined_title_requires_a_catalogue_weapon_and_corroborating_evidence() {
    let mut data = data();
    data.weapons
        .insert("/Lotus/Test/torid".into(), weapon("Torid", "LongGuns"));
    data.weapons.insert(
        "/Lotus/Test/torid_prime".into(),
        weapon("Torid Prime", "LongGuns"),
    );
    data.weapons.insert(
        "/Lotus/Test/interior_uppercase".into(),
        weapon("ToridFraga", "LongGuns"),
    );
    let affixes = [
        ("blast", "fraga", "tus"),
        ("multishot", "sati", "can"),
        ("critical", "acri", "tis"),
    ]
    .into_iter()
    .map(|(tag, prefix, suffix)| {
        (
            tag.into(),
            riven::export::Affixes {
                prefix: prefix.into(),
                suffix: suffix.into(),
            },
        )
    })
    .collect();
    data.affixes.insert(RivenClass::Rifle, affixes);
    let no_side = SideLabels::default();
    let title = "ToridFraga-satitis";
    assert_eq!(joined_title_boundary(&data, title, &no_side), Some(5));
    assert_eq!(
        joined_title_boundary(&data, "Torid PrimeFraga-satitis", &no_side),
        Some(11)
    );
    assert_eq!(
        joined_title_boundary(&data, "Torid Fraga-satitis", &no_side),
        None
    );
    assert_eq!(joined_title_boundary(&data, "ToridFraga", &no_side), None);
    assert_eq!(
        joined_title_boundary(&data, "ToridFragabogus", &no_side),
        None
    );
    assert_eq!(
        joined_title_boundary(&data, "UnknownFraga-satitis", &no_side),
        None
    );
    assert_eq!(
        joined_title_boundary(&data, "ToridFraga-Satitis", &no_side),
        None
    );
    let exact_side = SideLabels {
        fits_in: Some("Torid".into()),
        card_type: Some("Rifle Riven Mod".into()),
    };
    let mut legacy = data.clone();
    legacy.affixes.clear();
    assert_eq!(joined_title_boundary(&legacy, title, &no_side), None);
    assert_eq!(joined_title_boundary(&legacy, title, &exact_side), Some(5));
    let mut wrong_class = legacy.clone();
    wrong_class
        .affixes
        .insert(RivenClass::Melee, data.affixes[&RivenClass::Rifle].clone());
    assert_eq!(joined_title_boundary(&wrong_class, title, &no_side), None);
    let conflict = SideLabels {
        fits_in: Some("Different".into()),
        card_type: Some("Pistol Riven Mod".into()),
    };
    assert_eq!(joined_title_boundary(&data, title, &conflict), None);
    assert_eq!(
        joined_title_boundary(&data, "ToridFraga Acri", &exact_side),
        None
    );
    assert_eq!(
        joined_title_boundary(&data, "Torid BogusFraga-satitis", &exact_side),
        None
    );
    data.weapons
        .insert("/Lotus/Test/duplicate".into(), weapon("Torid", "LongGuns"));
    assert_eq!(joined_title_boundary(&data, title, &no_side), None);
}

#[test]
fn joined_title_produces_a_complete_graded_preview() {
    let path = "/Lotus/Test/torid";
    let base = |value| Base {
        value,
        unit: Unit::Percent,
        reverse: false,
    };
    let mut data = export();
    data.weapons
        .insert(path.into(), weapon("Torid", "LongGuns"));
    data.classes.insert(
        RivenClass::Rifle,
        BTreeMap::from([
            ("WeaponFireIterationsMod".into(), base(0.01)),
            ("WeaponBlastDamageMod".into(), base(0.01)),
            ("WeaponCritDamageMod".into(), base(0.013333)),
            ("WeaponZoomFovMod".into(), base(0.006666)),
        ]),
    );
    data.affixes.insert(
        RivenClass::Rifle,
        [
            ("blast", "fraga", "tus"),
            ("multishot", "sati", "can"),
            ("critical", "acri", "tis"),
        ]
        .into_iter()
        .map(|(tag, prefix, suffix)| {
            (
                tag.into(),
                riven::export::Affixes {
                    prefix: prefix.into(),
                    suffix: suffix.into(),
                },
            )
        })
        .collect(),
    );
    let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Test/torid","name":"Torid","type":"Rifle","category":"Primary"}]"#).unwrap();
    let sheet = riven::Sheet::parse([(
        riven::SheetTab::Primary,
        "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nTorid,MS/CD/BLAST,ZOOM,\n",
    )])
    .unwrap();
    let text = "ToridFraga-satitis\n+107.2% Multishot\n+109.7% Blast\n+121.6% Critical Damage\n-51.7% Zoom";
    let mut preview = project(text, Some(8), true, Some(&data), Some(&catalog)).unwrap();
    assert_eq!(preview.title, "Torid Fraga-satitis");
    assert!(preview.complete);
    assert_eq!(
        preview
            .stats
            .iter()
            .map(|stat| stat.grade.as_deref())
            .collect::<Vec<_>>(),
        [Some("A"), Some("A+"), Some("F"), Some("A-")]
    );
    apply_verdict(&mut preview, Some(&data), Some(&catalog), Some(&sheet));
    assert!(preview.verdict.is_some());
}

#[test]
fn joined_title_split_still_requires_each_printed_row() {
    let data = data();
    let pixels = card();
    let image = frame(&pixels);
    let located = riven_preview::locate(&image, Interface::Full).unwrap();
    let side = SideLabels {
        fits_in: Some("Ogris".into()),
        card_type: Some("Rifle Riven Mod".into()),
    };
    let rows = [
        "OgrisFraga-satitis",
        "+1% Status Chance",
        "+2% Critical Chance",
        "-3% Multishot",
    ];
    let (text, covered, _) = preview_text(&image, &located, output(&rows), Some(&data), &side);
    assert!(covered);
    assert!(text.starts_with("Ogris Fraga-satitis\n"));
    let (text, covered, _) = preview_text(&image, &located, output(&rows[..3]), Some(&data), &side);
    assert!(!covered);
    assert!(text.starts_with("Ogris Fraga-satitis\n"));
}

#[test]
fn wrapped_title_and_wrapped_stat_preserve_body_without_guessing_affix() {
    let mut data = data();
    data.classes.get_mut(&RivenClass::Rifle).unwrap().insert(
        "WeaponWeakpointDamage".into(),
        Base {
            value: 1.0,
            unit: Unit::Percent,
            reverse: false,
        },
    );
    data.affixes.insert(
        RivenClass::Rifle,
        [
            ("first", "eni", "foo"),
            ("second", "sati", "bar"),
            ("third", "third", "tis"),
        ]
        .into_iter()
        .map(|(tag, prefix, suffix)| {
            (
                tag.into(),
                riven::export::Affixes {
                    prefix: prefix.into(),
                    suffix: suffix.into(),
                },
            )
        })
        .collect(),
    );
    let body = "+12% Status Chance\n+14% Weak Point\nDamage\n+10% Critical Chance";
    let good = project(
        &format!("Ogris Eni-\nsatitis\n{body}"),
        Some(8),
        true,
        Some(&data),
        None,
    )
    .unwrap();
    assert!(good.complete);
    assert_eq!(good.title, "Ogris Eni-satitis");
    assert_eq!(good.stats[1].text, "+14% Weak Point Damage");
    let uncertain = project(
        &format!("Ogris Eni-\nunknown\n{body}"),
        Some(8),
        true,
        Some(&data),
        None,
    )
    .unwrap();
    assert!(uncertain.complete);
    assert_eq!(uncertain.title, "Ogris");
    assert_eq!(uncertain.stats, good.stats);
    let unsupported = project(
        &format!("Ogris Eni-\nsatitis\n{body}\n-8% Unsupported"),
        Some(8),
        true,
        Some(&data),
        None,
    )
    .unwrap();
    assert!(!unsupported.complete);
    let incomplete = project(
        &format!("Ogris Eni-\nsatitis\n{body}"),
        Some(8),
        false,
        Some(&data),
        None,
    )
    .unwrap();
    assert!(!incomplete.complete);
}

#[test]
fn uncertain_wrapped_affix_is_verified_or_reduced_to_weapon_without_losing_body() {
    let mut data = data();
    data.affixes.insert(
        RivenClass::Rifle,
        [
            ("a", "cari", "foo"),
            ("b", "visi", "bar"),
            ("c", "other", "can"),
        ]
        .into_iter()
        .map(|(tag, prefix, suffix)| {
            (
                tag.into(),
                riven::export::Affixes {
                    prefix: prefix.into(),
                    suffix: suffix.into(),
                },
            )
        })
        .collect(),
    );
    let mut pixels = card();
    rectangle(&mut pixels, 1135, 680, 290, 195, [20, 20, 20]);
    for i in 0..6 {
        rectangle(&mut pixels, 1145, 704 + i * 28, 180, 12, [190, 100, 210]);
    }
    let frame = frame(&pixels);
    let located = riven_preview::locate(&frame, Interface::Full).unwrap();
    let mut read = output(&[
        "Ogris Cari-",
        "Visican",
        "+1% Status Chance",
        "+2% Critical Chance",
        "+3% Multishot",
        "-4% Toxin",
    ]);
    for line in &mut read.lines {
        line.bbox.y -= 15;
        line.words[0].bbox.y -= 15;
    }
    read.lines[1].bbox.x = 50;
    read.lines[1].bbox.width = 40;
    read.lines[1].words[0].bbox = read.lines[1].bbox;
    read.lines[1].confidence = 0.88;
    read.lines[1].words[0].confidence = 0.88;
    let side = SideLabels {
        fits_in: Some("Ogris".into()),
        card_type: Some("Rifle Riven Mod".into()),
    };
    let (text, covered, _) = preview_text(&frame, &located, read.clone(), Some(&data), &side);
    assert!(covered);
    assert!(text.starts_with("Ogris Cari-visican\n"));
    let view = project_with_side(&text, Some(8), covered, Some(&data), None, &side).unwrap();
    assert!(view.complete);
    assert_eq!(view.stats.len(), 4);
    let mut confident = read.clone();
    confident.lines[1].confidence = 0.99;
    confident.lines[1].words[0].confidence = 0.99;
    assert!(riven_preview::complete_card(&frame, &located, &confident));
    let (text, covered, _) = preview_text(&frame, &located, confident, Some(&data), &side);
    let view = project_with_side(&text, Some(8), covered, Some(&data), None, &side).unwrap();
    assert!(view.complete);
    assert_eq!(view.title, "Ogris Cari-visican");
    let mut confident_unknown = read.clone();
    confident_unknown.lines[1].confidence = 0.99;
    confident_unknown.lines[1].words[0].confidence = 0.99;
    confident_unknown.lines[1].words[0].text = "Bogus".into();
    let (text, covered, _) = preview_text(&frame, &located, confident_unknown, Some(&data), &side);
    let view = project_with_side(&text, Some(8), covered, Some(&data), None, &side).unwrap();
    assert!(view.complete);
    assert_eq!(view.title, "Ogris");
    assert_eq!(view.stats.len(), 4);
    let mut unknown = read.clone();
    unknown.lines[1].words[0].text = "Bogus".into();
    let (text, covered, _) = preview_text(&frame, &located, unknown, Some(&data), &side);
    assert!(covered);
    assert!(text.starts_with("Ogris\n"));
    let mut weak = read.clone();
    weak.lines[1].words[0].confidence = 0.6;
    let (text, covered, _) = preview_text(&frame, &located, weak, Some(&data), &side);
    assert!(covered);
    assert!(text.starts_with("Ogris\n"));
    let mut missing_body = read.clone();
    missing_body.lines.remove(4);
    assert!(!preview_text(&frame, &located, missing_body, Some(&data), &side).1);
    let mut missing_title = read.clone();
    missing_title.lines.remove(1);
    let (text, covered, _) = preview_text(&frame, &located, missing_title, Some(&data), &side);
    assert!(covered);
    assert!(text.starts_with("Ogris\n"));
    assert!(
        project_with_side(&text, Some(8), covered, Some(&data), None, &side)
            .unwrap()
            .complete
    );
    let mut unread_body = read.clone();
    unread_body.lines[3].confidence = 0.5;
    assert!(!preview_text(&frame, &located, unread_body, Some(&data), &side).1);
    let wrong_side = SideLabels {
        fits_in: Some("Different".into()),
        card_type: Some("Pistol Riven Mod".into()),
    };
    assert!(identity::recover_verified_wrapped_title(&read, 2, Some(&data), &wrong_side).is_none());
    let wrong_class = SideLabels {
        fits_in: Some("Ogris".into()),
        card_type: Some("Shotgun Riven Mod".into()),
    };
    assert!(
        identity::recover_verified_wrapped_title(&read, 2, Some(&data), &wrong_class).is_none()
    );
    let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Test/ogris","name":"Ogris","type":"Rifle","category":"Primary"}]"#).unwrap();
    assert!(identity::find_with_side(&data, "Ogris", Some(&catalog), &wrong_side).is_none());
    let (text, covered, _) = preview_text(&frame, &located, read, Some(&data), &wrong_side);
    let view = project_with_side(
        &text,
        Some(8),
        covered,
        Some(&data),
        Some(&catalog),
        &wrong_side,
    )
    .unwrap();
    assert!(view.stats.iter().all(|stat| stat.grade.is_none()));
}

#[test]
fn dense_card_keeps_multiple_continuations_and_rejects_missing_numeric_evidence() {
    let mut data = data();
    let base = Base {
        value: 0.01,
        unit: Unit::Percent,
        reverse: false,
    };
    data.classes.get_mut(&RivenClass::Rifle).unwrap().extend([
        ("WeaponClipMaxMod".into(), base),
        ("WeaponMagazineReloadHolstered".into(), base),
        ("WeaponZoomFovMod".into(), base),
    ]);
    let mut pixels = card();
    rectangle(&mut pixels, 1135, 680, 290, 195, [20, 20, 20]);
    let starts = [636, 674, 702, 732, 753, 778, 804, 829, 855];
    for y in starts {
        rectangle(&mut pixels, 1160, y, 170, 12, [190, 100, 210]);
    }
    let frame = frame(&pixels);
    let located = riven_preview::locate(&frame, Interface::Full).unwrap();
    assert_eq!(located.regions.text.y, 300);
    let mut raw = output(&[
        "Ogris Parci-",
        "toxitin",
        "+51.4% Magazine",
        "Capacity",
        "+105.6% Magazine",
        "Reloaded/s when",
        "Holstered",
        "+102% Toxin",
        "-38.4% Zoom",
    ]);
    for (line, y) in raw.lines.iter_mut().zip(starts) {
        line.bbox.y = (y - 600) / 2 - 1;
        line.words[0].bbox = line.bbox;
    }
    let side = SideLabels::default();
    let (text, covered, _) = preview_text(&frame, &located, raw.clone(), Some(&data), &side);
    assert!(covered);
    let view = project(&text, Some(8), covered, Some(&data), None).unwrap();
    assert!(view.complete);
    assert_eq!(
        view.stats
            .iter()
            .map(|stat| stat.text.as_str())
            .collect::<Vec<_>>(),
        [
            "+51.4% Magazine Capacity",
            "+105.6% Magazine Reloaded/s when Holstered",
            "+102% Toxin",
            "-38.4% Zoom",
        ]
    );
    let mut missing = raw.clone();
    missing.lines.remove(4);
    assert!(!preview_text(&frame, &located, missing, Some(&data), &side).1);
    let mut unread = raw.clone();
    unread.lines[4].words[0].text = "105.6% Magazine".into();
    let (text, covered, _) = preview_text(&frame, &located, unread, Some(&data), &side);
    let view = project(&text, Some(8), covered, Some(&data), None).unwrap();
    assert!(!view.complete);
    assert!(view.stats.iter().all(|stat| stat.grade.is_none()));
}

#[test]
fn dropped_internal_weapon_spaces_require_a_unique_exact_prefix() {
    let mut data = data();
    for (path, name) in [
        ("coda", "Coda Bassocyst"),
        ("prime", "Coda Bassocyst Prime"),
        ("multi", "Kuva Iron Fan"),
    ] {
        data.weapons
            .insert(format!("/Lotus/Test/{path}"), weapon(name, "LongGuns"));
    }
    let repair = |data: &RivenExport, text: &str, side: &SideLabels| {
        let mut repaired = text.to_owned();
        for index in joined_title_boundaries(data, text, side).into_iter().rev() {
            repaired.insert(index, ' ');
        }
        repaired
    };
    let no_side = SideLabels::default();
    assert_eq!(
        repair(&data, "CodaBassocyst Sati-acrivo", &no_side),
        "Coda Bassocyst Sati-acrivo"
    );
    assert_eq!(
        repair(&data, "CodaBassocystPrime Sati-acrivo", &no_side),
        "Coda Bassocyst Prime Sati-acrivo"
    );
    assert_eq!(
        repair(&data, "KuvaIronFan Sati-acrivo", &no_side),
        "Kuva Iron Fan Sati-acrivo"
    );
    let exact = SideLabels {
        fits_in: Some("Coda Bassocyst".into()),
        ..Default::default()
    };
    assert_eq!(
        repair(&data, "CodaBassocystSati-acrivo", &exact),
        "Coda Bassocyst Sati-acrivo"
    );
    let conflict = SideLabels {
        fits_in: Some("Different".into()),
        ..Default::default()
    };
    assert_eq!(
        repair(&data, "CodaBassocyst Sati-acrivo", &conflict),
        "CodaBassocyst Sati-acrivo"
    );
    assert_eq!(
        repair(&data, "Codabassocyst Sati-acrivo", &no_side),
        "Codabassocyst Sati-acrivo"
    );
    data.weapons.insert(
        "/Lotus/Test/spaced_collision".into(),
        weapon("Coda BassocystPrime", "LongGuns"),
    );
    assert_eq!(
        repair(&data, "CodaBassocystPrime Sati-acrivo", &no_side),
        "CodaBassocystPrime Sati-acrivo"
    );
    data.weapons.insert(
        "/Lotus/Test/exact".into(),
        weapon("CodaBassocyst", "LongGuns"),
    );
    assert_eq!(
        repair(&data, "CodaBassocyst Sati-acrivo", &no_side),
        "CodaBassocyst Sati-acrivo"
    );
}
