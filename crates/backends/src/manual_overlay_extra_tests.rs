#[cfg(test)]
mod tests {
    use super::super::tests::fixture_block;
    use super::super::*;
    use corpus::pipelines::reward::load_default_frames;
    use recognize::engine::{OcrLine, OcrOutput, OcrWord};
    use recognize::fake::{FakeEngine, FakeScript};
    use recognize::image::PixelRect;

    #[test]
    fn requires_models_real_focus_switch_reacquires_both_rolls_and_grades_independently() {
        let Some(mut engine) = crate::test_models::model() else {
            return;
        };
        let export = super::super::super::tests::export();
        let mut cache = RivenCache::default();
        for (index, (bytes, occupied)) in [
            (
                include_bytes!("../../recognize/tests/fixtures/riven-cycle/comparison2.png")
                    .as_slice(),
                [true, true, false],
            ),
            (
                include_bytes!("../../recognize/tests/fixtures/riven-cycle/comparison.png")
                    .as_slice(),
                [false, true, true],
            ),
            (
                include_bytes!("../../recognize/tests/fixtures/riven-cycle/comparison2.png")
                    .as_slice(),
                [true, true, false],
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let decoded = corpus_test_data::decode_png(bytes).unwrap();
            let pixels = decoded.rgba().unwrap();
            let image = ImageView::new(
                decoded.width,
                decoded.height,
                decoded.width as usize * 4,
                PixelFormat::Rgba8,
                &pixels,
            )
            .unwrap();
            if let Some(cached) = &mut cache.current {
                cached.next_attempt = Instant::now();
            }
            let read = cache
                .read(&image, engine.as_mut(), Some(&export), None, || false)
                .unwrap()
                .unwrap();
            assert_eq!(cache.current.as_ref().unwrap().occupied, occupied);
            assert!(!read.single && read.old_complete && read.new_complete);
            assert_eq!(
                read.old_details.rank,
                if index == 0 { None } else { Some(8) }
            );
            assert!(read.old.iter().any(|stat| stat.grade.is_some()));
            if index == 1 {
                let mut obscured = pixels.clone();
                for x in 1200..1390 {
                    let at = (1184 * decoded.width as usize + x) * 4;
                    obscured[at..at + 3].fill(0);
                }
                let obscured = ImageView::new(
                    decoded.width,
                    decoded.height,
                    decoded.width as usize * 4,
                    PixelFormat::Rgba8,
                    &obscured,
                )
                .unwrap();
                assert_eq!(
                    recognize::riven::focused_rank(&obscured, Interface::Full),
                    None
                );
                cache.current.as_mut().unwrap().next_attempt = Instant::now();
                let kept = cache
                    .read(&obscured, engine.as_mut(), Some(&export), None, || false)
                    .unwrap()
                    .unwrap();
                assert_eq!(kept.old_details.rank, Some(8));
                assert!(kept.old.iter().any(|stat| stat.grade.is_some()));
            }
            assert_eq!(read.new_details.weapon.as_deref(), Some("Ether Daggers"));
            assert!(
                read.new.iter().any(|stat| stat.grade.is_some()),
                "each focus independently resolves the weapon"
            );
        }
    }

    #[test]
    fn requires_models_real_selected_card_border_retry_produces_grades() {
        let Some(mut engine) = crate::test_models::model() else {
            return;
        };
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
        let read = RivenCache::default()
            .read(
                &image,
                engine.as_mut(),
                Some(&super::super::super::tests::export()),
                None,
                || false,
            )
            .unwrap()
            .unwrap();
        assert!(read.single && read.old_complete, "{read:?}");
        assert_eq!(read.old.len(), 4);
        assert!(read.old.iter().any(|stat| stat.grade.is_some()));
    }

    #[test]
    fn riven_cache_holds_a_proven_card_during_ocr_error_and_releases_on_departure() {
        let bytes = include_bytes!("../../recognize/tests/fixtures/riven-cycle/before2.png");
        let decoded = corpus_test_data::decode_png(bytes).unwrap();
        let pixels = decoded.rgba().unwrap();
        let image = ImageView::new(
            decoded.width,
            decoded.height,
            decoded.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        let fingerprint = card_fingerprint(&image, [false, true, false]).unwrap();
        let best = RivenView {
            single: true,
            old: vec![overlay::RivenStatView {
                text: "+9.2s Combo Duration".into(),
                grade: None,
                ..Default::default()
            }],
            new: vec![],
            old_complete: false,
            new_complete: false,
            ..Default::default()
        };
        let mut cache = RivenCache {
            current: Some(RivenRead {
                fingerprint,
                occupied: [false, true, false],
                best: best.clone(),
                screen: recognize::riven::Screen::Current(recognize::riven::Current {
                    text: "+9.2s Combo Duration".into(),
                    rank: None,
                    complete: false,
                }),
                identity: ComparisonIdentity::ConsistentOrUnknown,
                catalog: None,
                attempts: 1,
                next_attempt: Instant::now(),
            }),
            negative_hash: None,
            ..RivenCache::default()
        };
        let mut engine = FakeEngine::always(Err(recognize::OcrError::Engine("fixture")));
        assert_eq!(
            cache
                .read(&image, &mut engine, None, None, || false)
                .unwrap(),
            Some(best)
        );
        let blank = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/mods.png"
        ))
        .unwrap();
        let blank_pixels = blank.rgba().unwrap();
        let blank_image = ImageView::new(
            blank.width,
            blank.height,
            blank.width as usize * 4,
            PixelFormat::Rgba8,
            &blank_pixels,
        )
        .unwrap();
        engine.script().set_default(Ok(OcrOutput {
            lines: vec![],
            elapsed: Duration::ZERO,
        }));
        assert!(
            cache
                .read(&blank_image, &mut engine, None, None, || false)
                .unwrap()
                .is_none()
        );
        let count = engine.requests().len();
        assert!(
            cache
                .read(&blank_image, &mut engine, None, None, || false)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            engine.requests().len(),
            count,
            "unchanged unsupported screen is not OCRed repeatedly"
        );
    }

    #[test]
    fn reader_failure_is_inconclusive_until_a_successful_unmatched_frame() {
        let mut presence = ManualPresence::default();
        let kiosk = || {
            Read::Kiosk(KioskRead {
                cells: vec![],
                basket: vec![],
                scroll_dy: 0,
            })
        };
        assert_eq!(
            presence.observe(&Ok(Some(kiosk()))),
            ManualEvidence::NoValidatedLoss
        );
        for status in [
            OverlayScanStatus::ModelUnavailable,
            OverlayScanStatus::Ambiguous,
            OverlayScanStatus::UnsupportedLayout,
        ] {
            assert_eq!(
                presence.observe(&Err(status)),
                ManualEvidence::NoValidatedLoss
            );
        }
        assert_eq!(presence.observe(&Ok(None)), ManualEvidence::ValidatedLoss);
        assert_eq!(presence.observe(&Ok(None)), ManualEvidence::NoValidatedLoss);
        assert_eq!(
            presence.observe(&Ok(Some(kiosk()))),
            ManualEvidence::NoValidatedLoss
        );
        assert_eq!(presence.observe(&Ok(None)), ManualEvidence::ValidatedLoss);
    }

    #[test]
    fn reward_engine_and_crop_failures_do_not_become_screen_loss() {
        use recognize::engine::OcrError;
        use recognize::reward::ReadFailure;
        let cases =
            load_default_frames(&["reward-masked-2card-tooltip", "reward-masked-4card-fps"])
                .unwrap();
        for case in &cases {
            let id = &case.id;
            let mut engine = FakeEngine::always(Err(OcrError::Engine("fixture failure")));
            assert!(
                matches!(
                    reward_read(
                        &mut engine,
                        &case.view(),
                        &case.catalog,
                        ReadOptions::default()
                    ),
                    Err(OverlayScanStatus::ModelUnavailable)
                ),
                "{id}"
            );
        }
        assert!(matches!(
            reward_failure(ReadFailure::Crop(
                recognize::image::ImageError::CropOutOfBounds
            )),
            Err(OverlayScanStatus::UnsupportedLayout)
        ));
        assert!(matches!(
            reward_failure(ReadFailure::NoCandidates),
            Ok(None)
        ));
        assert!(matches!(
            reward_failure(ReadFailure::Blank { slot: 0 }),
            Ok(None)
        ));
        assert!(matches!(
            reward_failure(ReadFailure::NoMatch { slot: 0 }),
            Ok(None)
        ));
    }

    #[test]
    fn multiple_matches_stay_ambiguous_even_if_another_reader_fails() {
        let riven = Read::Riven(RivenView {
            single: true,
            old: vec![],
            new: vec![],
            old_complete: false,
            new_complete: false,
            ..Default::default()
        });
        let reward = Read::Reward(vec![], Interface::Full);
        let error = Some(OverlayScanStatus::ModelUnavailable);
        assert!(matches!(
            unique([Some(riven.clone()), Some(reward), None], error),
            Err(OverlayScanStatus::Ambiguous)
        ));
        assert!(matches!(
            unique([Some(riven), None, None], error),
            Ok(Some(Read::Riven(_)))
        ));
        assert!(matches!(
            unique([None, None, None], error),
            Err(OverlayScanStatus::ModelUnavailable)
        ));
    }

    fn text(value: &str) -> Result<OcrOutput, recognize::OcrError> {
        let bbox = PixelRect {
            x: 0,
            y: 0,
            width: 10,
            height: 10,
        };
        Ok(OcrOutput {
            lines: vec![OcrLine {
                words: vec![OcrWord {
                    text: value.to_owned(),
                    confidence: 1.0,
                    bbox,
                    symbols: vec![],
                }],
                bbox,
                confidence: 1.0,
            }],
            elapsed: Duration::ZERO,
        })
    }

    fn with_three_bars(case: &corpus::pipelines::reward::FrameCase) -> Vec<u8> {
        let mut pixels = case.image.data().to_vec();
        let width = case.image.width() as usize;
        for card in 0..3 {
            for y in 478..481 {
                for x in 599 + 242 * card..837 + 242 * card {
                    let at = (y * width + x) * 4;
                    pixels[at..at + 3].fill(200);
                }
            }
        }
        pixels
    }

    #[test]
    fn reward_requires_proven_count_and_every_title() {
        let cases = load_default_frames(&[
            "reward-masked-2card-tooltip",
            "reward-masked-4card-fps",
            "reward-3card-1080p",
            "reward-4card-1080p",
        ])
        .unwrap();
        let [tooltip, fps, three, four] = cases.as_slice() else {
            panic!("expected all four reward fixtures");
        };
        for (case, count) in [(tooltip, 2), (fps, 4)] {
            let id = &case.id;
            assert_eq!(
                recognize::interface::search_reward(&case.view()).map(|(_, n)| n),
                Some(count),
                "{id}"
            );
            let script = FakeScript::new();
            if count == 2 {
                script.push(text(""));
                script.push(text(""));
            }
            for name in &case.expected {
                script.push(text(name));
            }
            let mut engine = FakeEngine::with_script(script);
            let Some(Read::Reward(cards, _)) = reward_read(
                &mut engine,
                &case.view(),
                &case.catalog,
                ReadOptions::default(),
            )
            .unwrap() else {
                panic!("{id} must publish exactly {count} validated cards");
            };
            assert_eq!(
                cards.iter().map(|c| &c.name).collect::<Vec<_>>(),
                case.expected.iter().collect::<Vec<_>>(),
                "{id}"
            );
        }
        let pixels = with_three_bars(three);
        let view = ImageView::new(1920, 1080, 1920 * 4, PixelFormat::Rgba8, &pixels).unwrap();
        assert_eq!(
            recognize::interface::search_reward(&view).map(|(_, n)| n),
            Some(3)
        );
        let script = FakeScript::new();
        script.push(text(""));
        script.push(text(""));
        for name in &three.expected {
            script.push(text(name));
        }
        let mut engine = FakeEngine::with_script(script);
        let Some(Read::Reward(cards, _)) =
            reward_read(&mut engine, &view, &three.catalog, ReadOptions::default()).unwrap()
        else {
            panic!("expected three complete cards")
        };
        assert_eq!(
            cards.iter().map(|c| &c.name).collect::<Vec<_>>(),
            three.expected.iter().collect::<Vec<_>>()
        );
        let script = FakeScript::new();
        script.push(text(""));
        for name in &four.expected {
            script.push(text(name));
        }
        let mut engine = FakeEngine::with_script(script);
        assert!(
            reward_read(
                &mut engine,
                &four.view(),
                &four.catalog,
                ReadOptions::default()
            )
            .unwrap()
            .is_none(),
            "a missing side cannot become a three-card result"
        );
    }

    #[test]
    fn requires_models_damaged_four_does_not_publish_three() {
        let Some(mut engine) = crate::test_models::model() else {
            return;
        };
        let cases = load_default_frames(&["reward-4card-1080p"]).unwrap();
        let case = &cases[0];
        let pixels = with_three_bars(case);
        let image = ImageView::new(1920, 1080, 1920 * 4, PixelFormat::Rgba8, &pixels).unwrap();
        assert_eq!(
            recognize::interface::search_reward(&image).map(|(_, n)| n),
            Some(3)
        );
        assert!(
            reward_read(
                engine.as_mut(),
                &image,
                &case.catalog,
                ReadOptions::default()
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn requires_models_real_model_reads_proven_reward_corpus_frames() {
        let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
            assert!(std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none());
            return;
        };
        let chosen =
            recognize::choice::reward(&recognize::choice::Locations::with_models(models)).unwrap();
        let mut engine = chosen.factory.create().unwrap();
        let cases = load_default_frames(&[
            "reward-masked-2card-tooltip",
            "reward-masked-4card-fps",
            "reward-3card-1080p",
        ])
        .unwrap();
        for case in &cases {
            let id = &case.id;
            let pixels = (case.id == "reward-3card-1080p").then(|| with_three_bars(case));
            let view = pixels.as_ref().map_or_else(
                || case.view(),
                |p| ImageView::new(1920, 1080, 1920 * 4, PixelFormat::Rgba8, p).unwrap(),
            );
            let Some(Read::Reward(cards, _)) =
                reward_read(engine.as_mut(), &view, &case.catalog, chosen.read).unwrap()
            else {
                panic!("{id} must produce a complete validated reward read");
            };
            assert_eq!(
                cards.iter().map(|c| &c.name).collect::<Vec<_>>(),
                case.expected.iter().collect::<Vec<_>>(),
                "{id}"
            );
        }
    }
    #[test]
    fn fast_no_ink_probe_is_rate_limited_across_partial_and_missing_reads() {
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
        let old = "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage";
        let new = "Ether Daggers Nova\n+135.8% Heat\nx1.7 Damage to Grineer";
        let initial = recognize::riven::Screen::Comparison(recognize::riven::Comparison {
            old: old.into(),
            new: new.into(),
            rank: Some(8),
            old_complete: false,
            new_complete: false,
        });
        let (best, identity) = riven_view(&initial, None, None);
        let mut cache = RivenCache {
            current: Some(RivenRead {
                fingerprint: card_fingerprint(&image, [false, true, true]).unwrap(),
                occupied: [false, true, true],
                best,
                screen: initial,
                identity,
                catalog: None,
                attempts: 1,
                next_attempt: Instant::now() + Duration::from_secs(30),
            }),
            ..RivenCache::default()
        };
        let mut dark_pixels = pixels;
        for y in 845..1100 {
            for x in 1100..1450 {
                let pos = (y * decoded.width as usize + x) * 4;
                dark_pixels[pos..pos + 3].fill(0);
            }
        }
        let script = FakeScript::new();
        let mut engine = FakeEngine::with_script(script.clone());
        for index in 0..5 {
            let mut frame = dark_pixels.clone();
            let pos = (950 * decoded.width as usize + 1100 + index) * 4;
            frame[pos] = 20 + index as u8;
            let frame = ImageView::new(
                decoded.width,
                decoded.height,
                decoded.width as usize * 4,
                PixelFormat::Rgba8,
                &frame,
            )
            .unwrap();
            assert!(!card_may_have_ink(&frame));
            if index == 0 {
                for text in ["", old, new] {
                    script.push(Ok(fixture_block(text)));
                }
                assert!(
                    cache
                        .read(&frame, &mut engine, None, None, || false)
                        .unwrap()
                        .is_some()
                );
                assert_eq!(script.requests().len(), 3);
            } else if index < 3 {
                assert!(
                    cache
                        .read(&frame, &mut engine, None, None, || false)
                        .unwrap()
                        .is_none()
                );
                assert!(cache.deferred());
                assert_eq!(
                    script.requests().len(),
                    3,
                    "changed partials must not repeat OCR"
                );
            } else if index == 3 {
                cache.fast_probe_after = Some(Instant::now() - Duration::from_secs(1));
                for _ in 0..3 {
                    script.push(Ok(fixture_block("")));
                }
                assert!(
                    cache
                        .read(&frame, &mut engine, None, None, || false)
                        .unwrap()
                        .is_none()
                );
                assert!(cache.current.is_none());
                assert_eq!(script.requests().len(), 6);
            } else {
                assert!(
                    cache
                        .read(&frame, &mut engine, None, None, || false)
                        .unwrap()
                        .is_none()
                );
                assert!(cache.deferred());
                assert_eq!(
                    script.requests().len(),
                    6,
                    "a miss cannot replenish the fast probe"
                );
                for earlier in [
                    Read::Reward(vec![], Interface::Full),
                    Read::Kiosk(KioskRead {
                        cells: vec![],
                        basket: vec![],
                        scroll_dy: 0,
                    }),
                ] {
                    let mut presence = ManualPresence::default();
                    assert_eq!(
                        presence.observe(&Ok(Some(earlier))),
                        ManualEvidence::NoValidatedLoss
                    );
                    let pending =
                        with_pending_riven(unique([None, None, None], None), cache.deferred());
                    assert!(matches!(pending, Err(OverlayScanStatus::Scanning)));
                    assert_eq!(presence.observe(&pending), ManualEvidence::NoValidatedLoss);
                    assert_eq!(presence.observe(&Ok(None)), ManualEvidence::ValidatedLoss);
                }
            }
        }
    }

    #[test]
    fn same_frame_title_conflict_withdraws_and_latches_grades() {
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
        let mut export = super::super::super::tests::export();
        export.weapons.insert(
            "/other".into(),
            riven::Weapon {
                name: "Other Daggers".into(),
                attenuation: Some(1.2),
                category: "Melee".into(),
            },
        );
        let old = "Ether Daggers\n+104.5% Critical Damage\n+178.8% Melee Damage\n+9.2s Combo Duration\n-96.6% Chance to Gain\nCombo Count";
        let new = "Unread Weapon\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested";
        let initial = recognize::riven::Screen::Comparison(recognize::riven::Comparison {
            old: old.into(),
            new: new.into(),
            rank: Some(8),
            old_complete: true,
            new_complete: false,
        });
        for (observed_old, observed_new) in [
            (
                old.to_owned(),
                new.replace("Unread Weapon", "Other Daggers"),
            ),
            (
                old.replace("Ether Daggers", "Other Daggers"),
                new.to_owned(),
            ),
        ] {
            let (best, identity) = riven_view(&initial, Some(&export), None);
            assert!(best.old.iter().any(|stat| stat.grade.is_some()));
            let mut cache = RivenCache {
                current: Some(RivenRead {
                    fingerprint: card_fingerprint(&image, [false, true, true]).unwrap(),
                    occupied: [false, true, true],
                    best,
                    screen: initial.clone(),
                    identity,
                    catalog: None,
                    attempts: 1,
                    next_attempt: Instant::now(),
                }),
                negative_hash: None,
                ..RivenCache::default()
            };
            let script = FakeScript::new();
            for (old_text, new_text) in [(observed_old.as_str(), observed_new.as_str()), (old, new)]
            {
                script.push(Ok(fixture_block(old_text)));
                script.push(Ok(fixture_block(new_text)));
            }
            let mut engine = FakeEngine::with_script(script.clone());
            cache.row_sessions.clear();
            let conflicted = cache
                .read(&image, &mut engine, Some(&export), None, || false)
                .unwrap()
                .unwrap();
            assert!(
                conflicted
                    .old
                    .iter()
                    .chain(&conflicted.new)
                    .all(|stat| stat.grade.is_none())
            );
            assert_eq!(conflicted.old_details.rank, None);
            assert_eq!(conflicted.new_details.rank, None);
            assert!(
                conflicted
                    .old
                    .iter()
                    .chain(&conflicted.new)
                    .all(|row| row.quality.is_none() && row.curse.is_none())
            );
            assert_eq!(
                cache.current.as_ref().unwrap().identity,
                ComparisonIdentity::Conflict
            );
            cache.current.as_mut().unwrap().next_attempt = Instant::now();
            cache.row_sessions.clear();
            let again = cache
                .read(&image, &mut engine, Some(&export), None, || false)
                .unwrap()
                .unwrap();
            assert!(
                again
                    .old
                    .iter()
                    .chain(&again.new)
                    .all(|stat| stat.grade.is_none())
            );
            let mut changed_pixels = pixels.clone();
            let at = (950 * decoded.width as usize + 1100) * 4;
            changed_pixels[at] ^= 0xff;
            let changed = ImageView::new(
                decoded.width,
                decoded.height,
                decoded.width as usize * 4,
                PixelFormat::Rgba8,
                &changed_pixels,
            )
            .unwrap();
            for text in [old, new] {
                script.push(Ok(fixture_block(text)));
            }
            cache.current.as_mut().unwrap().next_attempt = Instant::now();
            cache.row_sessions.clear();
            let same_pair = cache
                .read(&changed, &mut engine, Some(&export), None, || false)
                .unwrap()
                .unwrap();
            assert!(
                same_pair
                    .old
                    .iter()
                    .chain(&same_pair.new)
                    .all(|stat| stat.grade.is_none())
            );
            assert_eq!(
                cache.current.as_ref().unwrap().identity,
                ComparisonIdentity::Conflict
            );

            // Ambiguous title or rank reads are not proof that the conflicted pair changed.
            let ambiguous = [
                (
                    old.to_owned(),
                    new.replace("Unread Weapon", "Ether Daggers"),
                    false,
                ),
                (
                    old.replacen("Ether Daggers\n", "", 1),
                    new.to_owned(),
                    false,
                ),
                (old.to_owned(), new.to_owned(), true),
            ];
            for (i, (old_text, new_text, rank_missing)) in ambiguous.into_iter().enumerate() {
                let mut uncertain_pixels = changed_pixels.clone();
                let pos = (950 * decoded.width as usize + 1101 + i) * 4;
                uncertain_pixels[pos] ^= 0xff;
                if rank_missing {
                    for j in 0..8 {
                        let pos = (1184 * decoded.width as usize + 1210 + j * 21) * 4;
                        uncertain_pixels[pos..pos + 3].fill(0);
                    }
                }
                let uncertain = ImageView::new(
                    decoded.width,
                    decoded.height,
                    decoded.width as usize * 4,
                    PixelFormat::Rgba8,
                    &uncertain_pixels,
                )
                .unwrap();
                for text in [&old_text, &new_text] {
                    script.push(Ok(fixture_block(text)));
                }
                cache.current.as_mut().unwrap().next_attempt = Instant::now();
                cache.row_sessions.clear();
                let result = cache
                    .read(&uncertain, &mut engine, Some(&export), None, || false)
                    .unwrap()
                    .unwrap();
                assert!(
                    result
                        .old
                        .iter()
                        .chain(&result.new)
                        .all(|stat| stat.grade.is_none())
                );
                let cached = cache.current.as_ref().unwrap();
                assert_eq!(cached.identity, ComparisonIdentity::Conflict);
                if rank_missing {
                    assert!(
                        matches!(&cached.screen, recognize::riven::Screen::Comparison(pair) if pair.rank.is_none())
                    );
                }
                assert!(same_comparison(
                    cache.conflict_anchor.as_ref().unwrap(),
                    &initial
                ));
            }

            // An OCR miss does not clear the conflict even when pixels changed.
            let mut missed_pixels = changed_pixels.clone();
            let pos = (950 * decoded.width as usize + 1110) * 4;
            missed_pixels[pos] ^= 0xff;
            let missed_image = ImageView::new(
                decoded.width,
                decoded.height,
                decoded.width as usize * 4,
                PixelFormat::Rgba8,
                &missed_pixels,
            )
            .unwrap();
            for _ in 0..2 {
                script.push(Ok(fixture_block("")));
            }
            cache.current.as_mut().unwrap().next_attempt = Instant::now();
            cache.row_sessions.clear();
            assert!(
                cache
                    .read(&missed_image, &mut engine, Some(&export), None, || false)
                    .unwrap()
                    .is_none()
            );
            assert!(same_comparison(
                cache.conflict_anchor.as_ref().unwrap(),
                &initial
            ));
            for text in [old, new] {
                script.push(Ok(fixture_block(text)));
            }
            cache.row_sessions.clear();
            let recovered = cache
                .read(&changed, &mut engine, Some(&export), None, || false)
                .unwrap()
                .unwrap();
            assert!(
                recovered
                    .old
                    .iter()
                    .chain(&recovered.new)
                    .all(|stat| stat.grade.is_none())
            );
            assert_eq!(
                cache.current.as_ref().unwrap().identity,
                ComparisonIdentity::Conflict
            );

            // Give the replacement seven independent text rows matching the scripted OCR.
            for y in 825..1100 {
                for x in 1100..1450 {
                    let pos = (y * decoded.width as usize + x) * 4;
                    changed_pixels[pos..pos + 3].fill(0);
                }
            }
            for row in 0..7 {
                for y in 845 + row * 30..855 + row * 30 {
                    for x in 1120..1300 {
                        let pos = (y * decoded.width as usize + x) * 4;
                        changed_pixels[pos..pos + 3].copy_from_slice(&[200, 0, 255]);
                    }
                }
            }
            for y in 825..1058 {
                for x in 1615..1925 {
                    let pos = (y * decoded.width as usize + x) * 4;
                    changed_pixels[pos..pos + 3].fill(0);
                }
            }
            for row in 0..6 {
                for y in 845 + row * 30..855 + row * 30 {
                    for x in 1660..1850 {
                        let pos = (y * decoded.width as usize + x) * 4;
                        changed_pixels[pos..pos + 3].copy_from_slice(&[90, 0, 180]);
                    }
                }
            }
            let replacement = ImageView::new(
                decoded.width,
                decoded.height,
                decoded.width as usize * 4,
                PixelFormat::Rgba8,
                &changed_pixels,
            )
            .unwrap();
            let replacement_old = old
                .replace("Ether Daggers", "Other Daggers Acri-\ntempiata")
                .replace("+104.5%", "+105.5%");
            let replacement_new = old
                .replace("Ether Daggers", "Other Daggers Argi")
                .replace("+104.5%", "+108.5%");
            for text in [&replacement_old, &replacement_new] {
                script.push(Ok(fixture_block(text)));
            }
            cache.current.as_mut().unwrap().next_attempt = Instant::now();
            cache.row_sessions.clear();
            let replaced = cache
                .read(&replacement, &mut engine, Some(&export), None, || false)
                .unwrap()
                .unwrap();
            assert_eq!(
                cache.current.as_ref().unwrap().identity,
                ComparisonIdentity::ConsistentOrUnknown,
                "replacement screen={:?} raw={:?}",
                cache.current.as_ref().unwrap().screen,
                riven_view(&cache.current.as_ref().unwrap().screen, Some(&export), None)
            );
            assert!(
                replaced.old.iter().any(|stat| stat.grade.is_some()),
                "a proven replacement clears the old conflict: {replaced:?}"
            );
            assert!(cache.conflict_anchor.is_none());

            // The unsupported screen is withdrawn; the anchor remains visit-scoped.
            cache.conflict_anchor = Some(initial.clone());
            cache.current.as_mut().unwrap().identity = ComparisonIdentity::Conflict;
            cache.current.as_mut().unwrap().next_attempt = Instant::now();
            let blank = corpus_test_data::decode_png(include_bytes!(
                "../../recognize/tests/fixtures/riven-cycle/mods.png"
            ))
            .unwrap();
            let blank_pixels = blank.rgba().unwrap();
            let blank_image = ImageView::new(
                blank.width,
                blank.height,
                blank.width as usize * 4,
                PixelFormat::Rgba8,
                &blank_pixels,
            )
            .unwrap();
            engine.script().set_default(Ok(OcrOutput {
                lines: vec![],
                elapsed: Duration::ZERO,
            }));
            cache.row_sessions.clear();
            assert!(
                cache
                    .read(&blank_image, &mut engine, Some(&export), None, || false)
                    .unwrap()
                    .is_none()
            );
            assert!(cache.conflict_anchor.is_some());
            assert!(cache.current.is_none());
            assert!(RivenCache::default().conflict_anchor.is_none());
        }
    }
    #[test]
    fn cold_pair_promotes_either_selected_roll() {
        let comparison = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/comparison2.png"
        ))
        .unwrap();
        let pixels = comparison.rgba().unwrap();
        let image = ImageView::new(
            comparison.width,
            comparison.height,
            comparison.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        let screen = recognize::riven::Screen::Comparison(recognize::riven::Comparison {
            old: "Ether Daggers Acri-tempiata\n+104.5% Critical Damage\n+178.8% Melee Damage"
                .into(),
            new: "Ether Daggers Argipha\n+135.8% Heat\nx1.7 Damage to Grineer".into(),
            rank: Some(8),
            old_complete: true,
            new_complete: true,
        });
        let export = super::super::super::tests::export();
        let mut partial = screen.clone();
        if let recognize::riven::Screen::Comparison(cards) = &mut partial {
            cards.new_complete = false;
        }
        let (view, identity) = riven_view(&partial, Some(&export), None);
        let saved_old = cold_snapshot(&image, &partial, [true, true, false], &view, identity)
            .expect("a verified old roll is retained independently");
        assert!(saved_old.0.text.contains("+104.5"));
        assert!(saved_old.2.is_none());
        let mut partial_old = screen.clone();
        if let recognize::riven::Screen::Comparison(cards) = &mut partial_old {
            cards.old_complete = false;
        }
        let (new_view, new_identity) = riven_view(&partial_old, Some(&export), None);
        let saved_new = cold_snapshot(
            &image,
            &partial_old,
            [true, true, false],
            &new_view,
            new_identity,
        )
        .expect("a verified new roll is retained independently");
        assert!(saved_new.0.text.contains("+135.8"));
        assert!(saved_new.2.is_none());
        let mut cache = RivenCache {
            current: Some(RivenRead {
                fingerprint: card_fingerprint(&image, [true, true, false]).unwrap(),
                occupied: [true, true, false],
                best: view,
                screen: partial.clone(),
                identity,
                catalog: None,
                attempts: 1,
                next_attempt: Instant::now(),
            }),
            ..Default::default()
        };
        assert!(cache.snapshot().is_none());
        let recovered = cache
            .reconcile_same(
                &image,
                Ok(Some((screen, [true, true, false]))),
                Some(&export),
                None,
            )
            .unwrap();
        assert!(recovered.old_complete && recovered.new_complete);
        let snapshot = cache
            .snapshot()
            .expect("complete cold retry establishes both rolls");
        assert_eq!(snapshot.0.rank, None);
        assert_eq!(snapshot.2.as_ref().unwrap().0.rank, Some(8));
        let mut earlier = snapshot.clone();
        earlier.0.rank = Some(8);
        let mut refreshed = snapshot.clone();
        refreshed.2.as_mut().unwrap().0.rank = None;
        preserve_snapshot_evidence(&mut refreshed, &earlier);
        assert_eq!(refreshed.0.rank, Some(8));
        assert_eq!(refreshed.2.as_ref().unwrap().0.rank, Some(8));

        let old_focused = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/comparison.png"
        ))
        .unwrap();
        let old_focused_pixels = old_focused.rgba().unwrap();
        let old_focused_image = ImageView::new(
            old_focused.width,
            old_focused.height,
            old_focused.width as usize * 4,
            PixelFormat::Rgba8,
            &old_focused_pixels,
        )
        .unwrap();
        let focused_screen = cache.current.as_ref().unwrap().screen.clone();
        let (focused_view, focused_identity) = riven_view(&focused_screen, Some(&export), None);
        let focused_snapshot = refresh_comparison_snapshot(
            &old_focused_image,
            &focused_screen,
            [false, true, true],
            &focused_view,
            focused_identity,
            Some(&snapshot),
        )
        .unwrap();
        assert_eq!(focused_snapshot.2.as_ref().unwrap().0.rank, Some(8));
        let selected_new = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/after.png"
        ))
        .unwrap();
        let selected_pixels = selected_new.rgba().unwrap();
        let selected_image = ImageView::new(
            selected_new.width,
            selected_new.height,
            selected_new.width as usize * 4,
            PixelFormat::Rgba8,
            &selected_pixels,
        )
        .unwrap();
        let mut next_worker = RivenCache::default();
        next_worker.seed_snapshot(Some(focused_snapshot));
        let mut no_ocr = FakeEngine::always(Err(recognize::OcrError::Engine("unexpected OCR")));
        let chosen = next_worker
            .read(&selected_image, &mut no_ocr, Some(&export), None, || false)
            .unwrap()
            .unwrap();
        assert_eq!(chosen.old_details.rank, Some(8));

        // A newly unreadable incoming roll must not keep an unrelated older incoming roll.
        let mut obsolete = snapshot.clone();
        obsolete.2.as_mut().unwrap().1 = obsolete.1.clone();
        let (partial_view, partial_identity) = riven_view(&partial, Some(&export), None);
        let refreshed = refresh_comparison_snapshot(
            &old_focused_image,
            &partial,
            [false, true, true],
            &partial_view,
            partial_identity,
            Some(&obsolete),
        )
        .unwrap();
        assert!(refreshed.2.is_none());

        // A latched conflict cannot leave a transferable snapshot behind.
        cache.current.as_mut().unwrap().identity = ComparisonIdentity::Conflict;
        cache.reconcile_same(&image, Ok(None), Some(&export), None);
        assert!(cache.snapshot().is_none());
        assert!(cache.take_snapshot_invalidated());

        // A recognized comparison with unreadable Current retains the independently
        // verified incoming card, rather than retaining the unreadable card.
        let mut obscured = pixels.clone();
        let old_rect =
            recognize::riven::regions(comparison.width, comparison.height, Interface::Full)
                .unwrap()[0];
        for y in old_rect.y..old_rect.y + old_rect.height {
            let start = (y as usize * comparison.width as usize + old_rect.x as usize) * 4;
            obscured[start..start + old_rect.width as usize * 4].fill(0);
        }
        let obscured_image = ImageView::new(
            comparison.width,
            comparison.height,
            comparison.width as usize * 4,
            PixelFormat::Rgba8,
            &obscured,
        )
        .unwrap();
        assert!(
            super::super::super::cycle_fingerprint::CardInk::measure(&obscured_image, 0).is_none()
        );
        let mut cache = RivenCache {
            retained_selected: Some(snapshot.clone()),
            ..Default::default()
        };
        let cards = recognize::riven::Screen::Comparison(recognize::riven::Comparison {
            old: String::new(),
            new: snapshot.2.as_ref().unwrap().0.text.clone(),
            rank: Some(8),
            old_complete: false,
            new_complete: true,
        });
        let (view, identity) = riven_view(&cards, Some(&export), None);
        cache.update_snapshot(
            &obscured_image,
            &cards,
            [true, true, false],
            &view,
            identity,
        );
        assert_eq!(
            cache.snapshot().unwrap().0.text,
            snapshot.2.as_ref().unwrap().0.text
        );
        assert!(!cache.take_snapshot_invalidated());
        cache.seed_snapshot(Some(snapshot.clone()));
        cache.update_snapshot(
            &image,
            &cards,
            [true, true, false],
            &view,
            ComparisonIdentity::Conflict,
        );
        assert!(cache.snapshot().is_none());
        assert!(cache.take_snapshot_invalidated());
        let pixels_from_comparison = pixels.clone();
        for (bytes, expected) in [
            (
                include_bytes!("../../recognize/tests/fixtures/riven-cycle/before2.png").as_slice(),
                "+104.5",
            ),
            (
                include_bytes!("../../recognize/tests/fixtures/riven-cycle/after.png").as_slice(),
                "+135.8",
            ),
        ] {
            let selected = corpus_test_data::decode_png(bytes).unwrap();
            let pixels = selected.rgba().unwrap();
            let image = ImageView::new(
                selected.width,
                selected.height,
                selected.width as usize * 4,
                PixelFormat::Rgba8,
                &pixels,
            )
            .unwrap();
            let mut cache = RivenCache {
                retained_selected: Some(snapshot.clone()),
                ..Default::default()
            };
            let mut engine = FakeEngine::always(Err(recognize::OcrError::Engine("unexpected OCR")));
            let result = cache
                .read(&image, &mut engine, Some(&export), None, || false)
                .unwrap()
                .unwrap();
            assert!(result.old.iter().any(|stat| stat.text.contains(expected)));
            assert!(engine.requests().is_empty());

            // Recompose the next comparison with the chosen card in the focused Current slot.
            let next = corpus_test_data::decode_png(include_bytes!(
                "../../recognize/tests/fixtures/riven-cycle/comparison.png"
            ))
            .unwrap();
            let mut next_pixels = next.rgba().unwrap();
            if expected == "+135.8" {
                let rect =
                    recognize::riven::regions(next.width, next.height, Interface::Full).unwrap()[1];
                for y in rect.y..rect.y + rect.height {
                    let start = (y as usize * next.width as usize + rect.x as usize) * 4;
                    let end = start + rect.width as usize * 4;
                    next_pixels[start..end].copy_from_slice(&pixels_from_comparison[start..end]);
                }
            }
            let next_image = ImageView::new(
                next.width,
                next.height,
                next.width as usize * 4,
                PixelFormat::Rgba8,
                &next_pixels,
            )
            .unwrap();
            let mut next_engine = FakeEngine::always(Ok(fixture_block("")));
            cache.current.as_mut().unwrap().next_attempt = Instant::now();
            let next_result = cache
                .read(&next_image, &mut next_engine, Some(&export), None, || false)
                .unwrap()
                .unwrap();
            assert!(
                next_result
                    .old
                    .iter()
                    .any(|stat| stat.text.contains(expected))
            );
            assert_eq!(next_engine.requests().len(), 1);
        }
    }
}
