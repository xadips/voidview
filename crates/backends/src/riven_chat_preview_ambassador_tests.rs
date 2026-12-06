use super::*;

#[test]
fn ambassador_wrapped_title_fragment_is_reread_and_roll_is_graded() {
    let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
        assert!(std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none());
        return;
    };
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(models)).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let decoded = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/ambassador.png"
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
    let base = |value, unit| Base {
        value,
        unit,
        reverse: false,
    };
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
        classes: BTreeMap::from([(
            RivenClass::Rifle,
            BTreeMap::from([
                (
                    "WeaponDamageAmountMod".into(),
                    base(0.0183333, Unit::Percent),
                ),
                ("WeaponReloadSpeedMod".into(), base(0.005555, Unit::Percent)),
                (
                    "WeaponFactionDamageGrineer".into(),
                    base(0.005, Unit::Multiplier),
                ),
                (
                    "WeaponFactionDamageInfested".into(),
                    base(0.005, Unit::Multiplier),
                ),
            ]),
        )]),
        weapons: BTreeMap::from([(
            "/Lotus/Weapons/Corpus/LongGuns/CrpArSniper/CrpArSniperRifle".into(),
            riven::Weapon {
                name: "Ambassador".into(),
                category: "LongGuns".into(),
                attenuation: Some(1.2),
            },
        )]),
    };
    let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Weapons/Corpus/LongGuns/CrpArSniper/CrpArSniperRifle","name":"Ambassador","type":"Rifle","category":"Primary"}]"#).unwrap();
    let mut cache = Cache::default();
    let Look::Present(Some(view)) = cache
        .read(
            &image,
            engine.as_mut(),
            Some(&data),
            Some(&Arc::new(catalog.clone())),
            || false,
        )
        .unwrap()
    else {
        panic!("missing preview")
    };
    assert!(view.complete, "{view:?}");
    // A failed reread or an omitted body row cannot establish coverage.
    let recognize::riven_preview::Observation::Present { located, text } =
        recognize::riven_preview::read_unless(engine.as_mut(), image, Interface::Full, || false)
            .unwrap()
    else {
        panic!("missing OCR")
    };
    let mut no_suffix = text.clone();
    no_suffix.lines.drain(1..3);
    assert_eq!(
        recognize::riven_preview::uncertain_title_rows(&image, &located, &no_suffix),
        Some(1)
    );
    let (recovered, covered, _) = preview_text(
        &image,
        &located,
        no_suffix.clone(),
        Some(&data),
        &Default::default(),
    );
    let fallback = project(&recovered, Some(0), covered, Some(&data), Some(&catalog)).unwrap();
    assert!(fallback.complete, "{fallback:?}");
    assert_eq!(fallback.title, "Ambassador");
    assert_eq!(
        fallback.stats.iter().map(|s| &s.grade).collect::<Vec<_>>(),
        view.stats.iter().map(|s| &s.grade).collect::<Vec<_>>()
    );
    let mut weak_weapon = no_suffix.clone();
    weak_weapon.lines[0].words[0].confidence = 0.5;
    let (weak_text, weak_covered, _) = preview_text(
        &image,
        &located,
        weak_weapon,
        Some(&data),
        &Default::default(),
    );
    assert!(
        !project(
            &weak_text,
            Some(0),
            weak_covered,
            Some(&data),
            Some(&catalog)
        )
        .unwrap()
        .complete
    );
    let mut wrong_weapon = no_suffix.clone();
    wrong_weapon.lines[0].words[0].text = "Unknown".into();
    let (_, wrong_covered, _) = preview_text(
        &image,
        &located,
        wrong_weapon,
        Some(&data),
        &Default::default(),
    );
    assert!(!wrong_covered);
    no_suffix.lines.pop();
    assert_eq!(
        recognize::riven_preview::uncertain_title_rows(&image, &located, &no_suffix),
        None
    );
    let mut fake = recognize::FakeEngine::always(Ok(text.clone()));
    let unchanged = retry::repair_unless(
        &image,
        &located,
        text.clone(),
        &mut fake,
        Some(&data),
        || false,
    )
    .unwrap();
    assert_eq!(unchanged.text(), text.text());
    let mut missing_body = text.clone();
    missing_body.lines.pop();
    let mut suffix = text.clone();
    suffix.lines = vec![text.lines[2].clone()];
    let mut fake = recognize::FakeEngine::always(Ok(suffix));
    let rejected = retry::repair_unless(
        &image,
        &located,
        missing_body.clone(),
        &mut fake,
        Some(&data),
        || false,
    )
    .unwrap();
    assert_eq!(rejected.text(), missing_body.text());
    assert_eq!(view.title, "Ambassador");
    assert_eq!(view.rank, Some(0));
    assert_eq!(
        view.stats
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        [
            "+22.4% Damage",
            "+6.7% Reload Speed",
            "x1.06 Damage to Grineer",
            "x0.96 Damage to Infested"
        ]
    );
    assert_eq!(
        view.stats
            .iter()
            .map(|s| s.grade.as_deref())
            .collect::<Vec<_>>(),
        [Some("A+"), Some("A"), Some("A-"), Some("A-")]
    );
    assert_eq!(
        view.stats
            .iter()
            .map(|s| s.range.clone())
            .collect::<Vec<_>>(),
        [
            Some(("+18.6%".into(), "+22.7%".into())),
            Some(("+5.6%".into(), "+6.9%".into())),
            Some(("x1.05".into(), "x1.06".into())),
            Some(("x0.95".into(), "x0.96".into()))
        ]
    );
}
