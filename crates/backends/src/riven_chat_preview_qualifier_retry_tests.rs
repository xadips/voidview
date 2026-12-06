use super::*;

fn six_line_output(lines: &[&str]) -> recognize::OcrOutput {
    let mut result = output(lines);
    for (i, line) in result.lines.iter_mut().enumerate() {
        line.bbox.y = 25 + i as u32 * 11;
        line.words[0].bbox.y = line.bbox.y;
    }
    result
}

#[test]
fn retry_recovers_only_verified_qualifiers_without_changing_stats() {
    let mut pixels = card();
    rectangle(&mut pixels, 1145, 730, 180, 145, [20, 20, 20]);
    for i in 0..6 {
        rectangle(&mut pixels, 1145, 734 + i * 22, 180, 12, [190, 100, 210]);
    }
    let base = Base {
        value: 0.01,
        unit: Unit::Percent,
        reverse: false,
    };
    let mut data = export();
    data.classes
        .get_mut(&RivenClass::Rifle)
        .unwrap()
        .insert("WeaponFireRateMod".into(), base);
    data.classes.insert(
        RivenClass::Melee,
        BTreeMap::from([
            ("WeaponCritDamageMod".into(), base),
            ("WeaponCritChanceMod".into(), base),
            ("WeaponFireRateMod".into(), base),
            ("SlideAttackCritChanceMod".into(), base),
        ]),
    );
    for (title, first, stat, wrong_stat, misspelled, qualifier, third, curse) in [
        (
            "Hate Crita-acridra",
            "+97.3% Critical Damage",
            "+217.6% Critical Chance",
            "+217.7% Critical Chance",
            "(x2 for Heavy Atacks)",
            "(x2 for Heavy Attacks)",
            "+58% Attack Speed",
            "-105.3% Critical Chance for Slide Attack",
        ),
        (
            "Paris Acri-test",
            "+120% Status Chance",
            "+60% Fire Rate",
            "+61% Fire Rate",
            "(x2 for Bows/Snipors)",
            "(x2 for Bows/Snipers)",
            "+90% Toxin",
            "-40% Critical Chance",
        ),
    ] {
        let script = recognize::FakeScript::new();
        script.push(Ok(six_line_output(&[
            title, first, stat, misspelled, third, curse,
        ])));
        script.push(Ok(six_line_output(&[
            title, first, wrong_stat, qualifier, third, curse,
        ])));
        script.push(Ok(six_line_output(&[
            title, first, stat, qualifier, third, curse,
        ])));
        let mut engine = recognize::FakeEngine::with_script(script);
        let mut cache = Cache::default();
        let Look::Present(Some(before)) = cache
            .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
            .unwrap()
        else {
            panic!("expected partial preview")
        };
        assert!(!before.complete);
        assert_eq!(before.stats[1].text, stat);
        assert!(before.stats.iter().all(|stat| stat.grade.is_none()));
        cache.retry_at = None;
        assert!(
            matches!(cache.read(&frame(&pixels), &mut engine, Some(&data), None, || false).unwrap(), Look::Present(Some(view)) if view == before)
        );
        cache.retry_at = None;
        let Look::Present(Some(after)) = cache
            .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
            .unwrap()
        else {
            panic!("expected corrected preview")
        };
        assert!(after.complete, "{after:?}");
        assert_eq!(after.rank, before.rank);
        assert_eq!(after.stats.len(), before.stats.len());
        assert_eq!(after.stats[1].text, format!("{stat} {qualifier}"));
        assert_eq!(after.stats[3].text, curse);
    }
}

#[test]
fn qualifier_improvement_cannot_remove_or_change_old_evidence() {
    assert!(row_preserved(
        "+60% Fire Rate",
        "+60% Fire Rate (x2 for Bows/Snipers)"
    ));
    for (old, new) in [
        ("+60% Fire Rate", "-60% Fire Rate (x2 for Bows/Snipers)"),
        ("+60% Fire Rate", "+60% Multishot (x2 for Bows/Snipers)"),
        ("+60% Fire Rate", "+60% Fire Rate (x2 for unknown)"),
        ("+60% Fire Rate (x2 for Bows)", "+60% Fire Rate"),
        (
            "+60% Fire Rate (x2 for Bows)",
            "+60% Fire Rate (x2 for Bows/Snipers)",
        ),
    ] {
        assert!(!row_preserved(old, new));
    }
}
