use super::*;

fn akarius_data() -> RivenExport {
    let base = Base {
        value: 0.01,
        unit: Unit::Percent,
        reverse: false,
    };
    RivenExport {
        affixes: BTreeMap::new(),
        classes: BTreeMap::from([(
            RivenClass::Pistol,
            BTreeMap::from([
                ("WeaponDamageAmountMod".into(), base),
                ("WeaponCritDamageMod".into(), base),
                ("WeaponAmmoEfficiency".into(), base),
                ("WeaponImpactDamageMod".into(), base),
            ]),
        )]),
        weapons: BTreeMap::from([(
            "/Lotus/Test/Akarius".into(),
            riven::Weapon {
                name: "Akarius".into(),
                category: "Pistols".into(),
                attenuation: Some(0.5),
            },
        )]),
    }
}

#[test]
fn settled_unidentified_title_retries_without_changing_its_stats() {
    let mut pixels = card();
    rectangle(&mut pixels, 1145, 846, 180, 12, [190, 100, 210]);
    let script = recognize::FakeScript::new();
    let body = [
        "+267.3% Damage",
        "+107.8% Critical Damage",
        "+52.2% Ammo Efficiency",
        "-111.2% Impact",
    ];
    script.push(Ok(output(&[
        "karius Visi-aorinia",
        body[0],
        body[1],
        body[2],
        body[3],
    ])));
    // A corrected weapon alone cannot overwrite a different stat reading.
    script.push(Ok(output(&[
        "Akarius Visi-acripia",
        body[0],
        "+107.9% Critical Damage",
        body[2],
        body[3],
    ])));
    script.push(Ok(output(&[
        "Akarius Visi-acripia",
        body[0],
        body[1],
        body[2],
        body[3],
    ])));
    let mut engine = recognize::FakeEngine::with_script(script);
    let data = akarius_data();
    let mut cache = Cache::default();
    let Look::Present(Some(first)) = cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    else {
        panic!("expected settled preview")
    };
    assert!(first.complete);
    assert_eq!(first.title, "Akarius Visi-aorinia");

    // The cooldown returns the same visible result without starting another OCR request.
    assert!(
        matches!(cache.read(&frame(&pixels), &mut engine, Some(&data), None, || false).unwrap(), Look::Present(Some(view)) if view == first)
    );
    assert_eq!(engine.requests().len(), 1);
    cache.retry_at = None;
    assert!(
        matches!(cache.read(&frame(&pixels), &mut engine, Some(&data), None, || false).unwrap(), Look::Present(Some(view)) if view == first)
    );
    cache.retry_at = None;
    let Look::Present(Some(corrected)) = cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    else {
        panic!("expected corrected preview")
    };
    assert!(corrected.complete);
    assert_eq!(corrected.title, "Akarius Visi-acripia");
    assert_eq!(corrected.rank, first.rank);
    assert!(
        corrected
            .stats
            .iter()
            .map(|s| &s.text)
            .eq(first.stats.iter().map(|s| &s.text))
    );
    cache.retry_at = None;
    cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap();
    assert_eq!(engine.requests().len(), 3);
}

#[test]
fn settled_unidentified_title_waits_for_weapon_data_and_retries_are_bounded() {
    let mut pixels = card();
    rectangle(&mut pixels, 1145, 846, 180, 12, [190, 100, 210]);
    let lines = [
        "karius Visi-aorinia",
        "+267.3% Damage",
        "+107.8% Critical Damage",
        "+52.2% Ammo Efficiency",
        "-111.2% Impact",
    ];
    let mut engine = recognize::FakeEngine::always(Ok(output(&lines)));
    let data = akarius_data();
    let mut no_weapons = data.clone();
    no_weapons.weapons.clear();
    let mut cache = Cache::default();
    let Look::Present(Some(first)) = cache
        .read(
            &frame(&pixels),
            &mut engine,
            Some(&no_weapons),
            None,
            || false,
        )
        .unwrap()
    else {
        panic!("expected settled preview")
    };
    assert!(first.complete);
    cache.retry_at = None;
    assert!(
        matches!(cache.read(&frame(&pixels), &mut engine, Some(&no_weapons), None, || false).unwrap(), Look::Present(Some(view)) if view == first)
    );
    assert_eq!(engine.requests().len(), 1);
    for attempt in 2..=3 {
        cache.retry_at = None;
        let Look::Present(Some(view)) = cache
            .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
            .unwrap()
        else {
            panic!("expected preview")
        };
        assert_eq!(view.title, "Akarius Visi-aorinia");
        assert_eq!(view.rank, first.rank);
        assert!(
            view.stats
                .iter()
                .map(|row| &row.text)
                .eq(first.stats.iter().map(|row| &row.text))
        );
        assert_eq!(engine.requests().len(), attempt);
    }
    cache.retry_at = None;
    cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap();
    assert_eq!(engine.requests().len(), 3);
}

#[test]
fn settled_title_retry_does_not_replace_rank_evidence() {
    let mut pixels = card();
    rectangle(&mut pixels, 1145, 846, 180, 12, [190, 100, 210]);
    let script = recognize::FakeScript::new();
    let body = [
        "+267.3% Damage",
        "+107.8% Critical Damage",
        "+52.2% Ammo Efficiency",
        "-111.2% Impact",
    ];
    script.push(Ok(output(&[
        "karius Visi-aorinia",
        body[0],
        body[1],
        body[2],
        body[3],
    ])));
    script.push(Ok(output(&[
        "Akarius Visi-acripia",
        body[0],
        body[1],
        body[2],
        body[3],
    ])));
    let mut engine = recognize::FakeEngine::with_script(script);
    let data = akarius_data();
    let mut cache = Cache::default();
    let Look::Present(Some(first)) = cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    else {
        panic!("expected settled preview")
    };
    assert_eq!(first.rank, Some(8));
    // A single rank-pip mismatch does not establish a new card, but it must not
    // change the settled preview during a title-only retry either.
    rectangle(&mut pixels, 1218, 950, 5, 5, [20, 20, 20]);
    cache.retry_at = None;
    assert!(
        matches!(cache.read(&frame(&pixels), &mut engine, Some(&data), None, || false).unwrap(), Look::Present(Some(view)) if view == first)
    );
    assert_eq!(engine.requests().len(), 2);
}
