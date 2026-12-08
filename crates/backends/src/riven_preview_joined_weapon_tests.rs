use super::*;

#[test]
fn requires_models_coda_bassocyst_native_joined_weapon_name_preserves_all_grades() {
    let Some(mut engine) = model() else { return };
    let path = "/Lotus/Weapons/Infested/InfestedLich/LongGuns/1999InfShotgun/1999InfShotgunWeapon";
    let percent = |value| Base {
        value,
        unit: Unit::Percent,
        reverse: false,
    };
    let affix = |prefix: &str, suffix: &str| riven::export::Affixes {
        prefix: prefix.into(),
        suffix: suffix.into(),
    };
    let data = RivenExport {
        affixes: BTreeMap::from([(
            RivenClass::Shotgun,
            BTreeMap::from([
                ("WeaponFireIterationsMod".into(), affix("sati", "can")),
                ("WeaponCritDamageMod".into(), affix("acri", "tis")),
                ("WeaponWeakpointDamage".into(), affix("eni", "vo")),
            ]),
        )]),
        classes: BTreeMap::from([(
            RivenClass::Shotgun,
            BTreeMap::from([
                ("WeaponCritDamageMod".into(), percent(0.01)),
                ("WeaponWeakpointDamage".into(), percent(0.025)),
                ("WeaponFireIterationsMod".into(), percent(0.0133)),
                ("WeaponZoomFovMod".into(), percent(0.004666)),
            ]),
        )]),
        weapons: BTreeMap::from([(
            path.into(),
            riven::Weapon {
                name: "Coda Bassocyst".into(),
                category: "LongGuns".into(),
                attenuation: Some(1.2),
            },
        )]),
    };
    let catalog = Arc::new(warframe_acquisition::CatalogIndex::from_wfcd_json(format!(
        r#"[{{"uniqueName":"{path}","name":"Coda Bassocyst","type":"Shotgun","category":"Primary"}}]"#,
    ).as_bytes()).unwrap());
    let (width, height, rgba) = fixture(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/coda-bassocyst.png"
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
        panic!("missing Coda card");
    };
    // This image's pinned replay keeps the space. Replay the reported OCR
    // dropout on the same pixels, confidence and physical body rows.
    let first = &mut text.lines[0].words;
    assert_eq!(first[0].text, "Coda");
    assert_eq!(first[1].text, "Bassocyst");
    let last = first.remove(1);
    first[0].text.push_str(&last.text);
    first[0].confidence = first[0].confidence.min(last.confidence);
    first[0].bbox.width = last.bbox.x + last.bbox.width - first[0].bbox.x;
    let (observed, covered, _) =
        preview_text(&image, &located, text, Some(&data), &Default::default());
    let repaired = project(
        &observed,
        located.rank,
        covered,
        Some(&data),
        Some(&catalog),
    )
    .unwrap();
    let Look::Present(Some(view)) = Cache::default()
        .read(&image, engine.as_mut(), Some(&data), Some(&catalog), || {
            false
        })
        .unwrap()
    else {
        panic!("missing Coda preview");
    };
    assert_eq!(repaired, view);
    assert!(view.complete, "{view:?}");
    assert_eq!(view.title, "Coda Bassocyst Sati-acrivo", "{view:?}");
    assert_eq!(view.rank, Some(8));
    assert_eq!(
        view.stats
            .iter()
            .map(|stat| (stat.text.as_str(), stat.grade.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("+107.7% Critical Damage", Some("A")),
            ("+261.4% Weak Point Damage", Some("B+")),
            ("+147.4% Multishot", Some("A+")),
            ("-37.4% Zoom", Some("B")),
        ]
    );
}
