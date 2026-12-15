use super::*;

fn separate_affix_data() -> RivenExport {
    let mut data = dual_data();
    data.affixes.insert(
        RivenClass::Pistol,
        BTreeMap::from([
            ("WeaponCritChanceMod".into(), affix("croni", "cron")),
            ("WeaponCritDamageMod".into(), affix("igni", "gisco")),
            ("WeaponRecoilReductionMod".into(), affix("vexi", "vex")),
        ]),
    );
    data
}

fn affix(prefix: &str, suffix: &str) -> riven::export::Affixes {
    riven::export::Affixes {
        prefix: prefix.into(),
        suffix: suffix.into(),
    }
}

#[test]
fn separate_affix_correction_requires_unique_confusable_and_matching_stats() {
    let data = separate_affix_data();
    let body = output(&[
        "+20% Critical Chance",
        "+30% Critical Damage",
        "+10% Weapon Recoil",
    ]);
    let recover = |data: &RivenExport, observed: &str, rows: &recognize::OcrOutput| {
        identity::affix_from_body(data, RivenClass::Pistol, "Pistols", observed, &rows.lines)
    };
    assert_eq!(
        recover(&data, "Croniqisco", &body).as_deref(),
        Some("Cronigisco")
    );
    assert!(recover(&data, "Cronixisco", &body).is_none());
    assert!(
        recover(
            &data,
            "Croniqisco",
            &output(&["+20% Critical Chance", "+30% Weapon Recoil"])
        )
        .is_none()
    );
    assert!(recover(&data, "Croniqisco", &output(&["+20% Critical Chance"])).is_none());
    assert!(
        recover(
            &data,
            "Croniqisco",
            &output(&[
                "+20% Critical Chance",
                "+30% Critical Damage",
                "+4% Unknown"
            ])
        )
        .is_none()
    );
    let mut ambiguous = data.clone();
    ambiguous
        .affixes
        .get_mut(&RivenClass::Pistol)
        .unwrap()
        .insert("extra".into(), affix("croni", "qisco"));
    assert!(recover(&ambiguous, "Croniqisco", &body).is_none());
}

#[test]
fn covered_separate_affix_checks_stats_and_preserves_partial_guards() {
    let mut pixels = card();
    rectangle(&mut pixels, 1145, 730, 180, 140, [20, 20, 20]);
    for i in 0..6 {
        rectangle(&mut pixels, 1145, 734 + i * 22, 180, 12, [190, 100, 210]);
    }
    let image = frame(&pixels);
    let located = riven_preview::locate(&image, Interface::Full).unwrap();
    let mut data = separate_affix_data();
    data.classes.get_mut(&RivenClass::Pistol).unwrap().insert(
        "WeaponZoomFovMod".into(),
        Base {
            value: 0.01,
            unit: Unit::Percent,
            reverse: false,
        },
    );
    let side = riven_preview::SideLabels {
        fits_in: Some("Dual Toxocyst".into()),
        card_type: Some("Pistol Riven Mod".into()),
    };
    let mut read = output(&[
        "Dual Toxocyst",
        "Croni-vexiqisco",
        "+20% Critical Chance",
        "+30% Critical Damage",
        "-10% Weapon Recoil",
        "-6% Zoom",
    ]);
    for (i, line) in read.lines.iter_mut().enumerate() {
        line.bbox.y = 25 + i as u32 * 11;
        line.words[0].bbox.y = line.bbox.y;
    }
    read.lines[3].words[0].confidence = 0.84;
    assert!(riven_preview::complete_card(&image, &located, &read));
    let (text, covered, _) = preview_text(&image, &located, read.clone(), Some(&data), &side);
    assert!(covered);
    assert!(
        text.starts_with("Dual Toxocyst Croni-vexigisco\n"),
        "{text}"
    );
    read.lines[1].words[0].text = "Croni-vexigisco".into();
    assert!(
        preview_text(&image, &located, read.clone(), Some(&data), &side)
            .0
            .starts_with("Dual Toxocyst Croni-vexigisco\n")
    );
    read.lines.pop();
    assert!(
        !preview_text(&image, &located, read, Some(&data), &side)
            .0
            .starts_with("Dual Toxocyst Croni-vexigisco\n")
    );
}
