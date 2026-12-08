use super::*;

#[test]
fn requires_models_native_cedo_weak_affix_keeps_verified_weapon_and_grades() {
    let Some(mut engine) = model() else { return };
    let (width, height, rgba) = fixture(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/cedo-ignitox.png"
    ));
    let image = ImageView::new(
        width,
        height,
        width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let mut data = damage_replay_data();
    // Give the conflicting class gradeable bases so lack of data cannot mask a bad class.
    data.classes.insert(
        RivenClass::Rifle,
        data.classes[&RivenClass::Shotgun].clone(),
    );
    let mut cache = Cache::default();
    cache.set_sheet(Some(damage_replay_sheet()));
    let Look::Present(Some(first)) = cache
        .read(&image, engine.as_mut(), Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing Cedo preview")
    };
    assert!(first.complete);
    assert_eq!(first.title, "Cedo");
    assert_eq!(first.rank, Some(8));
    assert!(first.stats.iter().all(|stat| stat.grade.is_none()));

    let mut fake =
        recognize::FakeEngine::always(Err(recognize::OcrError::Engine("unexpected OCR")));
    let expected = [
        ("+124.8% Toxin", "C"),
        ("+130.1% Heat", "B-"),
        ("-32% Magazine Capacity", "C-"),
    ];
    let catalog = |subtype| {
        Arc::new(warframe_acquisition::CatalogIndex::from_wfcd_json(format!(
            r#"[{{"uniqueName":"/Lotus/Test/Cedo","name":"Cedo","type":"{subtype}","category":"Primary"}}]"#
        ).as_bytes()).unwrap())
    };
    for subtype in ["Rifle", "Shotgun"] {
        let catalog = catalog(subtype);
        let Look::Present(Some(view)) = cache
            .read(&image, &mut fake, Some(&data), Some(&catalog), || false)
            .unwrap()
        else {
            panic!("missing reprojected Cedo preview")
        };
        assert_eq!(view.title, first.title);
        assert!(view.complete);
        assert_eq!(view.rank, first.rank);
        assert_eq!(view.stats.len(), expected.len());
        let grade_available = subtype == "Shotgun";
        for (row, (text, grade)) in view.stats.iter().zip(expected) {
            assert_eq!(row.text, text);
            assert_eq!(row.grade.as_deref(), grade_available.then_some(grade));
        }
        assert_eq!(view.verdict.as_deref(), grade_available.then_some("Poor"));
    }
    assert!(fake.requests().is_empty());

    let riven_preview::Observation::Present { located, text } =
        riven_preview::read_unless(engine.as_mut(), image, Interface::Full, || false).unwrap()
    else {
        panic!("missing Cedo card geometry")
    };
    assert!(
        !preview_text(
            &image,
            &located,
            text.clone(),
            Some(&data),
            &riven_preview::SideLabels {
                fits_in: Some("Obex".into()),
                card_type: Some("Shotgun Riven Mod".into()),
            }
        )
        .1
    );
    let mut missing_body = text;
    missing_body.lines.pop();
    assert!(
        !preview_text(
            &image,
            &located,
            missing_body,
            Some(&data),
            &riven_preview::SideLabels {
                fits_in: Some("Cedo".into()),
                card_type: Some("Shotgun Riven Mod".into()),
            }
        )
        .1
    );
}

#[test]
fn weak_inline_affix_never_truncates_a_longer_exported_weapon() {
    let mut data = damage_replay_data();
    data.weapons.insert(
        "/Lotus/Test/CedoPrime".into(),
        riven::Weapon {
            name: "Cedo Prime".into(),
            attenuation: Some(0.5),
            category: "LongGuns".into(),
        },
    );
    let mut title = output(&["Cedo"]).lines.remove(0);
    let mut weak_word = title.words[0].clone();
    weak_word.text = "Prime".into();
    weak_word.confidence = 0.88;
    title.words.push(weak_word);
    let original = title.clone();
    assert!(!identity::discard_weak_inline_affix(
        &data,
        &riven_preview::SideLabels {
            fits_in: Some("Cedo".into()),
            card_type: Some("Shotgun Riven Mod".into()),
        },
        &mut title
    ));
    assert_eq!(title, original);
}

#[test]
fn requires_models_native_obex_recovers_impact_beside_inline_icon() {
    let Some(mut engine) = model() else { return };
    let (width, height, rgba) = fixture(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/obex-magna-visicron.png"
    ));
    let image = ImageView::new(
        width,
        height,
        width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let data = damage_replay_data();
    let mut cache = Cache::default();
    cache.set_sheet(Some(damage_replay_sheet()));
    let Look::Present(Some(view)) = cache
        .read(&image, engine.as_mut(), Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing Obex preview")
    };
    assert!(view.complete);
    assert!(view.title.starts_with("Obex "));
    assert_eq!(view.rank, Some(8));
    assert_eq!(view.verdict.as_deref(), Some("Poor"));
    assert_eq!(
        view.stats
            .iter()
            .map(|row| (row.text.as_str(), row.grade.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("+115.1% Impact", Some("A")),
            ("+140.6% Melee Damage", Some("C+")),
            ("+153% Critical Chance (x2 for Heavy Attacks)", Some("C")),
        ]
    );
}

fn damage_replay_data() -> RivenExport {
    let percent = |value| Base {
        value,
        unit: Unit::Percent,
        reverse: false,
    };
    let weapon = |name: &str, category: &str| riven::Weapon {
        name: name.into(),
        category: category.into(),
        attenuation: Some(1.2),
    };
    RivenExport {
        affixes: BTreeMap::new(),
        classes: BTreeMap::from([
            (
                RivenClass::Shotgun,
                BTreeMap::from([
                    ("WeaponClipMaxMod".into(), percent(0.005555)),
                    ("WeaponFireDamageMod".into(), percent(0.01)),
                    ("WeaponToxinDamageMod".into(), percent(0.01)),
                ]),
            ),
            (
                RivenClass::Melee,
                BTreeMap::from([
                    ("WeaponCritChanceMod".into(), percent(0.02)),
                    ("WeaponImpactDamageMod".into(), percent(0.0133)),
                    ("WeaponMeleeDamageMod".into(), percent(0.0183)),
                ]),
            ),
        ]),
        weapons: BTreeMap::from([
            ("/Lotus/Test/Cedo".into(), weapon("Cedo", "LongGuns")),
            ("/Lotus/Test/Obex".into(), weapon("Obex", "Melee")),
        ]),
    }
}

fn damage_replay_sheet() -> Arc<riven::Sheet> {
    Arc::new(riven::Sheet::parse([
        (riven::SheetTab::Primary, "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nCedo,CD/MS/DMG/CC/FR CORRO/VIRAL/WeakDMG,AMMO/REC/PUNC/ZOOM,\n"),
        (riven::SheetTab::Melee, "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nObex,CD AS RANGE or CD/RANGE/AS ELEC SDMG,EFF/SLIDE/FIN/IMP,\n"),
    ]).unwrap())
}
