use super::tests::fixture_block;
use super::*;
use recognize::fake::{FakeEngine, FakeScript};

#[test]
fn previous_choice_is_reused_directly_as_next_old_roll() {
    let comparison = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/comparison2.png"
    ))
    .unwrap();
    let previous_pixels = comparison.rgba().unwrap();
    let previous = ImageView::new(
        comparison.width,
        comparison.height,
        comparison.width as usize * 4,
        PixelFormat::Rgba8,
        &previous_pixels,
    )
    .unwrap();
    let old = recognize::riven::Current {
        text: "Ether Daggers Acri-tempiata\n+104.5% Critical Damage\n+178.8% Melee Damage\n+9.2s Combo Duration\n-96.6% Chance to Gain Combo Count".into(),
        rank: None,
        complete: true,
    };
    let new = recognize::riven::Current {
        text: "Ether Daggers Argipha\n+135.8% Heat\nx1.7 Damage to Grineer".into(),
        rank: Some(8),
        complete: true,
    };
    let old_ink = super::super::cycle_fingerprint::CardInk::measure(&previous, 0).unwrap();
    let new_ink = super::super::cycle_fingerprint::CardInk::measure(&previous, 1).unwrap();
    let template = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/comparison.png"
    ))
    .unwrap();
    let before = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/before2.png"
    ))
    .unwrap();
    let before_pixels = before.rgba().unwrap();
    for (chosen_pixels, expected) in [(&before_pixels, "+104.5"), (&previous_pixels, "+135.8")] {
        let mut pixels = template.rgba().unwrap();
        let rect =
            recognize::riven::regions(template.width, template.height, Interface::Full).unwrap()[1];
        for y in rect.y..rect.y + rect.height {
            let start = (y as usize * template.width as usize + rect.x as usize) * 4;
            let end = start + rect.width as usize * 4;
            pixels[start..end].copy_from_slice(&chosen_pixels[start..end]);
        }
        let image = ImageView::new(
            template.width,
            template.height,
            template.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        let mut cache = RivenCache {
            retained_selected: Some((
                old.clone(),
                old_ink.clone(),
                Some((new.clone(), new_ink.clone())),
            )),
            ..Default::default()
        };
        let script = FakeScript::new();
        script.push(Ok(fixture_block(
            "Ether Daggers Argi\n+135.8% Heat\nx1.7 Damage to Grineer",
        )));
        let mut engine = FakeEngine::with_script(script.clone());
        let result = cache
            .read(&image, &mut engine, None, None, || false)
            .unwrap()
            .unwrap();
        assert!(result.old.iter().any(|stat| stat.text.contains(expected)));
        assert_eq!(script.requests().len(), 1, "only the new slot needs OCR");
        assert!(cache.snapshot().is_some());
    }
}

#[test]
fn confirmation_keeps_snapshot_and_departure_invalidates_it() {
    let selected = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/before2.png"
    ))
    .unwrap();
    let pixels = selected.rgba().unwrap();
    let image = ImageView::new(
        selected.width,
        selected.height,
        selected.width as usize * 4,
        PixelFormat::Rgba8,
        &pixels,
    )
    .unwrap();
    let old = recognize::riven::Current {
        text: "Ether Daggers Acri-tempiata\n+104.5% Critical Damage\n+178.8% Melee Damage".into(),
        rank: Some(8),
        complete: true,
    };
    let ink = super::super::cycle_fingerprint::CardInk::measure(&image, 1).unwrap();
    let mut cache = RivenCache {
        retained_selected: Some((old, ink, None)),
        ..RivenCache::default()
    };
    let confirmation = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/confirm.png"
    ))
    .unwrap();
    let pixels = confirmation.rgba().unwrap();
    let image = ImageView::new(
        confirmation.width,
        confirmation.height,
        confirmation.width as usize * 4,
        PixelFormat::Rgba8,
        &pixels,
    )
    .unwrap();
    let mut engine = FakeEngine::always(Ok(fixture_block("")));
    assert!(
        cache
            .read(&image, &mut engine, None, None, || false)
            .unwrap()
            .is_none()
    );
    assert!(cache.deferred());
    assert!(cache.snapshot().is_some());
    assert!(engine.requests().is_empty());
    let blank = vec![0; pixels.len()];
    let image = ImageView::new(
        confirmation.width,
        confirmation.height,
        confirmation.width as usize * 4,
        PixelFormat::Rgba8,
        &blank,
    )
    .unwrap();
    assert!(
        cache
            .read(&image, &mut engine, None, None, || false)
            .unwrap()
            .is_none()
    );
    assert!(cache.snapshot().is_none());
    assert!(cache.take_snapshot_invalidated());
    assert!(!cache.take_snapshot_invalidated());
}

#[test]
fn selected_choice_promotes_only_a_unique_pixel_match_without_ocr() {
    let old_frame = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/before2.png"
    ))
    .unwrap();
    let new_frame = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/after.png"
    ))
    .unwrap();
    let old_pixels = old_frame.rgba().unwrap();
    let new_pixels = new_frame.rgba().unwrap();
    let old_image = ImageView::new(
        old_frame.width,
        old_frame.height,
        old_frame.width as usize * 4,
        PixelFormat::Rgba8,
        &old_pixels,
    )
    .unwrap();
    let new_image = ImageView::new(
        new_frame.width,
        new_frame.height,
        new_frame.width as usize * 4,
        PixelFormat::Rgba8,
        &new_pixels,
    )
    .unwrap();
    let old = recognize::riven::Current {
        text: "Ether Daggers Acri-tempiata\n+104.5% Critical Damage\n+178.8% Melee Damage".into(),
        rank: Some(8),
        complete: true,
    };
    let new = recognize::riven::Current {
        text: "Ether Daggers Argipha\n+135.8% Heat\nx1.7 Damage to Grineer".into(),
        rank: Some(8),
        complete: true,
    };
    let old_ink = super::super::cycle_fingerprint::CardInk::measure(&old_image, 1).unwrap();
    let new_ink = super::super::cycle_fingerprint::CardInk::measure(&new_image, 1).unwrap();
    let export = super::super::tests::export();
    for (frame, expected) in [(&old_image, "+104.5"), (&new_image, "+135.8")] {
        let mut cache = RivenCache {
            retained_selected: Some((
                old.clone(),
                old_ink.clone(),
                Some((new.clone(), new_ink.clone())),
            )),
            ..RivenCache::default()
        };
        let mut engine = FakeEngine::always(Err(recognize::OcrError::Engine("unexpected OCR")));
        let result = cache
            .read(frame, &mut engine, Some(&export), None, || false)
            .unwrap()
            .unwrap();
        assert!(result.single);
        assert!(result.old.iter().any(|stat| stat.text.contains(expected)));
        assert!(engine.requests().is_empty());
        assert!(cache.retained_selected.as_ref().unwrap().2.is_none());
    }
}

#[test]
fn retained_selected_reads_only_the_incoming_card_when_ink_matches() {
    let selected = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/before2.png"
    ))
    .unwrap();
    let selected_pixels = selected.rgba().unwrap();
    let selected_image = ImageView::new(
        selected.width,
        selected.height,
        selected.width as usize * 4,
        PixelFormat::Rgba8,
        &selected_pixels,
    )
    .unwrap();
    let old = recognize::riven::Current {
            text: "Ether Daggers Acri-tempiata\n+104.5% Critical Damage\n+178.8% Melee Damage\n+9.2s Combo Duration\n-96.6% Chance to Gain Combo Count".into(),
            rank: Some(8), complete: true,
        };
    let ink = super::super::cycle_fingerprint::CardInk::measure(&selected_image, 1).unwrap();
    let comparison = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/comparison.png"
    ))
    .unwrap();
    let mut pixels = comparison.rgba().unwrap();
    for y in 825..1100usize {
        let start = (y * 2560 + 1100) * 4;
        let end = (y * 2560 + 1450) * 4;
        pixels[start..end].copy_from_slice(&selected_pixels[start..end]);
    }
    // Rank is independently verified as part of continuity.
    for x in 1210..1360usize {
        let start = (1184 * 2560 + x) * 4;
        pixels[start..start + 4].copy_from_slice(&selected_pixels[start..start + 4]);
    }
    let image = ImageView::new(
        comparison.width,
        comparison.height,
        comparison.width as usize * 4,
        PixelFormat::Rgba8,
        &pixels,
    )
    .unwrap();
    let script = FakeScript::new();
    script.push(Ok(fixture_block(
        "Ether Daggers Argipha\n+135.8% Heat\nx1.7 Damage to Grineer",
    )));
    let mut engine = FakeEngine::with_script(script.clone());
    let mut cache = RivenCache {
        retained_selected: Some((old, ink, None)),
        ..RivenCache::default()
    };
    let result = cache
        .read(&image, &mut engine, None, None, || false)
        .unwrap()
        .unwrap();
    assert!(!result.single);
    assert!(result.old_complete);
    assert!(result.old.iter().any(|stat| stat.text.contains("104.5")));
    assert!(result.new.iter().any(|stat| stat.text.contains("135.8")));
    assert_eq!(script.requests().len(), 1);
    assert!(
        cache
            .read(&image, &mut engine, None, None, || false)
            .unwrap()
            .is_some()
    );
    assert_eq!(script.requests().len(), 1);
}

#[test]
fn requires_models_independently_locked_new_survives_focus_change_and_old_recovers() {
    struct Selective {
        inner: Box<dyn recognize::OcrEngine>,
        reject_width: u32,
        calls: usize,
    }
    impl recognize::OcrEngine for Selective {
        fn info(&self) -> &recognize::EngineInfo {
            self.inner.info()
        }
        fn recognize(
            &mut self,
            request: &recognize::OcrRequest<'_>,
        ) -> Result<recognize::OcrOutput, recognize::OcrError> {
            self.calls += 1;
            if request.image.width() == self.reject_width && request.image.height() == 275 {
                return Err(recognize::OcrError::Engine("selective failure"));
            }
            self.inner.recognize(request)
        }
    }
    let Some(inner) = crate::test_models::model() else {
        return;
    };
    let mut engine = Selective {
        inner,
        reject_width: 380,
        calls: 0,
    };
    let mut export = super::super::tests::export();
    // The stat remains identifiable, but a missing usable base makes its range unavailable.
    export
        .classes
        .get_mut(&riven::RivenClass::Melee)
        .unwrap()
        .get_mut("WeaponMeleeFactionDamageInfested")
        .unwrap()
        .value = 0.0;
    let mut cache = RivenCache::default();
    let first = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/comparison2.png"
    ))
    .unwrap();
    let first_pixels = first.rgba().unwrap();
    let first_image = ImageView::new(
        first.width,
        first.height,
        first.width as usize * 4,
        PixelFormat::Rgba8,
        &first_pixels,
    )
    .unwrap();
    let first_read = cache
        .read(&first_image, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    assert!(first_read.new_complete);
    assert!(
        first_read
            .new
            .iter()
            .any(|stat| stat.identity.is_some() && stat.range.is_none())
    );
    assert!(!first_read.old_complete);
    assert!(cache.comparison_locks[1].is_some());
    let second = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/comparison.png"
    ))
    .unwrap();
    let second_pixels = second.rgba().unwrap();
    let second_image = ImageView::new(
        second.width,
        second.height,
        second.width as usize * 4,
        PixelFormat::Rgba8,
        &second_pixels,
    )
    .unwrap();
    engine.reject_width = 420;
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    let second_read = cache
        .read(&second_image, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    assert!(
        second_read.new_complete && second_read.old_complete,
        "first={first_read:?} second={second_read:?}"
    );
    assert!(
        second_read
            .new
            .iter()
            .any(|stat| stat.text.contains("135.8"))
    );
    assert!(
        second_read
            .old
            .iter()
            .any(|stat| stat.text.contains("104.5"))
    );
    assert!(cache.comparison_locks.iter().all(Option::is_some));
    let mut animated_pixels = second_pixels.clone();
    // This pixel is fingerprinted but outside printed card ink.
    let at = (850 * second.width as usize + 1100) * 4;
    animated_pixels[at] ^= 1;
    let animated = ImageView::new(
        second.width,
        second.height,
        second.width as usize * 4,
        PixelFormat::Rgba8,
        &animated_pixels,
    )
    .unwrap();
    assert!(
        card_fingerprint(&animated, [false, true, true])
            != card_fingerprint(&second_image, [false, true, true])
    );
    assert!(cache.comparison_inks_match(&animated));
    assert!(cache.same_comparison_focus(&animated));
    let calls = engine.calls;
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    let quiet = cache
        .read(&animated, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    assert_eq!(quiet, second_read);
    assert_eq!(engine.calls, calls);
    for frame in [&first_image, &second_image, &first_image] {
        cache.current.as_mut().unwrap().next_attempt = Instant::now() + Duration::from_secs(30);
        assert!(cache.comparison_inks_match(frame));
        let shown = cache
            .read(frame, &mut engine, Some(&export), None, || false)
            .unwrap()
            .unwrap();
        assert!(shown.old_complete && shown.new_complete);
        assert!(
            shown
                .new
                .iter()
                .any(|stat| stat.identity.is_some() && stat.range.is_none())
        );
        assert_eq!(engine.calls, calls);
    }
    // A changed printed glyph must not take the quiet cache path.
    let mut changed_pixels = first_pixels.clone();
    for y in 1063..1090usize {
        for x in 1112..1130usize {
            let at = (y * first.width as usize + x) * 4;
            changed_pixels[at..at + 3].fill(0);
        }
    }
    let changed = ImageView::new(
        first.width,
        first.height,
        first.width as usize * 4,
        PixelFormat::Rgba8,
        &changed_pixels,
    )
    .unwrap();
    assert!(!cache.comparison_inks_match(&changed));
    cache.current.as_mut().unwrap().next_attempt = Instant::now() + Duration::from_secs(30);
    let prior_calls = engine.calls;
    assert!(
        cache
            .read(&changed, &mut engine, Some(&export), None, || false)
            .unwrap()
            .is_none()
    );
    assert!(cache.deferred());
    assert_eq!(engine.calls, prior_calls);
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    engine.reject_width = 0;
    let _ = cache.read(&changed, &mut engine, Some(&export), None, || false);
    assert!(engine.calls > prior_calls);
    let blank = vec![0; first_pixels.len()];
    let departed = ImageView::new(
        first.width,
        first.height,
        first.width as usize * 4,
        PixelFormat::Rgba8,
        &blank,
    )
    .unwrap();
    if let Some(current) = &mut cache.current {
        current.next_attempt = Instant::now();
    }
    assert!(
        cache
            .read(&departed, &mut engine, Some(&export), None, || false)
            .unwrap()
            .is_none()
    );
    assert!(cache.comparison_locks.iter().all(Option::is_none));
}

#[test]
fn requires_models_old_lock_survives_ambiguous_comparison_then_new_focus() {
    struct Selective {
        inner: Box<dyn recognize::OcrEngine>,
        empty_widths: Vec<u32>,
        empty_all: bool,
        scripted: bool,
    }
    impl recognize::OcrEngine for Selective {
        fn info(&self) -> &recognize::EngineInfo {
            self.inner.info()
        }
        fn recognize(
            &mut self,
            request: &recognize::OcrRequest<'_>,
        ) -> Result<recognize::OcrOutput, recognize::OcrError> {
            if self.empty_all
                || (request.image.height() == 275
                    && self.empty_widths.contains(&request.image.width()))
            {
                return Ok(recognize::OcrOutput {
                    lines: vec![],
                    elapsed: Duration::ZERO,
                });
            }
            if self.scripted {
                return Ok(fixture_block(
                    "Ether Daggers Argipha\n+135.8% Heat\nx1.7 Damage to Grineer",
                ));
            }
            self.inner.recognize(request)
        }
    }
    let Some(inner) = crate::test_models::model() else {
        return;
    };
    let mut engine = Selective {
        inner,
        empty_widths: vec![420],
        empty_all: false,
        scripted: false,
    };
    let export = super::super::tests::export();
    let mut cache = RivenCache::default();
    let old = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/comparison.png"
    ))
    .unwrap();
    let pixels = old.rgba().unwrap();
    let image = ImageView::new(
        old.width,
        old.height,
        old.width as usize * 4,
        PixelFormat::Rgba8,
        &pixels,
    )
    .unwrap();
    let first = cache
        .read(&image, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    assert!(first.old_complete && first.old.iter().any(|stat| stat.grade.is_some()));
    assert!(cache.comparison_locks[0].is_some());
    // Keep transition timing independent of model inference; verify completeness with the model below.
    engine.scripted = true;
    let mut transition = pixels.clone();
    for y in 915..950usize {
        for x in 1150..1250usize {
            let at = (y * old.width as usize + x) * 4;
            transition[at..at + 3].fill(0);
        }
    }
    let transition_pixels = transition.clone();
    let transition = ImageView::new(
        old.width,
        old.height,
        old.width as usize * 4,
        PixelFormat::Rgba8,
        &transition,
    )
    .unwrap();
    assert!(recognize::riven::comparison_occupancy(&transition, Interface::Full).is_some());
    engine.empty_widths = vec![420, 450];
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    assert!(
        cache
            .read(&transition, &mut engine, Some(&export), None, || false)
            .unwrap()
            .is_none()
    );
    assert!(cache.deferred());
    assert!(cache.comparison_locks[0].is_some());
    // Returning to the exact prior frame ends this transition's grace period.
    assert!(
        cache
            .read(&image, &mut engine, Some(&export), None, || false)
            .unwrap()
            .is_some()
    );
    assert!(cache.ambiguous_until.is_none());
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    assert!(
        cache
            .read(&transition, &mut engine, Some(&export), None, || false)
            .unwrap()
            .is_none()
    );
    assert!(cache.deferred() && cache.ambiguous_until.is_some());
    cache.ambiguous_until = Some(Instant::now() + Duration::from_secs(3600));
    // During motion both side silhouettes can be present at once, so occupancy is unknown.
    let mut ambiguous = transition_pixels;
    for y in 870..1050usize {
        for x in 690..930usize {
            let at = (y * old.width as usize + x) * 4;
            ambiguous[at..at + 3].fill(40);
        }
    }
    let ambiguous = ImageView::new(
        old.width,
        old.height,
        old.width as usize * 4,
        PixelFormat::Rgba8,
        &ambiguous,
    )
    .unwrap();
    assert!(recognize::riven::comparison_occupancy(&ambiguous, Interface::Full).is_none());
    assert!(card_may_have_ink(&ambiguous));
    engine.empty_all = true;
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    assert!(
        cache
            .read(&ambiguous, &mut engine, Some(&export), None, || false)
            .unwrap()
            .is_none()
    );
    assert!(cache.deferred() && cache.comparison_locks[0].is_some());
    // A one-sided read must not consume a dormant lock when its card is obscured.
    engine.empty_all = false;
    engine.empty_widths = vec![450];
    cache.ambiguous_until = Some(Instant::now() + Duration::from_secs(3600));
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    assert!(
        cache
            .read(&transition, &mut engine, Some(&export), None, || false)
            .unwrap()
            .is_none()
    );
    assert!(cache.deferred());
    // Once the short grace expires the one-sided observation is published without
    // inventing Old values; the dormant lock can still be recovered by its own ink.
    engine.scripted = false;
    cache.ambiguous_until = Some(Instant::now());
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    let partial = cache
        .read(&transition, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    assert!(!partial.old_complete && partial.new_complete, "{partial:?}");
    assert!(cache.comparison_locks[0].is_some());
    let next = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/comparison2.png"
    ))
    .unwrap();
    let next_pixels = next.rgba().unwrap();
    let next_image = ImageView::new(
        next.width,
        next.height,
        next.width as usize * 4,
        PixelFormat::Rgba8,
        &next_pixels,
    )
    .unwrap();
    engine.empty_widths = vec![380];
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    let recovered = cache
        .read(&next_image, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    assert!(
        recovered.old_complete && recovered.new_complete,
        "{recovered:?}"
    );
    assert_eq!(recovered.old, first.old);
    let blank = vec![0; next_pixels.len()];
    let departed = ImageView::new(
        next.width,
        next.height,
        next.width as usize * 4,
        PixelFormat::Rgba8,
        &blank,
    )
    .unwrap();
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    engine.empty_all = true;
    assert!(
        cache
            .read(&departed, &mut engine, Some(&export), None, || false)
            .unwrap()
            .is_none()
    );
    assert!(!cache.deferred());
    assert!(cache.comparison_locks.iter().all(Option::is_none));
}
