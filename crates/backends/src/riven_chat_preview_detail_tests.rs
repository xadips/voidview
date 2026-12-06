use super::*;

#[test]
fn row_repairs_require_measured_icons_and_exported_names() {
    let mut data = export();
    let bases = data.classes.get_mut(&RivenClass::Rifle).unwrap();
    for tag in [
        "WeaponElectricityDamageMod",
        "WeaponCorrosiveDamageMod",
        "WeaponGasDamageMod",
        "WeaponImpactDamageMod",
        "WeaponFireRateMod",
    ] {
        bases.insert(
            tag.into(),
            Base {
                value: 1.0,
                unit: Unit::Percent,
                reverse: false,
            },
        );
    }
    let raw = "Example Sati-acridra\n+12.3% 4Electricity\n+23.4%FireRate\n+34.5% oCorrosive\n-45.6% 入Impact";
    let result = project(raw, Some(8), true, Some(&data), None).unwrap();
    assert!(result.complete);
    assert_eq!(
        result
            .stats
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        [
            "+12.3% Electricity",
            "+23.4% Fire Rate",
            "+34.5% Corrosive",
            "-45.6% Impact"
        ]
    );
    for bad in ["8Electricity", "4ElectricityX", "4Invented", "oCorrosiveX"] {
        let other = raw.replace("4Electricity", bad);
        assert!(
            !project(&other, Some(8), true, Some(&data), None)
                .unwrap()
                .complete,
            "{bad}"
        );
    }
    let gas = raw.replace("4Electricity", "oGas");
    assert_eq!(
        project(&gas, Some(8), true, Some(&data), None)
            .unwrap()
            .stats[0]
            .text,
        "+12.3% Gas"
    );
    assert!(
        !project(raw, Some(8), false, Some(&data), None)
            .unwrap()
            .complete
    );
}

#[test]
fn wrapped_title_joins_only_hyphenated_alphabetic_continuations() {
    let data = export();
    let text = "Kuva Example Parci-\nacricron\n+12% Status Chance\n+23% Critical Chance";
    let result = project(text, Some(0), true, Some(&data), None).unwrap();
    assert!(result.complete);
    assert_eq!(result.title, "Kuva Example Parci-acricron");
    assert_eq!(result.rank, Some(0));
    let malformed = text.replace("acricron", "4acricron");
    assert!(
        !project(&malformed, Some(0), true, Some(&data), None)
            .unwrap()
            .complete
    );
}

#[test]
fn community_verdict_requires_complete_verified_weapon_shape_and_sheet() {
    let (data, catalog) = phenmor_data();
    let text = "Phenmor Visi-satior\n+196.7% Damage\n+96.7% Corrosive\n+103.4% Multishot\n-130.9% Critical Chance";
    let sheet = |negative: &str| {
        let csv = format!(
            "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nPhenmor,DMG CORRO MS,{negative},\n"
        );
        riven::Sheet::parse([(riven::SheetTab::Primary, csv.as_str())]).unwrap()
    };
    let mut result = project(text, None, true, Some(&data), Some(&catalog)).unwrap();
    apply_verdict(&mut result, Some(&data), Some(&catalog), Some(&sheet("CC")));
    assert_eq!(result.verdict.as_deref(), Some("Excellent"));
    assert!(
        result.stats.iter().all(|s| s.grade.is_none()),
        "rank is independent of verdict"
    );
    apply_verdict(
        &mut result,
        Some(&data),
        Some(&catalog),
        Some(&sheet("ZOOM")),
    );
    assert_eq!(result.verdict.as_deref(), Some("Mixed"));
    apply_verdict(&mut result, Some(&data), Some(&catalog), None);
    assert_eq!(result.verdict, None);
    apply_verdict(&mut result, Some(&data), None, Some(&sheet("CC")));
    assert_eq!(result.verdict, None);
    let mut partial = project(text, None, false, Some(&data), Some(&catalog)).unwrap();
    apply_verdict(
        &mut partial,
        Some(&data),
        Some(&catalog),
        Some(&sheet("CC")),
    );
    assert_eq!(partial.verdict, None);
}

#[test]
fn rank_zero_and_flat_stat_are_graded_from_verified_complete_values() {
    let shape = riven::Shape {
        disposition: riven::formula::DEFAULT_DISPOSITION,
        rank: 0,
        buffs: 2,
        curses: 1,
    };
    let base = |target: f32, unit, curse| Base {
        value: target
            / if curse {
                riven::formula::curse_magnitude(1.0, 0.5, &shape)
            } else {
                riven::formula::buff_value(1.0, 0.5, &shape)
            },
        unit,
        reverse: false,
    };
    let path = "/Lotus/Weapons/Test/flat";
    let data = RivenExport {
        affixes: BTreeMap::new(),
        classes: BTreeMap::from([(
            RivenClass::Rifle,
            BTreeMap::from([
                (
                    "WeaponPunctureDepthMod".into(),
                    base(24.0, Unit::Flat, false),
                ),
                (
                    "WeaponCritChanceMod".into(),
                    base(0.95, Unit::Percent, false),
                ),
                ("WeaponZoomFovMod".into(), base(0.773, Unit::Percent, true)),
            ]),
        )]),
        weapons: BTreeMap::from([(
            path.into(),
            riven::Weapon {
                name: "Test Gun".into(),
                category: "LongGuns".into(),
                attenuation: Some(1.2),
            },
        )]),
    };
    let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(
        br#"[{"uniqueName":"/Lotus/Weapons/Test/flat","name":"Test Gun","type":"Rifle","category":"Primary"}]"#,
    ).unwrap();
    let preview = project(
        "Test Gun Name\n+24.0 Punch Through\n+95.0% Critical Chance\n-77.3% Zoom",
        Some(0),
        true,
        Some(&data),
        Some(&catalog),
    )
    .unwrap();
    assert!(preview.complete);
    assert_eq!(preview.rank, Some(0));
    assert!(
        preview
            .stats
            .iter()
            .all(|stat| stat.grade.as_deref() == Some("B")),
        "{:?}",
        preview.stats
    );
}

#[test]
fn wrong_tab_sheet_row_never_produces_a_verdict() {
    let (data, catalog) = phenmor_data();
    let text = "Phenmor Visi-satior\n+196.7% Damage\n+96.7% Corrosive\n+103.4% Multishot\n-130.9% Critical Chance";
    let csv = "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nPhenmor,DMG CORRO MS,CC,\n";
    let sheet = riven::Sheet::parse([(riven::SheetTab::Melee, csv)]).unwrap();
    let mut preview = project(text, None, true, Some(&data), Some(&catalog)).unwrap();
    apply_verdict(&mut preview, Some(&data), Some(&catalog), Some(&sheet));
    assert_eq!(preview.verdict, None);
}

#[path = "riven_preview_zaw_tests.rs"]
mod zaw_tests;

#[test]
fn cycle_slot_repair_replays_selected_title() {
    let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
        assert!(std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none());
        return;
    };
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(models)).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let data = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/after.png"
    ))
    .unwrap();
    let pixels = data.rgba().unwrap();
    let frame = ImageView::new(
        data.width,
        data.height,
        data.width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &pixels,
    )
    .unwrap();
    let mut export = export();
    export.weapons.insert(
        "/Lotus/EtherDaggers".into(),
        riven::Weapon {
            name: "Ether Daggers".into(),
            category: "Melee".into(),
            attenuation: Some(1.0),
        },
    );
    export.affixes.insert(
        RivenClass::Melee,
        BTreeMap::from([
            (
                "crit".into(),
                riven::export::Affixes {
                    prefix: "argi".into(),
                    suffix: "foo".into(),
                },
            ),
            (
                "heat".into(),
                riven::export::Affixes {
                    prefix: "igni".into(),
                    suffix: "pha".into(),
                },
            ),
        ]),
    );
    let observation =
        recognize::riven::observe_slot_unless(engine.as_mut(), frame, Interface::Full, 1, || false)
            .unwrap()
            .unwrap();
    let original_rows = observation
        .output
        .text()
        .lines()
        .filter(|line| line.starts_with(['+', '-', 'x', 'X']))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let repaired = repair_cycle_slot_unless(
        &frame,
        observation,
        engine.as_mut(),
        Some(&export),
        None,
        1,
        || false,
    )
    .unwrap();
    assert!(repaired.text.lines().any(|line| line == "Argipha"));
    assert_eq!(
        repaired
            .text
            .lines()
            .filter(|line| line.starts_with(['+', '-', 'x', 'X']))
            .collect::<Vec<_>>(),
        original_rows
    );
}

#[test]
fn cycle_repair_preserves_unconfirmed_rows_and_honors_cancellation() {
    let pixels = vec![0; 1280 * 720 * 3];
    let frame = ImageView::new(1280, 720, 1280 * 3, recognize::PixelFormat::Rgb8, &pixels).unwrap();
    let mut engine = recognize::fake::FakeEngine::always(Ok(recognize::OcrOutput {
        lines: vec![],
        elapsed: Duration::ZERO,
    }));
    let observation =
        recognize::riven::observe_slot_unless(&mut engine, frame, Interface::Full, 1, || false)
            .unwrap()
            .unwrap();
    let calls = engine.script().requests().len();
    let repaired = repair_cycle_slot_unless(
        &frame,
        observation.clone(),
        &mut engine,
        None,
        None,
        1,
        || false,
    )
    .unwrap();
    assert!(!repaired.complete);
    assert_eq!(repaired.text, observation.output.text());
    assert_eq!(engine.script().requests().len(), calls);
    assert!(
        repair_cycle_slot_unless(&frame, observation, &mut engine, None, None, 1, || true)
            .is_none()
    );
    assert_eq!(engine.script().requests().len(), calls);
}
