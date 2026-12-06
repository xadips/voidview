use super::*;

const DEHTAT: &str = "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipFive";
const DEHTAT_PVP: &str = "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/PvPVariantTipFive";
const KRIPATH: &str = "/Lotus/Weapons/Ostron/Melee/ModularMeleeInfested/Tips/InfestedTipOne";
const KRIPATH_PVP: &str =
    "/Lotus/Weapons/Ostron/Melee/ModularMeleeInfested/Tips/PvPVariantInfestedTipOne";
const AKWIN: &str = "/Lotus/Weapons/Ostron/Melee/ModularMeleeInfested/Handles/InfestedHandleOne";

fn data() -> RivenExport {
    let base = |value, unit| Base {
        value,
        unit,
        reverse: false,
    };
    RivenExport {
        affixes: BTreeMap::new(),
        classes: BTreeMap::from([(
            RivenClass::Zaw,
            BTreeMap::from([
                (
                    "WeaponMeleeComboBonusOnHitMod".into(),
                    base(0.00653, Unit::Percent),
                ),
                (
                    "WeaponMeleeFactionDamageGrineer".into(),
                    base(0.005, Unit::Multiplier),
                ),
                ("WeaponToxinDamageMod".into(), base(0.01, Unit::Percent)),
            ]),
        )]),
        weapons: [
            (DEHTAT, "Dehtat", 1.2),
            (DEHTAT_PVP, "Dehtat", 1.2),
            (KRIPATH, "Plague Kripath", 1.2),
            (KRIPATH_PVP, "Plague Kripath", 1.2),
            (AKWIN, "Plague Akwin", 1.0),
        ]
        .into_iter()
        .map(|(path, name, attenuation)| {
            (
                path.into(),
                riven::Weapon {
                    name: name.into(),
                    category: "Pistols".into(),
                    attenuation: Some(attenuation),
                },
            )
        })
        .collect(),
    }
}

fn side(name: &str, class: &str) -> riven_preview::SideLabels {
    riven_preview::SideLabels {
        fits_in: Some(name.into()),
        card_type: Some(class.into()),
    }
}

#[test]
fn zaw_preview_requires_matching_strike_and_class() {
    let mut data = data();
    let title = "Plague Kripath Laci-argitox";
    let exact = side("Plague Kripath", "Zaw Riven Mod");
    let (weapon, class) = find_with_side(&data, title, None, &exact).unwrap();
    assert!(std::ptr::eq(weapon, &data.weapons[KRIPATH]));
    assert_eq!(class, RivenClass::Zaw);
    assert!(identity::exact_modular_title(&data, title, &exact));

    for labels in [
        side("Dehtat", "Zaw Riven Mod"),
        side("Plague Kripath", "Pistol Riven Mod"),
        side("Plague Kripath", "Zaw Riven Mod extra"),
        side("Plague Kripath", ""),
        side("", "Zaw Riven Mod"),
    ] {
        assert!(find_with_side(&data, title, None, &labels).is_none());
    }
    assert!(
        find_with_side(
            &data,
            "Plague Akwin Laci-argitox",
            None,
            &side("Plague Akwin", "Zaw Riven Mod")
        )
        .is_none()
    );
    data.weapons.remove(KRIPATH);
    assert!(find_with_side(&data, title, None, &exact).is_none());
}

#[test]
fn zaw_preview_grades_dehtat() {
    let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
        assert!(std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none());
        return;
    };
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(models)).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let bytes = include_bytes!("../../recognize/tests/fixtures/riven-preview/dehtat.png");
    let fixture = corpus_test_data::decode_png(bytes).unwrap();
    let rgba = fixture.rgba().unwrap();
    let image = ImageView::new(
        fixture.width,
        fixture.height,
        fixture.width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let mut cache = Cache::default();
    let data = data();
    let Look::Present(Some(view)) = cache
        .read(&image, engine.as_mut(), Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing Dehtat preview");
    };
    assert!(view.complete);
    assert!(view.title.starts_with("Dehtat "));
    assert_eq!(view.rank, Some(0));
    assert_eq!(
        view.stats
            .iter()
            .map(|stat| (stat.text.as_str(), stat.grade.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("x1.05 Damage to Grineer", Some("A-")),
            ("+8.1% Toxin", Some("F")),
            ("+6.4% Additional Combo Count Chance", Some("A+")),
        ],
        "{view:?}"
    );
    let mut repeat = recognize::FakeEngine::always(Ok(output(&[])));
    let Look::Present(Some(repeated)) = cache
        .read(&image, &mut repeat, Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing cached Dehtat preview");
    };
    assert_eq!(repeated, view);
    assert!(repeat.requests().is_empty());
}

#[test]
fn zaw_tight_retry_uses_verified_strike_class_for_exported_affix() {
    let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
        assert!(std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none());
        return;
    };
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(models)).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let fixture = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/dehtat.png"
    ))
    .unwrap();
    let rgba = fixture.rgba().unwrap();
    let image = ImageView::new(
        fixture.width,
        fixture.height,
        fixture.width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let mut data = data();
    data.affixes.insert(
        RivenClass::Zaw,
        BTreeMap::from([
            (
                "WeaponMeleeComboBonusOnHitMod".into(),
                riven::export::Affixes {
                    prefix: "laci".into(),
                    suffix: "nus".into(),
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
                "WeaponToxinDamageMod".into(),
                riven::export::Affixes {
                    prefix: "toxi".into(),
                    suffix: "tox".into(),
                },
            ),
        ]),
    );
    let riven_preview::Observation::Present { located, text } =
        riven_preview::read_unless(engine.as_mut(), image, Interface::Full, || false).unwrap()
    else {
        panic!("missing card")
    };
    let repaired = tight_title::repair_unless(
        &image,
        &located,
        text.clone(),
        engine.as_mut(),
        Some(&data),
        (&side("Dehtat", "Zaw Riven Mod"), None),
        || false,
    )
    .unwrap();
    assert!(
        repaired.text().starts_with("Dehtat Laci-argitox"),
        "{}",
        repaired.text()
    );
    assert_eq!(&repaired.lines[1..], &text.lines[1..]);
    for wrong in [
        side("Plague Kripath", "Zaw Riven Mod"),
        side("Dehtat", "Pistol Riven Mod"),
    ] {
        let unchanged = tight_title::repair_unless(
            &image,
            &located,
            text.clone(),
            engine.as_mut(),
            Some(&data),
            (&wrong, None),
            || false,
        )
        .unwrap();
        assert_eq!(unchanged, text);
    }
}
