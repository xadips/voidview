use super::*;
use recognize::models::PPOCR_V6_TINY;

fn cycle_engine() -> Option<Box<dyn recognize::OcrEngine>> {
    let model_root = std::env::var_os("VOIDVIEW_MODELS_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/models")
        });
    if !model_root.join(PPOCR_V6_TINY.dir_name).is_dir() {
        assert!(
            std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none(),
            "run `cargo xtask fetch-models` to install {}",
            PPOCR_V6_TINY.dir_name
        );
        return None;
    }
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(model_root)).unwrap();
    Some(chosen.factory.create().unwrap())
}

fn cycle_export() -> RivenExport {
    serde_json::from_slice(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/nami-skyla-export.json"
    ))
    .unwrap()
}

fn displayed_rows(rows: &[overlay::RivenStatView]) -> Vec<(&str, Option<&str>, Option<u8>)> {
    rows.iter()
        .map(|row| (row.text.as_str(), row.grade.as_deref(), row.quality))
        .collect()
}

#[test]
fn requires_models_nami_skyla_kept_roll_is_read_in_the_following_cycle() {
    struct BlockCalls {
        inner: Box<dyn recognize::OcrEngine>,
        blocks: Vec<(u32, u32)>,
    }
    impl recognize::OcrEngine for BlockCalls {
        fn info(&self) -> &recognize::EngineInfo {
            self.inner.info()
        }

        fn recognize(
            &mut self,
            request: &recognize::OcrRequest<'_>,
        ) -> Result<recognize::OcrOutput, recognize::OcrError> {
            self.blocks
                .push((request.image.width(), request.image.height()));
            self.inner.recognize(request)
        }

        fn recognize_text(
            &mut self,
            request: &recognize::OcrRequest<'_>,
        ) -> Result<recognize::OcrOutput, recognize::OcrError> {
            self.blocks
                .push((request.image.width(), request.image.height()));
            self.inner.recognize_text(request)
        }
    }
    let Some(inner) = cycle_engine() else {
        return;
    };
    let mut engine = BlockCalls {
        inner,
        blocks: Vec::new(),
    };
    let export = cycle_export();
    // The scrubbed native frames span two consecutive cycles. The last two show the
    // same comparison with opposite cards in focus.
    let frames = [
        include_bytes!("../../recognize/tests/fixtures/riven-cycle/nami-skyla-new-focused.png")
            .as_slice(),
        include_bytes!("../../recognize/tests/fixtures/riven-cycle/nami-skyla-kept-roll.png")
            .as_slice(),
        include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/nami-skyla-kept-roll-no-overlay.png"
        )
        .as_slice(),
    ];
    let mut cache = RivenCache::default();
    let mut views = Vec::new();
    for (index, bytes) in frames.into_iter().enumerate() {
        engine.blocks.clear();
        let frame = corpus_test_data::decode_png(bytes).unwrap();
        let pixels = frame.rgba().unwrap();
        let image = ImageView::new(
            frame.width,
            frame.height,
            frame.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        if let Some(current) = &mut cache.current {
            current.next_attempt = Instant::now();
        }
        let view = cache
            .read(&image, &mut engine, Some(&export), None, || false)
            .unwrap()
            .expect("comparison");
        if index == 0 {
            let cached = cache.current.as_ref().unwrap();
            assert_eq!(cached.occupied, [true, true, false]);
            let recognize::riven::Screen::Comparison(cards) = &cached.screen else {
                panic!("expected comparison, got {:?}", cached.screen);
            };

            assert!(!view.single);
            assert_eq!(view.old_details.weapon.as_deref(), Some("Nami Skyla"));
            assert_eq!(
                view.old_details.suffix.as_deref(),
                Some("Visidex"),
                "{}",
                cards.old
            );
            assert_eq!(view.new_details.weapon.as_deref(), Some("Nami Skyla"));
            assert_eq!(
                view.new_details.suffix.as_deref(),
                Some("Manti-fortitor"),
                "{}",
                cards.new
            );
            assert_eq!(view.old_details.rank, None);
            assert_eq!(view.new_details.rank, Some(8));
            assert!(view.old_complete, "{}", cards.old);
            assert!(view.new_complete, "{}", cards.new);

            assert_eq!(
                displayed_rows(&view.old),
                [
                    ("+197.5% Melee Damage", Some("B"), Some(55)),
                    ("+98.2% Status Chance", Some("C-"), Some(9)),
                ]
            );
            assert_eq!(
                displayed_rows(&view.new),
                [
                    ("x1.44 Damage to Corpus", Some("A+"), Some(93)),
                    ("+1.6 Range", Some("C-"), Some(11)),
                    ("+63% Heavy Attack Efficiency", Some("C+"), Some(27)),
                ]
            );
            for text in [&cards.old, &cards.new] {
                for label in ["OLD ROLL", "NEW ROLL", "BUILD GUIDANCE", "RECOMMENDED"] {
                    assert!(!text.to_ascii_uppercase().contains(label), "{text}");
                }
            }
        }
        views.push(view);
        if index == 1 {
            // The kept roll is in the centred block, while Decicon is in the right block.
            // The new block may still need smaller row or title retries.
            assert!(!engine.blocks.contains(&(450, 275)), "kept roll was reread");
            assert!(engine.blocks.contains(&(420, 275)), "new roll was not read");
        }
    }
    let first = &views[0];
    let kept = &views[1];
    let refocused = &views[2];
    assert_eq!(first.new_details.suffix.as_deref(), Some("Manti-fortitor"));
    assert_eq!(kept.old_details.rank, Some(8));
    assert!(kept.old_complete);
    assert_eq!(displayed_rows(&kept.old), displayed_rows(&first.new));

    assert_eq!(refocused.new_details.rank, Some(8));
    assert_eq!(refocused.old[0].text, "x1.44 Damage to Corpus");
    assert_eq!(refocused.old[1].text, "+1.6 Range");
    for next in [kept, refocused] {
        assert_eq!(next.old_details.weapon.as_deref(), Some("Nami Skyla"));
        assert_eq!(next.old_details.suffix.as_deref(), Some("Manti-fortitor"));
        assert!(next.new_complete);
        assert_eq!(next.new_details.weapon.as_deref(), Some("Nami Skyla"));
        assert_eq!(next.new_details.suffix.as_deref(), Some("Decicon"));
        assert_eq!(
            displayed_rows(&next.new),
            [
                ("+151.9% Status Duration", Some("B+"), Some(61)),
                ("x1.65 Damage to Grineer", Some("B-"), Some(36)),
                ("-67.2% Finisher Damage", Some("A-"), Some(77)),
            ]
        );
    }
}

fn cinta_data() -> (RivenExport, Arc<warframe_acquisition::CatalogIndex>) {
    let export: RivenExport = serde_json::from_slice(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/cinta-export.json"
    ))
    .unwrap();
    let catalog = Arc::new(warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[
        {"uniqueName":"/Lotus/Weapons/Tenno/Bows/DaxDuviriAsymetricalBow/DaxDuviriAsymmetricalLongBowPlayerWeapon", "name":"Cinta", "type":"Bow", "category":"Primary"}
    ]"#).unwrap());
    (export, catalog)
}

#[test]
fn requires_models_cinta_cycle_capture_reads_both_rolls() {
    let Some(mut engine) = cycle_engine() else {
        return;
    };
    let frame = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/cinta-new-focused.png"
    ))
    .unwrap();
    let pixels = frame.rgba().unwrap();
    let image = ImageView::new(
        frame.width,
        frame.height,
        frame.width as usize * 4,
        PixelFormat::Rgba8,
        &pixels,
    )
    .unwrap();
    let (export, catalog) = cinta_data();
    let mut cache = RivenCache::default();
    let view = cache
        .read(&image, &mut *engine, Some(&export), Some(&catalog), || {
            false
        })
        .unwrap()
        .expect("comparison");
    let cached = cache.current.as_ref().unwrap();
    let recognize::riven::Screen::Comparison(cards) = &cached.screen else {
        panic!("expected comparison");
    };
    assert_eq!(cached.occupied, [true, true, false]);
    assert_eq!(view.old_details.weapon.as_deref(), Some("Cinta"));
    assert_eq!(view.old_details.suffix.as_deref(), Some("Arma-puratox"));
    assert_eq!(view.new_details.weapon.as_deref(), Some("Cinta"));
    assert_eq!(view.new_details.suffix.as_deref(), Some("Heracan"));
    assert_eq!(view.new_details.rank, Some(8));
    assert!(view.old_complete, "{}", cards.old);
    assert!(view.new_complete, "{}", cards.new);
    assert_eq!(
        displayed_rows(&view.old),
        [
            ("+49.3% Magazine Capacity", Some("S"), Some(98)),
            ("+77.4% Toxin", Some("C+"), Some(28)),
            ("x1.42 Damage to Infested", Some("A-"), Some(69)),
        ]
    );
    assert_eq!(
        displayed_rows(&view.new),
        [
            ("+111.1% Multishot", Some("A-"), Some(70)),
            ("+77.8% Zoom", Some("A+"), Some(96)),
        ]
    );
    assert!(
        view.old
            .iter()
            .chain(&view.new)
            .all(|row| row.range.is_some())
    );

    // Without an independently readable row, retain the incomplete evidence.
    struct NoSingleLine<'a>(&'a mut dyn recognize::OcrEngine);
    impl recognize::OcrEngine for NoSingleLine<'_> {
        fn info(&self) -> &recognize::EngineInfo {
            self.0.info()
        }
        fn recognize(
            &mut self,
            request: &recognize::OcrRequest<'_>,
        ) -> Result<recognize::OcrOutput, recognize::OcrError> {
            if request.layout == recognize::Layout::SingleLine {
                return Err(recognize::OcrError::Engine("row unavailable"));
            }
            self.0.recognize(request)
        }
        fn recognize_text(
            &mut self,
            request: &recognize::OcrRequest<'_>,
        ) -> Result<recognize::OcrOutput, recognize::OcrError> {
            if request.layout == recognize::Layout::SingleLine {
                return Err(recognize::OcrError::Engine("row unavailable"));
            }
            self.0.recognize_text(request)
        }
    }
    let weak = RivenCache::default()
        .read(
            &image,
            &mut NoSingleLine(&mut *engine),
            Some(&export),
            Some(&catalog),
            || false,
        )
        .unwrap()
        .expect("partial comparison");
    assert!(!weak.new_complete);
    // One read only proposes candidates: every row shows its best text with no grade until a
    // second capture agrees.
    assert!(
        weak.new
            .iter()
            .all(|row| row.grade.is_none() && row.quality.is_none())
    );
    assert!(
        weak.new
            .iter()
            .any(|row| row.text.contains("+111.1% Multishot"))
    );
    assert!(weak.new.iter().any(|row| row.text.contains("+77.8% Zoom")));
}

#[path = "manual_overlay_cinta_stability_tests.rs"]
mod cinta_stability;

struct InjectUnitError {
    inner: Box<dyn recognize::OcrEngine>,
    replacement: &'static str,
    injected: bool,
}
impl recognize::OcrEngine for InjectUnitError {
    fn info(&self) -> &recognize::EngineInfo {
        self.inner.info()
    }
    fn recognize(
        &mut self,
        request: &recognize::OcrRequest<'_>,
    ) -> Result<recognize::OcrOutput, recognize::OcrError> {
        self.inner.recognize(request)
    }
    fn recognize_text(
        &mut self,
        request: &recognize::OcrRequest<'_>,
    ) -> Result<recognize::OcrOutput, recognize::OcrError> {
        let mut output = self.inner.recognize_text(request)?;
        if !self.injected {
            for line in &mut output.lines {
                let text = crate::ocr_text::line_text(line);
                if text.contains("+109.1%") && text.contains("Multishot") {
                    line.words[0].text = self.replacement.into();
                    line.words.truncate(1);
                    self.injected = true;
                    break;
                }
            }
        }
        Ok(output)
    }
}

#[test]
fn requires_models_locked_phenmor_reaches_complete_graded_overlay() {
    let Some(mut engine) = cycle_engine() else {
        return;
    };
    let path = "/Lotus/Weapons/Tenno/Zariman/LongGuns/SemiAutoRifle/ZarimanSemiAutoRifle";
    let percent = |value| riven::Base {
        value,
        unit: riven::Unit::Percent,
        reverse: false,
    };
    let export = RivenExport {
        weapons: [(
            path.into(),
            riven::Weapon {
                name: "Phenmor".into(),
                category: "LongGuns".into(),
                attenuation: Some(1.2),
            },
        )]
        .into(),
        classes: [(
            riven::RivenClass::Rifle,
            [
                (
                    "WeaponFactionDamageGrineer".into(),
                    riven::Base {
                        value: 0.005,
                        unit: riven::Unit::Multiplier,
                        reverse: false,
                    },
                ),
                ("WeaponElectricityDamageMod".into(), percent(0.01)),
                ("WeaponToxinDamageMod".into(), percent(0.01)),
                ("WeaponFireIterationsMod".into(), percent(0.01)),
                ("WeaponStunChanceMod".into(), percent(0.01)),
                ("WeaponViralDamageMod".into(), percent(0.01)),
                ("WeaponCritChanceMod".into(), percent(0.016666666)),
                ("WeaponFreezeDamageMod".into(), percent(0.01)),
                (
                    "WeaponPunctureDepthMod".into(),
                    riven::Base {
                        value: 0.03,
                        unit: riven::Unit::Flat,
                        reverse: false,
                    },
                ),
            ]
            .into(),
        )]
        .into(),
        affixes: serde_json::from_value(serde_json::json!({"Rifle": {
            "WeaponStunChanceMod": {"prefix":"hexa", "suffix":"dex"},
            "WeaponViralDamageMod": {"prefix":"cari", "suffix":"sco"},
            "WeaponFireIterationsMod": {"prefix":"sati", "suffix":"can"},
            "WeaponElectricityDamageMod": {"prefix":"vexi", "suffix":"tio"},
            "WeaponFactionDamageGrineer": {"prefix":"argi", "suffix":"con"},
            "WeaponToxinDamageMod": {"prefix":"toxi", "suffix":"tox"},
            "WeaponFreezeDamageMod": {"prefix":"geli", "suffix":"do"},
            "WeaponPunctureDepthMod": {"prefix":"lexi", "suffix":"nok"}
        }}))
        .unwrap(),
    };
    let catalog_json = serde_json::json!([{ "uniqueName": path, "name": "Phenmor", "type": "Rifle", "category": "Primary" }]);
    let catalog = Arc::new(
        warframe_acquisition::CatalogIndex::from_wfcd_json(catalog_json.to_string().as_bytes())
            .unwrap(),
    );
    let sheet = riven::Sheet::parse([(
        riven::SheetTab::Primary,
        "WEAPON,POSITIVE STATS:,,,,NEGATIVE STATS:,,,Notes:\nphenmor,TOX/ELEC/GRIN,,,,MS,,,\n",
    )])
    .unwrap();
    let mut cache = RivenCache::default();
    cache.set_sheet(Some(Arc::new(sheet.clone())));
    let first = (
        include_bytes!("../../recognize/tests/fixtures/riven-cycle/phenmor-locked.png").as_slice(),
        "Toxi-argitio",
        [
            "x1.48 Damage to Grineer",
            "+92.4% Electricity",
            "+97% Toxin",
            "-81.3% Multishot",
        ],
    );
    let second = (
        include_bytes!("../../recognize/tests/fixtures/riven-cycle/phenmor-two-locked.png")
            .as_slice(),
        "Sati-hexasco",
        [
            "+103.5% Status Chance",
            "+103.2% Viral",
            "+107.4% Multishot",
            "-138.1% Critical Chance",
        ],
    );
    let comparison = (
        include_bytes!("../../recognize/tests/fixtures/riven-cycle/phenmor-locked-comparison.png")
            .as_slice(),
        "Sati-hexasco",
        second.2,
    );
    let third = (
        include_bytes!("../../recognize/tests/fixtures/riven-cycle/phenmor-multishot-locked.png")
            .as_slice(),
        "Sati-carido",
        [
            "+92.3% Cold",
            "+103.2% Viral",
            "+109.1% Multishot",
            "-138.1% Critical Chance",
        ],
    );
    let one_lock = (
        include_bytes!("../../recognize/tests/fixtures/riven-cycle/phenmor-one-lock-unit.png")
            .as_slice(),
        third.1,
        third.2,
    );
    for (bytes, suffix, expected) in [
        first, second, comparison, comparison, third, one_lock, third, second, first,
    ] {
        let frame = corpus_test_data::decode_png(bytes).unwrap();
        let pixels = frame.rgba().unwrap();
        let image = ImageView::new(
            frame.width,
            frame.height,
            frame.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        if let Some(current) = &mut cache.current {
            current.next_attempt = Instant::now();
        }
        let view = cache
            .read(
                &image,
                engine.as_mut(),
                Some(&export),
                Some(&catalog),
                || false,
            )
            .unwrap()
            .expect("selected card");
        assert_eq!(view.old_details.weapon.as_deref(), Some("Phenmor"));
        assert_eq!(view.old_details.suffix.as_deref(), Some(suffix));
        assert_eq!(view.old_details.rank, Some(8));
        assert!(view.old_complete, "{view:#?}");
        assert_eq!(
            view.old
                .iter()
                .map(|row| row.text.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        assert!(view.old.iter().all(|row| row.grade.is_some()), "{view:#?}");
        assert!(view.old_details.verdict.is_some(), "{view:#?}");
        if bytes == comparison.0 {
            assert!(!view.single);
            assert!(view.new_complete, "{view:#?}");
            assert_eq!(view.new_details.weapon.as_deref(), Some("Phenmor"));
            assert_eq!(view.new_details.suffix.as_deref(), Some("Toxi-carinok"));
            assert_eq!(view.new_details.rank, None);
            assert_eq!(
                view.new
                    .iter()
                    .map(|row| row.text.as_str())
                    .collect::<Vec<_>>(),
                [
                    "+108.5% Toxin",
                    "+103.2% Viral",
                    "+2.8 Punch Through",
                    "-138.1% Critical Chance"
                ]
            );
            assert!(view.new.iter().all(|row| row.grade.is_some()), "{view:#?}");
            assert!(view.new_details.verdict.is_some(), "{view:#?}");
        } else {
            assert!(view.single);
            assert!(view.new.is_empty());
        }
    }

    let frame = corpus_test_data::decode_png(one_lock.0).unwrap();
    let pixels = frame.rgba().unwrap();
    let image = ImageView::new(
        frame.width,
        frame.height,
        frame.width as usize * 4,
        PixelFormat::Rgba8,
        &pixels,
    )
    .unwrap();
    let mut engine = InjectUnitError {
        inner: engine,
        replacement: "",
        injected: false,
    };
    for replacement in [
        "+109.1 KMultishot",
        "+109.1% MultishotL",
        "+109.1% Multishot L",
        "+109.2 KMultishot",
    ] {
        engine.replacement = replacement;
        engine.injected = false;
        let mut cache = RivenCache::default();
        cache.set_sheet(Some(Arc::new(sheet.clone())));
        let view = cache
            .read(&image, &mut engine, Some(&export), Some(&catalog), || false)
            .unwrap()
            .unwrap();
        assert!(engine.injected, "block mutation did not run");
        if replacement.contains("109.2") {
            assert!(!view.old_complete, "{view:#?}");
            assert!(view.old.iter().all(|row| row.grade.is_none()), "{view:#?}");
            continue;
        }
        assert!(view.old_complete, "{replacement}: {view:#?}");
        assert_eq!(
            view.old
                .iter()
                .map(|row| row.text.as_str())
                .collect::<Vec<_>>(),
            one_lock.2
        );
        assert!(view.old.iter().all(|row| row.grade.is_some()), "{view:#?}");
    }
}
