#[path = "riven_chat_preview_ambassador_tests.rs"]
mod ambassador_tests;

use super::*;
use riven::{Base, RivenClass};
use std::collections::BTreeMap;

#[path = "riven_chat_preview_sheet_refresh_tests.rs"]
mod sheet_refresh_tests;

#[path = "riven_chat_preview_title_retry_tests.rs"]
mod title_retry_tests;

#[path = "riven_chat_preview_qualifier_retry_tests.rs"]
mod qualifier_retry_tests;

#[path = "riven_chat_preview_fixture_tests.rs"]
mod fixture_tests;

#[path = "riven_weapon_matching_tests.rs"]
mod weapon_matching_tests;

#[path = "riven_preview_upscale_tests.rs"]
mod upscale_tests;

#[path = "riven_preview_ink_tests.rs"]
mod ink_tests;

#[path = "riven_preview_stability_tests.rs"]
mod stability_tests;

fn export() -> RivenExport {
    let percent = Base {
        value: 1.0,
        unit: Unit::Percent,
        reverse: false,
    };
    let multiplier = Base {
        unit: Unit::Multiplier,
        ..percent
    };
    RivenExport {
        affixes: BTreeMap::new(),
        classes: BTreeMap::from([(
            RivenClass::Rifle,
            BTreeMap::from([
                ("WeaponCritChanceMod".into(), percent),
                ("WeaponStunChanceMod".into(), percent),
                ("WeaponFireIterationsMod".into(), percent),
                ("WeaponToxinDamageMod".into(), percent),
                ("WeaponFactionDamageInfested".into(), multiplier),
            ]),
        )]),
        weapons: BTreeMap::new(),
    }
}

#[test]
fn complete_three_and_four_row_previews_keep_title_rank_and_values() {
    let data = export();
    let three = "Paris Critadex\n+120.8% Status Chance\n+227% Critical Chance\n-55.6% Multishot";
    let result = project(three, Some(8), true, Some(&data), None).unwrap();
    assert_eq!(result.title, "Paris Critadex");
    assert_eq!(result.rank, Some(8));
    assert!(result.complete);
    assert_eq!(result.stats.len(), 3);
    assert_eq!(result.stats[2].text, "-55.6% Multishot");
    assert!(result.stats.iter().all(|stat| stat.grade.is_none()));
    let four = "Paris Crita-toxidex\n+101.5% Toxin\n+95.1% Status Chance\n+174.4% Critical Chance\nx0.63 Damage to Infested";
    let result = project(four, None, true, Some(&data), None).unwrap();
    assert!(result.complete);
    assert_eq!(result.rank, None);
    assert_eq!(result.stats[3].text, "x0.63 Damage to Infested");
}

fn phenmor_data() -> (RivenExport, warframe_acquisition::CatalogIndex) {
    let path = "/Lotus/Weapons/Test/phenmor";
    let base = |value| Base {
        value,
        unit: Unit::Percent,
        reverse: false,
    };
    let data = RivenExport {
        affixes: BTreeMap::new(),
        classes: BTreeMap::from([(
            RivenClass::Rifle,
            BTreeMap::from([
                ("WeaponDamageAmountMod".into(), base(0.0183333)),
                ("WeaponCorrosiveDamageMod".into(), base(0.01)),
                ("WeaponFireIterationsMod".into(), base(0.01)),
                ("WeaponCritChanceMod".into(), base(0.016666)),
            ]),
        )]),
        weapons: BTreeMap::from([(
            path.into(),
            riven::Weapon {
                name: "Phenmor".into(),
                category: "LongGuns".into(),
                attenuation: Some(0.5),
            },
        )]),
    };
    let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(
        br#"[{"uniqueName":"/Lotus/Weapons/Test/phenmor","name":"Phenmor","type":"Rifle","category":"Primary"}]"#,
    )
    .unwrap();
    (data, catalog)
}

#[test]
fn phenmor_preview_grades_verified_title_rank_and_complete_shape() {
    let (data, catalog) = phenmor_data();
    let text = "Phenmor Visi-satior\n+196.7%Damage\n+96.7%Corrosive\n+103.4% Multishot\n-130.9% Critical Chance";
    let view = project(text, Some(8), true, Some(&data), Some(&catalog)).unwrap();
    assert!(view.complete);
    assert_eq!(view.title, "Phenmor Visi-satior");
    assert_eq!(view.stats[0].text, "+196.7% Damage");
    assert_eq!(view.stats[1].text, "+96.7% Corrosive");
    assert_eq!(view.stats[0].grade.as_deref(), Some("A"));
    assert_eq!(view.stats[1].grade.as_deref(), Some("C+"));
    assert_eq!(view.stats[2].grade.as_deref(), Some("B+"));
    assert_eq!(view.stats[3].grade.as_deref(), Some("B+"));
    assert_eq!(view.stats[0].curse, Some(false));
    assert_eq!(view.stats[3].curse, Some(true));
    assert!(view.stats.iter().any(|stat| stat.quality.is_some()));
    for (rank, covered, catalog) in [
        (None, true, Some(&catalog)),
        (Some(8), false, Some(&catalog)),
        (Some(8), true, None),
    ] {
        let view = project(text, rank, covered, Some(&data), catalog).unwrap();
        assert!(
            view.stats
                .iter()
                .all(|stat| stat.grade.is_none() && stat.quality.is_none() && stat.curse.is_none())
        );
    }
}

#[test]
fn complete_graded_reread_upgrades_partial_evidence() {
    let mut pixels = card();
    rectangle(&mut pixels, 1145, 846, 180, 12, [190, 100, 210]);
    let script = recognize::FakeScript::new();
    script.push(Ok(output(&[
        "Phenmor Visi-satior",
        "+196.7% Damage",
        "+96.7% Corrosive",
        "+103.4% Multishot",
    ])));
    script.push(Ok(output(&[
        "Phenmor Visi-satior",
        "+196.7% Damage",
        "+96.7% Corrosive",
        "+103.4% Multishot",
        "-130.9% Critical Chance",
    ])));
    let mut engine = recognize::FakeEngine::with_script(script);
    let (data, catalog) = phenmor_data();
    let catalog = Arc::new(catalog);
    let mut cache = Cache::default();
    let Look::Present(Some(partial)) = cache
        .read(
            &frame(&pixels),
            &mut engine,
            Some(&data),
            Some(&catalog),
            || false,
        )
        .unwrap()
    else {
        panic!("expected partial preview")
    };
    assert!(!partial.complete);
    assert!(partial.stats.iter().all(|stat| stat.grade.is_none()));
    cache.retry_at = None;
    let Look::Present(Some(complete)) = cache
        .read(
            &frame(&pixels),
            &mut engine,
            Some(&data),
            Some(&catalog),
            || false,
        )
        .unwrap()
    else {
        panic!("expected complete preview")
    };
    assert!(complete.complete);
    assert_eq!(complete.stats.len(), 4);
    assert!(complete.stats.iter().all(|stat| stat.grade.is_some()));
}

#[test]
fn late_catalog_grades_settled_preview_without_another_ocr_read() {
    let mut pixels = card();
    rectangle(&mut pixels, 1145, 846, 180, 12, [190, 100, 210]);
    let script = recognize::FakeScript::new();
    script.push(Ok(output(&[
        "Phenmor Visi-satior",
        "+196.7%Damage",
        "+96.7%Corrosive",
        "+103.4% Multishot",
        "-130.9% Critical Chance",
    ])));
    script.set_default(Err(recognize::OcrError::Engine("unexpected OCR")));
    let mut engine = recognize::FakeEngine::with_script(script);
    let (data, catalog) = phenmor_data();
    let catalog = Arc::new(catalog);
    let mut cache = Cache::default();
    let Look::Present(Some(ungraded)) = cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    else {
        panic!("expected settled preview")
    };
    assert!(ungraded.complete);
    assert_eq!(ungraded.rank, Some(8));
    assert!(ungraded.stats.iter().all(|stat| stat.grade.is_none()));
    assert_eq!(engine.requests().len(), 1);

    let Look::Present(Some(graded)) = cache
        .read(
            &frame(&pixels),
            &mut engine,
            Some(&data),
            Some(&catalog),
            || false,
        )
        .unwrap()
    else {
        panic!("expected reprojected preview")
    };
    assert_eq!(graded.title, ungraded.title);
    assert_eq!(graded.rank, ungraded.rank);
    assert!(graded.complete);
    assert_eq!(
        graded.stats.iter().map(|s| &s.text).collect::<Vec<_>>(),
        ungraded.stats.iter().map(|s| &s.text).collect::<Vec<_>>()
    );
    assert_eq!(
        graded
            .stats
            .iter()
            .map(|s| s.grade.as_deref())
            .collect::<Vec<_>>(),
        [Some("A"), Some("C+"), Some("B+"), Some("B+")]
    );
    assert_eq!(engine.requests().len(), 1);

    let Look::Present(Some(withdrawn)) = cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    else {
        panic!("expected retained preview")
    };
    assert_eq!(withdrawn, ungraded);
    assert_eq!(engine.requests().len(), 1);
}

#[test]
fn unread_rows_and_coverage_remain_partial() {
    let data = export();
    let raw = "Paris Crita-toxidex\n+101.5%9Toxin\n+95.1% Status Chance\n+174.4% Critical Chance\nx0.63 Damage to Infested";
    let result = project(raw, Some(8), true, Some(&data), None).unwrap();
    assert!(result.complete);
    assert_eq!(result.stats.len(), 4);
    assert_eq!(result.stats[0].text, "+101.5% Toxin");
    let lowercase = project(
        &raw.replace("%9Toxin", "%9toxin"),
        Some(8),
        true,
        Some(&data),
        None,
    )
    .unwrap();
    assert!(lowercase.complete);
    assert_eq!(lowercase.stats[0].text, "+101.5% Toxin");
    for artifact in [
        "%8Toxin",
        "%9toxin2",
        "%9Toxin extra",
        "%%Toxin",
        "% -Toxin",
        "% −Toxin",
    ] {
        let other = raw.replace("%9Toxin", artifact);
        let result = project(&other, Some(8), true, Some(&data), None).unwrap();
        assert!(!result.complete);
        assert_eq!(result.stats.len(), 3);
    }
    let covered = "Paris Critadex\n+120.8% Status Chance\n+227% Critical Chance";
    assert!(
        !project(covered, Some(9), false, Some(&data), None)
            .unwrap()
            .complete
    );
    assert_eq!(
        project(covered, Some(9), true, Some(&data), None)
            .unwrap()
            .rank,
        None
    );
}

#[test]
fn rejects_missing_titles_unknown_wrong_units_and_duplicates() {
    let data = export();
    for body in [
        "+1% Status Chance\n+2% Critical Chance",
        "Paris Name\n+1% Made Up\n+2% Critical Chance",
        "Paris Name\n+1 Status Chance\n+2% Critical Chance",
        "Paris Name\n+1% Critical Chance\n+2% Critical Chance",
    ] {
        assert!(
            project(body, None, true, Some(&data), None).is_none(),
            "{body}"
        );
    }
    let title = "Xoris Acrion\n+1% Status Chance\n+2% Critical Chance";
    assert_eq!(
        project(title, None, true, Some(&data), None).unwrap().title,
        "Xoris Acrion"
    );
}

#[test]
fn offline_is_available_but_always_partial() {
    let text = "Paris Name\n+1% Status Chance\n+2% Critical Chance";
    let result = project(text, Some(8), true, None, None).unwrap();
    assert!(!result.complete);
    assert_eq!(result.stats.len(), 2);
    assert!(project("Paris Name\n+1% Status Chance", None, true, None, None).is_none());
}

use crate::test_fixtures::{card, frame, rectangle};

fn output(lines: &[&str]) -> recognize::OcrOutput {
    recognize::OcrOutput {
        lines: lines
            .iter()
            .enumerate()
            .map(|(i, text)| {
                let bbox = recognize::PixelRect {
                    x: 2,
                    y: (25 + i * 14) as u32,
                    width: 100,
                    height: 10,
                };
                recognize::OcrLine {
                    words: vec![recognize::OcrWord {
                        text: (*text).into(),
                        confidence: 0.98,
                        bbox,
                        symbols: vec![],
                    }],
                    confidence: 0.98,
                    bbox,
                }
            })
            .collect(),
        elapsed: Duration::ZERO,
    }
}

#[test]
fn cache_retries_only_same_preview_and_withdraws_on_replacement_or_dismissal() {
    let mut pixels = card();
    let script = recognize::FakeScript::new();
    script.push(Ok(output(&[
        "Paris Name",
        "+1% Status Chance",
        "+2% Critical Chance",
    ])));
    script.push(Ok(output(&["Paris Name", "+1% Status Chance"])));
    script.push(Ok(output(&[
        "Paris Name",
        "+1% Status Chance",
        "+2% Critical Chance",
        "-3% Multishot",
    ])));
    script.set_default(Ok(output(&[])));
    let mut engine = recognize::FakeEngine::with_script(script);
    let mut cache = Cache::default();
    let data = export();
    let first = match cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    {
        Look::Present(Some(view)) => view,
        _ => panic!("expected partial preview"),
    };
    assert!(!first.complete);
    assert_eq!(first.rank, Some(8));
    assert_eq!(engine.requests().len(), 1);
    assert!(matches!(
        cache
            .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
            .unwrap(),
        Look::Present(Some(_))
    ));
    assert_eq!(engine.requests().len(), 1, "no repeated OCR before retry");
    cache.retry_at = None;
    let worse = match cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    {
        Look::Present(Some(view)) => view,
        _ => panic!("a worse read must not replace the best"),
    };
    assert_eq!(worse, first);
    cache.retry_at = None;
    let full = match cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    {
        Look::Present(Some(view)) => view,
        _ => panic!("expected complete preview"),
    };
    assert!(full.complete);
    assert_eq!(full.stats.len(), 3);
    cache.retry_at = None;
    assert!(matches!(
        cache
            .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
            .unwrap(),
        Look::Present(Some(_))
    ));
    assert_eq!(engine.requests().len(), 3, "a complete reading is locked");
    // Changes to the dark card backing and a few antialiased pixels leave the read settled.
    rectangle(&mut pixels, 1130, 750, 8, 8, [30, 28, 33]);
    rectangle(&mut pixels, 1180, 785, 4, 4, [200, 150, 240]);
    assert!(!cache.changed(&frame(&pixels)));
    assert!(matches!(
        cache
            .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
            .unwrap(),
        Look::Present(Some(_))
    ));
    assert_eq!(engine.requests().len(), 3);
    let mut pip_noise = pixels.clone();
    rectangle(&mut pip_noise, 1254, 950, 4, 5, [20, 20, 20]);
    assert!(!cache.changed(&frame(&pip_noise)));
    assert!(matches!(
        cache
            .read(&frame(&pip_noise), &mut engine, Some(&data), None, || false)
            .unwrap(),
        Look::Present(Some(_))
    ));
    assert!(!cache.changed(&frame(&pixels)));
    assert!(matches!(
        cache
            .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
            .unwrap(),
        Look::Present(Some(_))
    ));
    assert_eq!(engine.requests().len(), 3);
    assert!(!cache.changed(&frame(&pip_noise)));
    assert!(matches!(
        cache
            .read(&frame(&pip_noise), &mut engine, Some(&data), None, || false)
            .unwrap(),
        Look::Present(Some(_))
    ));
    assert!(cache.changed(&frame(&pip_noise)));
    assert!(matches!(
        cache
            .read(&frame(&pip_noise), &mut engine, Some(&data), None, || false)
            .unwrap(),
        Look::Present(None)
    ));
    // Restore a complete read for the following replacement checks.
    let mut cache = Cache::default();
    let script = recognize::FakeScript::new();
    script.push(Ok(output(&[
        "Paris Name",
        "+1% Status Chance",
        "+2% Critical Chance",
        "-3% Multishot",
    ])));
    script.set_default(Ok(output(&[])));
    let mut engine = recognize::FakeEngine::with_script(script);
    assert!(matches!(
        cache.read(&frame(&pixels), &mut engine, Some(&data), None, || false).unwrap(),
        Look::Present(Some(view)) if view.complete
    ));
    rectangle(&mut pixels, 1180, 785, 12, 8, [200, 150, 240]);
    assert!(!cache.changed(&frame(&pixels)));
    assert!(matches!(
        cache.read(&frame(&pixels), &mut engine, Some(&data), None, || false).unwrap(),
        Look::Present(Some(view)) if view.complete
    ));
    assert!(cache.changed(&frame(&pixels)));
    assert!(matches!(
        cache
            .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
            .unwrap(),
        Look::Present(None)
    ));
    let ordinary = vec![20; pixels.len()];
    assert!(cache.changed(&frame(&ordinary)));
    assert!(matches!(
        cache
            .read(&frame(&ordinary), &mut engine, Some(&data), None, || false)
            .unwrap(),
        Look::Absent
    ));
    assert!(!cache.changed(&frame(&ordinary)));
}

#[test]
fn cancelled_and_unrelated_screens_never_start_preview_ocr() {
    let mut engine = recognize::FakeEngine::new();
    let mut cache = Cache::default();
    let pixels = card();
    assert!(matches!(
        cache
            .read(&frame(&pixels), &mut engine, None, None, || true)
            .unwrap(),
        Look::Cancelled
    ));
    let ordinary = vec![20; pixels.len()];
    assert!(matches!(
        cache
            .read(&frame(&ordinary), &mut engine, None, None, || false)
            .unwrap(),
        Look::Absent
    ));
    assert!(engine.requests().is_empty());
}

#[test]
fn a_larger_conflicting_reread_cannot_replace_verified_rows() {
    let pixels = card();
    let script = recognize::FakeScript::new();
    script.push(Ok(output(&[
        "Paris Name",
        "+1% Status Chance",
        "+2% Critical Chance",
    ])));
    script.push(Ok(output(&[
        "Other Name",
        "+1% Status Chance",
        "+2% Critical Chance",
        "-3% Multishot",
    ])));
    script.push(Ok(output(&[
        "Paris Name",
        "+1% Status Chance",
        "+20% Critical Chance",
        "-3% Multishot",
    ])));
    let mut engine = recognize::FakeEngine::with_script(script);
    let mut cache = Cache::default();
    let data = export();
    let first = match cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    {
        Look::Present(Some(view)) => view,
        _ => panic!("expected partial preview"),
    };
    cache.retry_at = None;
    let second = match cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    {
        Look::Present(Some(view)) => view,
        _ => panic!("expected retained preview"),
    };
    assert_eq!(second, first);
    cache.retry_at = None;
    let third = match cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    {
        Look::Present(Some(view)) => view,
        _ => panic!("expected retained preview"),
    };
    assert_eq!(third, first);
}

#[test]
fn unreadable_preview_gets_three_bounded_attempts_and_no_fourth() {
    let pixels = card();
    let mut engine = recognize::FakeEngine::always(Ok(output(&[])));
    let mut cache = Cache::default();
    for attempt in 1..=3 {
        cache.retry_at = None;
        assert!(matches!(
            cache
                .read(&frame(&pixels), &mut engine, None, None, || false)
                .unwrap(),
            Look::Present(None)
        ));
        assert_eq!(engine.requests().len(), attempt);
        assert_eq!(cache.retry_remaining(), attempt < 3);
    }
    cache.retry_at = None;
    assert!(matches!(
        cache
            .read(&frame(&pixels), &mut engine, None, None, || false)
            .unwrap(),
        Look::Present(None)
    ));
    assert_eq!(engine.requests().len(), 3);
    assert!(matches!(
        cache
            .read(&frame(&pixels), &mut engine, None, None, || true)
            .unwrap(),
        Look::Cancelled
    ));
    assert_eq!(engine.requests().len(), 3);
}

#[test]
fn ocr_errors_consume_retry_budget_without_replacing_a_valid_preview() {
    let pixels = card();
    let script = recognize::FakeScript::new();
    script.push(Ok(output(&[
        "Paris Name",
        "+1% Status Chance",
        "+2% Critical Chance",
    ])));
    script.set_default(Err(recognize::OcrError::Engine("test error")));
    let mut engine = recognize::FakeEngine::with_script(script);
    let mut cache = Cache::default();
    let data = export();
    let first = match cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    {
        Look::Present(Some(view)) => view,
        _ => panic!("expected partial preview"),
    };
    for attempt in 2..=3 {
        cache.retry_at = None;
        match cache
            .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
            .unwrap()
        {
            Look::Present(Some(view)) => assert_eq!(view, first),
            _ => panic!("error must preserve a validated result"),
        }
        assert_eq!(engine.requests().len(), attempt);
        assert_eq!(cache.retry_remaining(), attempt < 3);
    }
    cache.retry_at = None;
    assert!(matches!(
        cache
            .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
            .unwrap(),
        Look::Present(Some(_))
    ));
    assert_eq!(engine.requests().len(), 3);
    let mut failed = Cache::default();
    let mut errors = recognize::FakeEngine::always(Err(recognize::OcrError::Engine("test error")));
    for _ in 0..3 {
        failed.retry_at = None;
        assert!(
            failed
                .read(&frame(&pixels), &mut errors, Some(&data), None, || false)
                .is_err()
        );
    }
    failed.retry_at = None;
    assert!(
        failed
            .read(&frame(&pixels), &mut errors, Some(&data), None, || false)
            .is_err()
    );
    assert_eq!(errors.requests().len(), 3);
}

#[path = "riven_chat_preview_detail_tests.rs"]
mod detail_tests;

fn alias_weapon(name: &str, category: &str) -> riven::Weapon {
    riven::Weapon {
        name: name.into(),
        category: category.into(),
        attenuation: Some(1.2),
    }
}

#[test]
fn identical_export_aliases_require_known_matching_grading_inputs() {
    let mut data = RivenExport::default();
    data.weapons.insert(
        "/Lotus/Test/a".into(),
        alias_weapon("Test Pistol", "Pistols"),
    );
    data.weapons.insert(
        "/Lotus/Test/b".into(),
        alias_weapon("Test Pistol", "Pistols"),
    );
    let side = riven_preview::SideLabels {
        fits_in: Some("Test Pistol".into()),
        card_type: Some("Pistol Riven Mod".into()),
    };
    assert_eq!(
        find_with_side(&data, "Test Pistol Acri", None, &side).map(|(_, c)| c),
        Some(RivenClass::Pistol)
    );
    assert!(crate::riven_overlay::exact_weapon_prefix(
        &data,
        "Test Pistol Acri"
    ));
    for (category, attenuation, path) in [
        ("Melee", Some(1.2), "/Lotus/Test/b"),
        ("Pistols", Some(0.8), "/Lotus/Test/b"),
        ("Pistols", None, "/Lotus/Test/b"),
        ("Pistols", Some(1.2), "/Lotus/Modular/b"),
    ] {
        let mut bad = data.clone();
        bad.weapons.remove("/Lotus/Test/b");
        let mut other = alias_weapon("Test Pistol", category);
        other.attenuation = attenuation;
        bad.weapons.insert(path.into(), other);
        assert!(crate::riven_overlay::identified_weapon(&bad, "Test Pistol Acri").is_none());
        assert!(identity::exact_side_weapon(&bad, &side).is_none());
    }
    let mut unknown = data.clone();
    for item in unknown
        .weapons
        .values_mut()
        .filter(|w| w.name == "Test Pistol")
    {
        item.category = "Unknown".into();
    }
    assert!(crate::riven_overlay::identified_weapon(&unknown, "Test Pistol Acri").is_none());
}
