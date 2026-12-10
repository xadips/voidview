use super::*;

#[test]
fn requires_models_faction_zero_confusable_keeps_wrath_and_nukor_rolls_complete() {
    let Some(mut engine) = model() else { return };
    let base = |value, unit| Base {
        value,
        unit,
        reverse: false,
    };
    let percent = |value| base(value, Unit::Percent);
    let faction = base(0.005, Unit::Multiplier);
    let data = RivenExport {
        affixes: BTreeMap::new(),
        classes: BTreeMap::from([
            (
                RivenClass::Melee,
                BTreeMap::from([
                    ("WeaponCritDamageMod".into(), percent(0.01)),
                    ("WeaponFireRateMod".into(), percent(0.0061)),
                    ("WeaponMeleeRangeIncMod".into(), base(0.02158, Unit::Flat)),
                    ("WeaponMeleeFactionDamageGrineer".into(), faction),
                ]),
            ),
            (
                RivenClass::Pistol,
                BTreeMap::from([
                    ("WeaponCritDamageMod".into(), percent(0.01)),
                    ("WeaponFireRateMod".into(), percent(0.0083)),
                    ("WeaponViralDamageMod".into(), percent(0.01)),
                    ("WeaponFactionDamageGrineer".into(), faction),
                ]),
            ),
        ]),
        weapons: BTreeMap::from([
            (
                "/Lotus/Weapons/Tenno/Melee/HeavyScythe/TnOrionSiriusScythe/TnOrionScytheWeapon"
                    .into(),
                riven::Weapon {
                    name: "Wrath".into(),
                    category: "Melee".into(),
                    attenuation: Some(1.2),
                },
            ),
            (
                "/Lotus/Weapons/Grineer/Pistols/GrineerMicrowavegun/GrnMicrowavePistol".into(),
                riven::Weapon {
                    name: "Nukor".into(),
                    category: "Pistols".into(),
                    attenuation: Some(1.2),
                },
            ),
        ]),
    };
    for (bytes, title, raw_number, rows, grades) in [
        (
            include_bytes!("../../recognize/tests/fixtures/riven-preview/wrath-faction.png")
                .as_slice(),
            "Wrath Acri-loctidra",
            "xO.61",
            [
                "+106.9% Critical Damage",
                "+59.8% Attack Speed",
                "+2.2 Range",
                "x0.61 Damage to Grineer",
            ],
            ["A", "B-", "B", "A-"],
        ),
        (
            include_bytes!("../../recognize/tests/fixtures/riven-preview/nukor-faction.png")
                .as_slice(),
            "Nukor Cari-acridra",
            "xO.55",
            [
                "+87% Fire Rate",
                "+110.8% Viral",
                "+105.7% Critical Damage",
                "x0.55 Damage to Grineer",
            ],
            ["A-", "A+", "A-", "F"],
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
            panic!("missing OCR")
        };
        let stat = text.lines.last().unwrap();
        assert_eq!(stat.words[0].text, raw_number);
        let actual_number = &rows[3][..5];
        let mut lower = text.clone();
        let number = &mut lower.lines.last_mut().unwrap().words[0];
        number.text = number.text.to_ascii_lowercase();
        let mut fake = recognize::FakeEngine::always(Ok(output(&[])));
        let repaired =
            retry::repair_unless(&image, &located, lower, &mut fake, Some(&data), || false)
                .unwrap();
        assert_eq!(repaired.lines.last().unwrap().words[0].text, actual_number);
        assert!(fake.requests().is_empty());
        for malformed in ["x0.O1", "xO.1", "xO.111", "xO.00", "x-O.61"] {
            let mut reject = text.clone();
            reject.lines.last_mut().unwrap().words[0].text = malformed.into();
            let repaired = retry::repair_unless(
                &image,
                &located,
                reject.clone(),
                &mut fake,
                Some(&data),
                || false,
            )
            .unwrap();
            assert_eq!(repaired, reject);
        }
        let Look::Present(Some(view)) = Cache::default()
            .read(&image, engine.as_mut(), Some(&data), None, || false)
            .unwrap()
        else {
            panic!("missing {title} preview")
        };
        assert!(view.complete, "{view:?}");
        assert_eq!(view.title, title);
        assert_eq!(view.rank, Some(8));
        assert_eq!(
            view.stats
                .iter()
                .map(|stat| stat.text.as_str())
                .collect::<Vec<_>>(),
            rows
        );
        assert_eq!(
            view.stats
                .iter()
                .map(|stat| stat.grade.as_deref())
                .collect::<Vec<_>>(),
            grades.map(Some),
            "{view:?}"
        );
    }
}
