#[test]
fn catalogue_arrival_regrades_cached_rifle_and_shotgun_without_ocr() {
    let decoded = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/before2.png"
    ))
    .unwrap();
    let pixels = decoded.rgba().unwrap();
    let image = ImageView::new(
        decoded.width,
        decoded.height,
        decoded.width as usize * 4,
        PixelFormat::Rgba8,
        &pixels,
    )
    .unwrap();
    let catalog = Arc::new(
        warframe_acquisition::CatalogIndex::from_wfcd_json(
            br#"[
        {"uniqueName":"/Lotus/Weapons/Test/rifle","name":"Test Rifle","type":"Rifle","category":"Primary"},
        {"uniqueName":"/Lotus/Weapons/Test/shotgun","name":"Test Shotgun","type":"Shotgun","category":"Primary"}
    ]"#,
        )
        .unwrap(),
    );
    for (path, name, class) in [
        ("/Lotus/Weapons/Test/rifle", "Test Rifle", RivenClass::Rifle),
        (
            "/Lotus/Weapons/Test/shotgun",
            "Test Shotgun",
            RivenClass::Shotgun,
        ),
    ] {
        let mut export = super::super::tests::export();
        let bases = export.classes.remove(&RivenClass::Melee).unwrap();
        let shape = Shape {
            disposition: 1.2,
            rank: 8,
            buffs: 2,
            curses: 0,
        };
        let first = riven::formula::display(
            "WeaponCritDamageMod",
            &bases["WeaponCritDamageMod"],
            0.5,
            false,
            &shape,
        );
        let second = riven::formula::display(
            "WeaponMeleeDamageMod",
            &bases["WeaponMeleeDamageMod"],
            0.5,
            false,
            &shape,
        );
        export.classes.insert(class, bases);
        export.weapons.clear();
        export.weapons.insert(
            path.into(),
            riven::Weapon {
                name: name.into(),
                attenuation: Some(1.2),
                category: "LongGuns".into(),
            },
        );
        assert!(find_weapon(&export, name, Some(&catalog)).is_some());
        let screen = recognize::riven::Screen::Current(recognize::riven::Current {
            text: format!(
                "{name}\n+{:.1}% Critical Damage\n+{:.1}% Melee Damage",
                first.value, second.value
            ),
            rank: Some(8),
            complete: true,
        });
        let (best, identity) = riven_view(&screen, Some(&export), None);
        assert!(best.old.iter().all(|stat| stat.grade.is_none()));
        let mut cache = RivenCache {
            sheet: None,
            current: Some(RivenRead {
                fingerprint: card_fingerprint(&image, [false, true, false]).unwrap(),
                occupied: [false, true, false],
                best,
                screen,
                identity,
                catalog: None,
                attempts: 1,
                next_attempt: Instant::now(),
            }),
            negative_hash: None,
            ..RivenCache::default()
        };
        let mut engine = FakeEngine::always(Err(recognize::OcrError::Engine("must not reread")));
        let refreshed = cache
            .read(&image, &mut engine, Some(&export), Some(&catalog), || false)
            .unwrap()
            .unwrap();
        assert!(
            refreshed.old.iter().any(|stat| stat.grade.is_some()),
            "{name}: {refreshed:?}"
        );
        assert!(engine.requests().is_empty());
        let unavailable = cache
            .read(&image, &mut engine, Some(&export), None, || false)
            .unwrap()
            .unwrap();
        assert!(unavailable.old.iter().all(|stat| stat.grade.is_none()));
        assert!(engine.requests().is_empty());
    }
}

#[test]
fn cached_sheet_changes_reproject_without_discarding_the_card() {
    let decoded = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/comparison.png"
    ))
    .unwrap();
    let pixels = decoded.rgba().unwrap();
    let image = ImageView::new(
        decoded.width,
        decoded.height,
        decoded.width as usize * 4,
        PixelFormat::Rgba8,
        &pixels,
    )
    .unwrap();
    let screen = recognize::riven::Screen::Current(recognize::riven::Current {
        text:
            "Ether Daggers Argi-vex\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested"
                .into(),
        rank: Some(8),
        complete: true,
    });
    let export = super::super::tests::export();
    let (best, identity) = riven_view(&screen, Some(&export), None);
    let mut cache = RivenCache {
        current: Some(RivenRead {
            fingerprint: card_fingerprint(&image, [false, true, false]).unwrap(),
            occupied: [false, true, false],
            best,
            screen,
            identity,
            catalog: None,
            attempts: 1,
            next_attempt: Instant::now(),
        }),
        ..RivenCache::default()
    };
    let sheet = Sheet::parse([(
        riven::SheetTab::Melee,
        "WEAPON,POSITIVE,NEGATIVE\nEther Daggers,HEAT DTG,DTI/REC\n",
    )])
    .unwrap();
    let mut engine = FakeEngine::always(Err(recognize::OcrError::Engine("must not reread")));
    cache.set_sheet(Some(Arc::new(sheet)));
    let with = cache
        .read(&image, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    assert_eq!(with.old_details.verdict.as_deref(), Some("Excellent"));
    cache.set_sheet(None);
    let without = cache
        .read(&image, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    assert!(!without.old_details.advice_available);
    assert_eq!(without.old, with.old);
    assert!(engine.requests().is_empty());
}

#[test]
fn riven_cache_retains_values_and_recovers_grades_on_the_same_cards() {
    struct SlotEngine {
        metadata: FakeEngine,
        batches: Vec<Vec<OcrOutput>>,
        pass: usize,
        requests: Vec<(recognize::Layout, u32, u32)>,
    }
    impl recognize::OcrEngine for SlotEngine {
        fn info(&self) -> &recognize::EngineInfo {
            self.metadata.info()
        }
        fn recognize(
            &mut self,
            request: &recognize::OcrRequest<'_>,
        ) -> Result<OcrOutput, recognize::OcrError> {
            let size = (request.image.width(), request.image.height());
            self.requests.push((request.layout, size.0, size.1));
            // A single-line reread only ever targets the pending combo row of the centre card;
            // answer it from the current pass like the block read would.
            if request.layout == recognize::Layout::SingleLine {
                let mut line = self
                    .batches
                    .get(self.pass)
                    .and_then(|batch| {
                        batch[1]
                            .lines
                            .iter()
                            .find(|line| line.words.iter().any(|w| w.text.contains("9.2s")))
                    })
                    .cloned();
                if let Some(line) = &mut line {
                    line.bbox = PixelRect {
                        x: 0,
                        y: 0,
                        width: size.0,
                        height: size.1,
                    };
                }
                return Ok(OcrOutput {
                    lines: line.into_iter().collect(),
                    elapsed: Duration::ZERO,
                });
            }
            let slot = match (request.layout, size) {
                (recognize::Layout::Block, (380, 275)) => Some(0),
                (recognize::Layout::Block, (450, 275)) => Some(1),
                (recognize::Layout::Block, (420, 275)) => Some(2),
                _ => None,
            };
            Ok(slot
                .and_then(|slot| self.batches.get(self.pass).map(|batch| batch[slot].clone()))
                .unwrap_or_else(|| OcrOutput {
                    lines: Vec::new(),
                    elapsed: Duration::ZERO,
                }))
        }
    }
    fn block(width: u32, rows: &[(&str, u32, u32, f32)]) -> OcrOutput {
        OcrOutput {
            lines: rows
                .iter()
                .map(|&(text, y, height, confidence)| {
                    let bbox = PixelRect {
                        x: 0,
                        y,
                        width,
                        height,
                    };
                    OcrLine {
                        words: vec![OcrWord {
                            text: text.into(),
                            confidence,
                            bbox,
                            symbols: vec![],
                        }],
                        bbox,
                        confidence,
                    }
                })
                .collect(),
            elapsed: Duration::ZERO,
        }
    }

    let export = super::super::tests::export();
    for (bytes, single) in [
        (
            include_bytes!("../../recognize/tests/fixtures/riven-cycle/before2.png").as_slice(),
            true,
        ),
        (
            include_bytes!("../../recognize/tests/fixtures/riven-cycle/comparison.png").as_slice(),
            false,
        ),
    ] {
        let decoded = corpus_test_data::decode_png(bytes).unwrap();
        let mut pixels = decoded.rgba().unwrap();
        let image = ImageView::new(
            decoded.width,
            decoded.height,
            decoded.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        // Representative block reads from the two screenshots. The real ink is
        // still checked against each line's vertical bounds and confidence.
        let center = if single {
            block(
                450,
                &[
                    ("m", 0, 20, 0.73),
                    ("Ether Daggers Acri-", 31, 41, 0.98),
                    ("tempiata", 68, 41, 0.98),
                    ("+104.5% Critical Damage", 105, 35, 0.99),
                    ("+178.8% Melee Damage", 136, 36, 0.99),
                    ("+9.2s Combo Duration", 168, 30, 0.98),
                    ("-96.6% Chance to Gain", 193, 45, 0.98),
                    ("Combo Count", 234, 41, 0.97),
                ],
            )
        } else {
            block(
                450,
                &[
                    ("Ether Daggers Acri-", 22, 50, 0.99),
                    ("tempiata", 68, 32, 0.99),
                    ("+104.5% Critical Damage", 96, 45, 0.99),
                    ("+178.8% Melee Damage", 137, 35, 0.99),
                    ("+9.2s Combo Duration", 168, 30, 0.99),
                    ("-96.6% Chance to Gain", 193, 42, 0.99),
                    ("Combo Count", 231, 44, 0.98),
                ],
            )
        };
        let right = if single {
            block(420, &[])
        } else {
            block(
                420,
                &[
                    ("Ether Daggers", 83, 37, 0.99),
                    ("Argipha", 116, 36, 0.92),
                    ("+135.8%sHeat", 148, 26, 0.94),
                    ("x1.7 Damage to Grineer", 170, 33, 0.99),
                    ("x0.71 Damage to Infested", 199, 32, 0.94),
                    ("aMR 1001", 227, 35, 0.82),
                ],
            )
        };
        let full = vec![block(380, &[]), center, right];
        let mut partial = full.clone();
        let line = partial[1]
            .lines
            .iter_mut()
            .find(|line| line.words.iter().any(|word| word.text.contains("9.2s")))
            .expect("fixture has a combo stat");
        line.confidence = 0.89;
        let mut worse = partial.clone();
        worse[1]
            .lines
            .retain(|line| !line.words.iter().any(|word| word.text.contains("9.2s")));

        let mut fake = SlotEngine {
            metadata: FakeEngine::new(),
            batches: vec![partial, worse, full],
            pass: 0,
            requests: Vec::new(),
        };
        let mut cache = RivenCache::default();
        let first = cache
            .read(&image, &mut fake, Some(&export), None, || false)
            .unwrap()
            .unwrap();
        assert!(!first.old_complete);
        assert_eq!(
            first.old.len(),
            4,
            "all values remain visible in the partial read: {first:?}, requests {:?}, center {:?}",
            fake.requests,
            fake.batches[0][1].text()
        );
        assert_eq!(first.single, single);
        if !single {
            assert!(
                fake.requests
                    .iter()
                    .any(|(layout, _, _)| *layout == recognize::Layout::SingleLine),
                "the comparison exercises separate line retries"
            );
        }

        // A frame change outside both card regions does not repeat OCR or discard a value.
        let calls_before = fake.requests.len();
        pixels[0] ^= 0xff;
        let image = ImageView::new(
            decoded.width,
            decoded.height,
            decoded.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        assert_eq!(
            cache
                .read(&image, &mut fake, Some(&export), None, || false)
                .unwrap()
                .unwrap(),
            first
        );
        assert_eq!(fake.requests.len(), calls_before);

        fake.pass = 1;
        cache.current.as_mut().unwrap().next_attempt = Instant::now();
        // These passes script whole-card block reads of identical pixels, which a second
        // capture of the card would not give.
        cache.row_sessions.clear();
        let kept = cache
            .read(&image, &mut fake, Some(&export), None, || false)
            .unwrap()
            .unwrap();
        assert_eq!(kept, first, "an inferior read cannot hide a value");
        fake.pass = 2;
        cache.current.as_mut().unwrap().next_attempt = Instant::now();
        cache.row_sessions.clear();
        let recovered = cache
            .read(&image, &mut fake, Some(&export), None, || false)
            .unwrap()
            .unwrap();
        assert!(recovered.old_complete);
        assert!(
            recovered.old.iter().any(|stat| stat.grade.is_some()),
            "verified reread produces grades"
        );
        // The partial center is retried; the verified right roll is read only once.
        let blocks = fake
            .requests
            .iter()
            .filter(|(layout, _, _)| *layout == recognize::Layout::Block)
            .collect::<Vec<_>>();
        assert_eq!(
            blocks.iter().filter(|(_, width, _)| *width == 450).count(),
            3
        );
        if !single {
            assert_eq!(
                blocks.iter().filter(|(_, width, _)| *width == 420).count(),
                1
            );
        }

        // A changed rank pixel with the same recognized rank keeps a verified pair quiet.
        let at = (1184 * decoded.width as usize + 1210) * 4;
        pixels[at..at + 3].fill(0);
        let image = ImageView::new(
            decoded.width,
            decoded.height,
            decoded.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        fake.pass = 3;
        let read = cache
            .read(&image, &mut fake, Some(&export), None, || false)
            .unwrap();
        if single {
            assert!(read.is_none());
        } else {
            assert!(read.is_some());
        }
    }
}
