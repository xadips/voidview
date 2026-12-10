use super::*;

#[test]
fn requires_models_native_dual_ichor_rereads_electricity_beside_lightning_icon() {
    let Some(mut engine) = model() else { return };
    let (width, height, rgba) = fixture(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/dual-ichor-vexi-critatis.png"
    ));
    let image = ImageView::new(
        width,
        height,
        width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let data = dual_ichor_export();
    let mut cache = Cache::default();
    let sheet = riven::Sheet::parse([(
        riven::SheetTab::Melee,
        "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nDual Ichor,CD AS RANGE or CD/RANGE/AS ELEC SDMG,EFF/SLIDE/FIN,\n",
    )]).unwrap();
    cache.set_sheet(Some(Arc::new(sheet)));
    let Look::Present(Some(view)) = cache
        .read(&image, engine.as_mut(), Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing Dual Ichor")
    };
    assert!(view.complete);
    assert_eq!(view.title, "Dual Ichor Vexi-critatis");
    assert_eq!(view.rank, Some(8));
    assert_eq!(view.verdict.as_deref(), Some("Mixed"));
    assert_eq!(
        view.stats
            .iter()
            .map(|row| (row.text.as_str(), row.grade.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("+94.1% Critical Damage", Some("C")),
            ("+204.9% Critical Chance (x2 for Heavy Attacks)", Some("B")),
            ("+105.3% Electricity", Some("A-")),
            ("-70.7% Heavy Attack Efficiency", Some("C")),
        ],
    );
}

#[test]
fn requires_models_same_band_icon_retry_preserves_number_and_requires_label_agreement() {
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
    let riven_preview::Observation::Present { located, mut text } =
        riven_preview::read_unless(engine.as_mut(), image, Interface::Full, || false).unwrap()
    else {
        panic!("missing Cedo")
    };
    let index = text
        .lines
        .iter()
        .position(|line| line.words[0].text == "+130.1%")
        .unwrap();
    let row = &mut text.lines[index];
    // Use the real pixels and boxes with a different OCR error at the flame icon.
    row.words[1].text = "@Heát".into();
    row.words[1].confidence = 0.96;
    let original = row.clone();
    let mut data = RivenExport::default();
    data.classes.insert(
        RivenClass::Shotgun,
        BTreeMap::from([
            ("WeaponFireDamageMod".into(), percent(0.01)),
            ("WeaponFreezeDamageMod".into(), percent(0.01)),
        ]),
    );
    let rect = riven_preview::inline_icon_label_rect(&image, &located, &original).unwrap();
    assert!(
        rect.x > located.regions.text.x + original.words[0].bbox.x + original.words[0].bbox.width
    );
    let repaired = retry::repair_unless(
        &image,
        &located,
        text.clone(),
        engine.as_mut(),
        Some(&data),
        || false,
    )
    .unwrap();
    assert_eq!(repaired.lines[index].words[1].text, "Heat");
    assert_eq!(repaired.lines[index].bbox, original.bbox);
    assert_eq!(repaired.lines[index].words[0], original.words[0]);
    assert!(repaired.lines[index].words[1].bbox.x >= rect.x - located.regions.text.x);
    assert_eq!(&repaired.lines[..index], &text.lines[..index]);
    assert_eq!(&repaired.lines[index + 1..], &text.lines[index + 1..]);

    let mut conflict = output(&["Cold"]);
    conflict.lines[0].bbox = recognize::PixelRect {
        x: 2,
        y: 1,
        width: 35,
        height: 18,
    };
    conflict.lines[0].words[0].bbox = conflict.lines[0].bbox;
    let mut fake = recognize::FakeEngine::always(Ok(conflict));
    let rejected = retry::repair_unless(
        &image,
        &located,
        text.clone(),
        &mut fake,
        Some(&data),
        || false,
    )
    .unwrap();
    assert_eq!(fake.requests().len(), 1);
    assert_eq!(rejected.lines, text.lines);

    // Reaching into the following printed band cannot be used to reread this row.
    text.lines[index].bbox.height += 25;
    let mut fake =
        recognize::FakeEngine::always(Err(recognize::OcrError::Engine("unexpected OCR")));
    let rejected = retry::repair_unless(
        &image,
        &located,
        text.clone(),
        &mut fake,
        Some(&data),
        || false,
    )
    .unwrap();
    assert!(fake.requests().is_empty());
    assert_eq!(rejected.lines, text.lines);
}

fn percent(value: f32) -> Base {
    Base {
        value,
        unit: Unit::Percent,
        reverse: false,
    }
}

fn dual_ichor_export() -> RivenExport {
    RivenExport {
        affixes: BTreeMap::new(),
        classes: BTreeMap::from([(
            RivenClass::Melee,
            BTreeMap::from([
                ("WeaponCritChanceMod".into(), percent(0.02)),
                ("WeaponCritDamageMod".into(), percent(0.01)),
                ("WeaponElectricityDamageMod".into(), percent(0.01)),
                ("WeaponMeleeComboEfficiencyMod".into(), percent(0.00816)),
            ]),
        )]),
        weapons: BTreeMap::from([(
            "/Lotus/Weapons/Tenno/Melee/Axe/DualInfestedAxesWeapon".into(),
            riven::Weapon {
                name: "Dual Ichor".into(),
                category: "Melee".into(),
                attenuation: Some(1.2),
            },
        )]),
    }
}
