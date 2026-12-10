use super::*;

#[test]
fn requires_models_title_noise_preserves_the_corroborated_weapon_and_every_printed_stat() {
    let Some(mut engine) = replay_model() else {
        return;
    };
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
            RivenClass::Melee,
            BTreeMap::from([
                ("WeaponCritChanceMod".into(), affix("crita", "cron")),
                ("WeaponElectricityDamageMod".into(), affix("vexi", "tio")),
            ]),
        )]),
        classes: BTreeMap::from([
            (
                RivenClass::Melee,
                BTreeMap::from([
                    ("WeaponCritChanceMod".into(), percent(0.02)),
                    ("WeaponElectricityDamageMod".into(), percent(0.01)),
                ]),
            ),
            (
                RivenClass::Rifle,
                BTreeMap::from([
                    (
                        "WeaponFactionDamageGrineer".into(),
                        Base {
                            value: 0.005,
                            unit: Unit::Multiplier,
                            reverse: false,
                        },
                    ),
                    ("WeaponReloadSpeedMod".into(), percent(0.005555)),
                ]),
            ),
        ]),
        weapons: BTreeMap::from([
            (
                "/Lotus/Types/Sentinels/SentinelWeapons/SentinelFreezeRayRifle".into(),
                riven::Weapon {
                    name: "Verglas".into(),
                    category: "SentinelWeapons".into(),
                    attenuation: Some(1.2),
                },
            ),
            (
                "/Lotus/Weapons/Tenno/Melee/Dagger/DarkDagger".into(),
                riven::Weapon {
                    name: "Dark Dagger".into(),
                    category: "Melee".into(),
                    attenuation: Some(1.2),
                },
            ),
        ]),
    };
    for (bytes, title, rank, printed) in [
        (
            include_bytes!("../../recognize/tests/fixtures/riven-preview/dark-dagger.png")
                .as_slice(),
            "Dark Dagger Vexicron",
            8,
            [
                ("+201.3% Critical Chance (x2 for Heavy Attacks)", Some("C")),
                ("+108.4% Electricity", Some("B")),
            ],
        ),
        (
            include_bytes!("../../recognize/tests/fixtures/riven-preview/verglas-fevacon.png")
                .as_slice(),
            "Verglas Fevacon",
            0,
            [
                ("x1.05 Damage to Grineer", Some("C-")),
                ("+6.6% Reload Speed", Some("B")),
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
        let Look::Present(Some(view)) = Cache::default()
            .read(&image, engine.as_mut(), Some(&data), None, || false)
            .unwrap()
        else {
            panic!("missing {title} preview")
        };
        assert!(view.complete, "{view:?}");
        assert_eq!(view.title, title);
        assert_eq!(view.rank, Some(rank));
        assert_eq!(
            view.stats
                .iter()
                .map(|stat| (stat.text.as_str(), stat.grade.as_deref()))
                .collect::<Vec<_>>(),
            printed
        );
        if rank == 8 {
            let riven_preview::Observation::Present { located, text } =
                riven_preview::read_unless(engine.as_mut(), image, Interface::Full, || false)
                    .unwrap()
            else {
                panic!("missing OCR")
            };
            let side =
                riven_preview::side_labels_unless(engine.as_mut(), image, Interface::Full, || {
                    false
                })
                .unwrap()
                .unwrap();
            assert!(
                identity::recover_corroborated_title(&image, &located, &text, Some(&data), &side)
                    .is_some()
            );
            for wrong_side in [
                Default::default(),
                riven_preview::SideLabels {
                    fits_in: Some("Verglas".into()),
                    ..side.clone()
                },
            ] {
                assert!(
                    identity::recover_corroborated_title(
                        &image,
                        &located,
                        &text,
                        Some(&data),
                        &wrong_side
                    )
                    .is_none()
                );
            }
            let mut without_fringe = retry::repair_unless(
                &image,
                &located,
                text.clone(),
                engine.as_mut(),
                Some(&data),
                || false,
            )
            .unwrap();
            assert_eq!(without_fringe.lines[0].words[0].text, "DarkDaaaer");
            without_fringe.lines.remove(0);
            assert!(riven_preview::complete_card(
                &image,
                &located,
                &without_fringe
            ));
            let (recovered, covered, _) =
                preview_text(&image, &located, without_fringe.clone(), Some(&data), &side);
            let clean = project(&recovered, located.rank, covered, Some(&data), None).unwrap();
            assert!(clean.complete, "{clean:?}");
            assert_eq!(clean, view);
            let mut unrecognized_affix = without_fringe;
            unrecognized_affix.lines[1].words[0].text = "Unrecognized".into();
            let (unrecognized, covered, _) =
                preview_text(&image, &located, unrecognized_affix, Some(&data), &side);
            let partial = project(&unrecognized, located.rank, covered, Some(&data), None).unwrap();
            assert!(!partial.complete);
            let mut conflicting_title = text.clone();
            conflicting_title.lines[0].words[0].text = "Verglas".into();
            let mut possible_stat = text.clone();
            possible_stat.lines[0].words[0].text = "+3% Damage".into();
            let mut missing_body = text;
            missing_body.lines.pop();
            for incomplete in [conflicting_title, possible_stat, missing_body] {
                assert!(
                    identity::recover_corroborated_title(
                        &image,
                        &located,
                        &incomplete,
                        Some(&data),
                        &side
                    )
                    .is_none()
                );
            }
        }
    }
}
