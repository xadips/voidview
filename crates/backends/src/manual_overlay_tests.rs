use super::*;
use recognize::engine::{OcrLine, OcrOutput, OcrWord};
use recognize::fake::{FakeEngine, FakeScript};
use recognize::image::PixelRect;

#[test]
fn equally_complete_conflicting_reread_never_replaces_known_values() {
    let old = overlay::RivenStatView {
        text: "+9.2s Combo Duration".into(),
        grade: None,
        ..Default::default()
    };
    let better = RivenView {
        single: true,
        old: vec![old],
        new: vec![],
        old_complete: false,
        new_complete: false,
        ..Default::default()
    };
    let mut conflicting = better.clone();
    conflicting.old[0].text = "+9.3s Combo Duration".into();
    assert!(!slot_improves(
        &conflicting.old,
        conflicting.old_complete,
        &better.old,
        better.old_complete
    ));
    conflicting.old_complete = true;
    assert!(!slot_improves(
        &conflicting.old,
        conflicting.old_complete,
        &better.old,
        better.old_complete
    ));
    conflicting.old[0].text = better.old[0].text.clone();
    assert!(slot_improves(
        &conflicting.old,
        conflicting.old_complete,
        &better.old,
        better.old_complete
    ));
    conflicting.old.clear();
    assert!(!slot_improves(
        &conflicting.old,
        conflicting.old_complete,
        &better.old,
        better.old_complete
    ));
}

#[test]
fn a_partial_stat_may_gain_a_wrapped_continuation_without_changing_its_value() {
    let stat = |text: &str| overlay::RivenStatView {
        text: text.into(),
        grade: None,
        ..Default::default()
    };
    let partial = vec![stat("-96.6% Chance to Gain")];
    let complete = vec![stat("-96.6% Chance to Gain Combo Count")];
    let changed = vec![stat("-96.5% Chance to Gain Combo Count")];
    assert!(slot_improves(&complete, true, &partial, false));
    assert!(!slot_improves(&changed, true, &partial, false));
    assert!(!slot_improves(&complete, true, &partial, true));
}

#[test]
fn improving_one_roll_keeps_the_other_rolls_verified_values() {
    let old = "Ether Daggers\n+9.2s Combo Duration";
    let new = "Ether Daggers\n+135.8% Heat\nx1.7 Damage to Grineer";
    let original = recognize::riven::Comparison {
        old: old.into(),
        new: new.into(),
        rank: Some(8),
        old_complete: true,
        new_complete: false,
    };
    let candidate = recognize::riven::Comparison {
        old: old.replace("9.2", "9.3"),
        new: new.into(),
        rank: Some(8),
        old_complete: true,
        new_complete: true,
    };
    let mut best_screen = recognize::riven::Screen::Comparison(original.clone());
    let best = view(&original, None, None);
    let improved = view(&candidate, None, None);
    assert!(merge_better_screen(
        &mut best_screen,
        &best,
        &recognize::riven::Screen::Comparison(candidate),
        &improved
    ));
    let recognize::riven::Screen::Comparison(result) = best_screen else {
        panic!("comparison expected")
    };
    assert_eq!(result.old, old);
    assert!(result.new_complete);
}

pub(super) fn fixture_block(text: &str) -> OcrOutput {
    let lines = text
        .lines()
        .enumerate()
        .map(|(i, text)| {
            let bbox = PixelRect {
                x: 50,
                y: 20 + i as u32 * 30,
                width: 200,
                height: 20,
            };
            OcrLine {
                words: vec![OcrWord {
                    text: text.into(),
                    confidence: 0.99,
                    bbox,
                    symbols: vec![],
                }],
                bbox,
                confidence: 0.99,
            }
        })
        .collect();
    OcrOutput {
        lines,
        elapsed: Duration::ZERO,
    }
}

#[test]
fn focus_continuity_requires_distinct_titles_and_multiple_matching_values() {
    let old = "Efv-5 Jupiter Scides\n+109.2% Status Duration\n+144.7% Slash";
    let new = "Efv-5 Jupiter Satido\n+122.2% Cold\n+135.4% Multishot\n-70.1% Critical Damage";
    let pair = |old: &str, new: &str, rank| {
        recognize::riven::Screen::Comparison(recognize::riven::Comparison {
            old: old.into(),
            new: new.into(),
            rank,
            old_complete: false,
            new_complete: false,
        })
    };
    let initial = pair(old, new, Some(8));
    let focus = pair(
        "Efv-5 Jupiter Scides\n+109.2% Status Duration",
        "Efv-5 Jupiter Satido\n+122.2%*Cold\n+135.4% Multishot",
        Some(8),
    );
    assert!(same_comparison(&initial, &focus));
    assert!(!same_comparison(&initial, &pair(old, new, None)));
    assert!(!same_comparison(
        &initial,
        &pair(old, &new.replace("135.4", "135.5"), Some(8))
    ));
    assert!(!same_comparison(
        &initial,
        &pair(old, &new.replace("Satido", "Different"), Some(8))
    ));
    assert!(!same_comparison(
        &initial,
        &pair(old, "Efv-5 Jupiter Satido\n+135.4% Multishot", Some(8))
    ));
    assert!(!same_comparison(
        &initial,
        &pair("Efv-5 Jupiter Scides\n+1% Heat", new, Some(8))
    ));
    assert!(!same_comparison(&initial, &pair(old, old, Some(8))));
}

#[test]
fn inner_card_fingerprint_ignores_outer_pixels_but_checks_text_rank_and_occupancy() {
    let decoded = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/comparison2.png"
    ))
    .unwrap();
    let mut pixels = decoded.rgba().unwrap();
    let fingerprint = |pixels: &[u8]| {
        let image = ImageView::new(
            decoded.width,
            decoded.height,
            decoded.width as usize * 4,
            PixelFormat::Rgba8,
            pixels,
        )
        .unwrap();
        card_fingerprint(&image, [true, true, false])
    };
    let original = fingerprint(&pixels).unwrap();
    let at = |x: usize, y: usize| (y * decoded.width as usize + x) * 4;
    for (x, y) in [(622, 950), (1052, 950), (1060, 830)] {
        pixels[at(x, y)] ^= 0xff;
    }
    assert!(fingerprint(&pixels) == Some(original.clone()));
    pixels[at(665, 865)] ^= 0xff; // The first glyph of the left title.
    assert!(fingerprint(&pixels) != Some(original.clone()));
    pixels[at(665, 865)] ^= 0xff;
    pixels[at(1100, 950)] ^= 0xff; // The focused card's stat area.
    assert!(fingerprint(&pixels) != Some(original.clone()));
    pixels[at(1100, 950)] ^= 0xff;
    pixels[at(1210, 1184)] ^= 0xff;
    assert!(fingerprint(&pixels) != Some(original.clone()));
    pixels[at(1210, 1184)] ^= 0xff;
    for y in 870..1050 {
        for x in 1650..1890 {
            pixels[at(x, y)..at(x, y) + 3].fill(0);
        }
    }
    let uncertain = fingerprint(&pixels).unwrap();
    assert!(
        uncertain != original,
        "a new side must invalidate the known-empty state"
    );
    pixels[at(1700, 900)] ^= 0xff;
    assert!(
        fingerprint(&pixels) != Some(uncertain),
        "new content invalidates an uncertain side"
    );
}

#[test]
fn stationary_uncertain_side_is_cached_and_new_side_content_invalidates_it() {
    let decoded = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/comparison.png"
    ))
    .unwrap();
    let mut pixels = decoded.rgba().unwrap();
    let at = |x: usize, y: usize| (y * decoded.width as usize + x) * 4;
    for y in 870..1050 {
        for x in 690..930 {
            pixels[at(x, y)..at(x, y) + 3].fill(0);
        }
    }
    let script = FakeScript::new();
    for _ in 0..3 {
        for text in [
            "",
            "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage\n+9.2s Combo Duration\n-96.6% Chance to Gain Combo Count",
            "Ether Daggers Argi\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested",
        ] {
            script.push(Ok(fixture_block(text)));
        }
    }
    let mut engine = FakeEngine::with_script(script.clone());
    let mut cache = RivenCache::default();
    for _ in 0..10 {
        if let Some(cached) = &mut cache.current {
            cached.next_attempt = Instant::now();
        }
        let image = ImageView::new(
            decoded.width,
            decoded.height,
            decoded.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        assert!(
            cache
                .read(&image, &mut engine, None, None, || false)
                .unwrap()
                .is_some()
        );
        assert!(
            cache.current.is_some(),
            "a stationary uncertain side still permits an exact cache"
        );
    }
    let requests = script.requests().len();
    assert!(requests <= 9, "stable frames must not restart OCR retries");
    pixels[at(700, 900)] = 200;
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    for _ in 0..3 {
        script.push(Ok(fixture_block("")));
    }
    let changed = ImageView::new(
        decoded.width,
        decoded.height,
        decoded.width as usize * 4,
        PixelFormat::Rgba8,
        &pixels,
    )
    .unwrap();
    assert!(
        cache
            .read(&changed, &mut engine, None, None, || false)
            .unwrap()
            .is_none()
    );
    assert!(script.requests().len() > requests);
}

#[test]
fn unrecognized_retries_do_not_move_the_automatic_anchor() {
    let decoded = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/comparison.png"
    ))
    .unwrap();
    let mut pixels = decoded.rgba().unwrap();
    let at = |x: usize, y: usize| (y * decoded.width as usize + x) * 4;
    for x in [1050, 1052, 1054, 1056] {
        pixels[at(x, 845)..at(x, 845) + 3].fill(100);
    }
    fn image(pixels: &[u8], width: u32, height: u32) -> ImageView<'_> {
        ImageView::new(
            width,
            height,
            width as usize * 4,
            PixelFormat::Rgba8,
            pixels,
        )
        .unwrap()
    }
    let screen = recognize::riven::Screen::Comparison(recognize::riven::Comparison {
        old: "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage".into(),
        new: "Ether Daggers Argi\n+135.8% Heat\nx1.7 Damage to Grineer".into(),
        rank: Some(8),
        old_complete: true,
        new_complete: false,
    });
    let export = super::super::tests::export();
    let (mut best, identity) = riven_view(&screen, Some(&export), None);
    apply_rank_badges(&mut best, &screen, [false, true, true], None);
    let mut cache = RivenCache {
        current: Some(RivenRead {
            fingerprint: card_fingerprint(
                &image(&pixels, decoded.width, decoded.height),
                [false, true, true],
            )
            .unwrap(),
            occupied: [false, true, true],
            best: best.clone(),
            screen,
            identity,
            catalog: None,
            attempts: 1,
            next_attempt: Instant::now(),
        }),
        ..RivenCache::default()
    };
    let mut anchor =
        Some(super::super::fingerprint(&image(&pixels, decoded.width, decoded.height)).unwrap());
    let script = FakeScript::new();
    for _ in 0..9 {
        script.push(Ok(fixture_block("")));
    }
    let mut engine = FakeEngine::with_script(script);
    for value in [103, 106, 109, 112, 115] {
        for x in [1050, 1052, 1054, 1056] {
            pixels[at(x, 845)..at(x, 845) + 3].fill(value);
        }
        cache.current.as_mut().unwrap().next_attempt = Instant::now();
        let frame = image(&pixels, decoded.width, decoded.height);
        assert_eq!(
            cache
                .read(&frame, &mut engine, Some(&export), None, || false)
                .unwrap(),
            Some(best.clone())
        );
        assert!(!cache.anchor_validated());
        super::super::remember_validated_picture(
            &mut anchor,
            super::super::fingerprint(&frame).unwrap(),
            cache.anchor_validated(),
        );
    }
    assert!(!super::super::same_picture(
        anchor.as_ref().unwrap(),
        &super::super::fingerprint(&image(&pixels, decoded.width, decoded.height)).unwrap()
    ));
    assert_eq!(
        engine.requests().len(),
        3,
        "ambient motion must not renew the retry budget"
    );
    pixels[at(1100, 950)] ^= 0xff;
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    let partial = cache
        .read(
            &image(&pixels, decoded.width, decoded.height),
            &mut engine,
            Some(&export),
            None,
            || false,
        )
        .unwrap()
        .unwrap();
    assert_eq!(partial.old, best.old);
    assert!(!partial.new_complete);
    assert!(!cache.anchor_validated());
    assert!(cache.current.is_some());
    pixels[at(1750, 1000)] ^= 0xff;
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    assert!(
        cache
            .read(
                &image(&pixels, decoded.width, decoded.height),
                &mut engine,
                Some(&export),
                None,
                || false
            )
            .unwrap()
            .is_some()
    );
    assert_eq!(cache.current.as_ref().unwrap().attempts, 1);
}

#[test]
fn animated_non_card_frames_do_not_exhaust_a_later_comparison() {
    let decoded = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/comparison.png"
    ))
    .unwrap();
    let mut pixels = decoded.rgba().unwrap();
    let script = FakeScript::new();
    for _ in 0..13 * 2 {
        script.push(Ok(fixture_block("")));
    }
    script.push(Ok(fixture_block(
        "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage",
    )));
    script.push(Ok(fixture_block(
        "Ether Daggers Argi\n+135.8% Heat\nx1.7 Damage to Grineer",
    )));
    let mut engine = FakeEngine::with_script(script.clone());
    let mut cache = RivenCache::default();
    for step in 0..13 {
        pixels[0] = step;
        let image = ImageView::new(
            decoded.width,
            decoded.height,
            decoded.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        assert!(
            cache
                .read(&image, &mut engine, None, None, || false)
                .unwrap()
                .is_none()
        );
    }
    pixels[0] = 40;
    let image = ImageView::new(
        decoded.width,
        decoded.height,
        decoded.width as usize * 4,
        PixelFormat::Rgba8,
        &pixels,
    )
    .unwrap();
    assert!(
        cache
            .read(&image, &mut engine, None, None, || false)
            .unwrap()
            .is_some()
    );
    assert_eq!(script.requests().len(), 28);
}

#[test]
fn verified_focus_swap_keeps_the_stronger_old_roll() {
    struct FocusEngine {
        metadata: FakeEngine,
        old: String,
        new: String,
        old_focused: bool,
        calls: usize,
    }
    impl recognize::OcrEngine for FocusEngine {
        fn info(&self) -> &recognize::EngineInfo {
            self.metadata.info()
        }
        fn recognize(
            &mut self,
            request: &recognize::OcrRequest<'_>,
        ) -> Result<OcrOutput, recognize::OcrError> {
            self.calls += 1;
            let text = match (
                request.layout,
                request.image.width(),
                request.image.height(),
            ) {
                (recognize::Layout::Block, 380, 275) => &self.old,
                (recognize::Layout::Block, 420, 275) => &self.new,
                (recognize::Layout::Block, 450, 275) if self.old_focused => &self.old,
                (recognize::Layout::Block, 450, 275) => &self.new,
                _ => return Ok(fixture_block("")),
            };
            Ok(fixture_block(text))
        }
    }
    let old_frame = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/comparison2.png"
    ))
    .unwrap();
    let old_pixels = old_frame.rgba().unwrap();
    let old_image = ImageView::new(
        old_frame.width,
        old_frame.height,
        old_frame.width as usize * 4,
        PixelFormat::Rgba8,
        &old_pixels,
    )
    .unwrap();
    let new_frame = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/comparison.png"
    ))
    .unwrap();
    let new_pixels = new_frame.rgba().unwrap();
    let new_image = ImageView::new(
        new_frame.width,
        new_frame.height,
        new_frame.width as usize * 4,
        PixelFormat::Rgba8,
        &new_pixels,
    )
    .unwrap();
    let old = "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage\n+9.2s Combo Duration\n-96.6% Chance to Gain Combo Count";
    let new = "Ether Daggers Argi\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested";
    let screen = recognize::riven::Screen::Comparison(recognize::riven::Comparison {
        old: old.into(),
        new: new.into(),
        rank: Some(8),
        old_complete: true,
        new_complete: true,
    });
    let export = super::super::tests::export();
    let (mut best, identity) = riven_view(&screen, Some(&export), None);
    apply_rank_badges(&mut best, &screen, [true, true, false], None);
    assert_eq!(best.old_details.rank, None);
    assert_eq!(best.new_details.rank, Some(8));
    let mut cache = RivenCache {
        current: Some(RivenRead {
            fingerprint: card_fingerprint(&old_image, [true, true, false]).unwrap(),
            occupied: [true, true, false],
            best: best.clone(),
            screen,
            identity,
            catalog: None,
            attempts: 1,
            next_attempt: Instant::now(),
        }),
        negative_hash: None,
        ..RivenCache::default()
    };
    let mut engine = FocusEngine {
        metadata: FakeEngine::new(),
        old: "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage".into(),
        new: new.into(),
        old_focused: true,
        calls: 0,
    };
    let result = cache
        .read(&new_image, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    assert_eq!(
        result.old.iter().map(|stat| &stat.text).collect::<Vec<_>>(),
        best.old.iter().map(|stat| &stat.text).collect::<Vec<_>>()
    );
    assert_eq!(
        result.new.iter().map(|stat| &stat.text).collect::<Vec<_>>(),
        best.new.iter().map(|stat| &stat.text).collect::<Vec<_>>()
    );
    assert_eq!(result.old_details.rank, Some(8));
    assert_eq!(result.new_details.rank, Some(8));
    let best = result;
    assert!(best.old_complete);
    let requests = engine.calls;
    assert_eq!(
        cache
            .read(&new_image, &mut engine, Some(&export), None, || false)
            .unwrap(),
        Some(best.clone()),
        "an unchanged card must not trigger OCR"
    );
    assert_eq!(engine.calls, requests);
    assert_eq!(
        cache.current.as_ref().unwrap().occupied,
        [false, true, true]
    );
    for index in 0..10 {
        cache.current.as_mut().unwrap().next_attempt = Instant::now();
        let old_focused = index % 2 == 0;
        engine.old = old.into();
        engine.new = new.into();
        engine.old_focused = !old_focused;
        let image = if old_focused { &old_image } else { &new_image };
        let result = cache
            .read(image, &mut engine, Some(&export), None, || false)
            .unwrap()
            .unwrap();
        assert_eq!(
            result.old.iter().map(|stat| &stat.text).collect::<Vec<_>>(),
            best.old.iter().map(|stat| &stat.text).collect::<Vec<_>>()
        );
        assert_eq!(
            result.new.iter().map(|stat| &stat.text).collect::<Vec<_>>(),
            best.new.iter().map(|stat| &stat.text).collect::<Vec<_>>()
        );
    }
    let mut presence = ManualPresence::default();
    assert_eq!(
        presence.observe(&Ok(Some(Read::Riven(best.clone())))),
        ManualEvidence::NoValidatedLoss
    );
    let requests = engine.calls;
    let focused = cache
        .read(&old_image, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    assert_eq!(focused.old, best.old);
    assert_eq!(focused.new, best.new);
    assert!(!cache.deferred());
    assert_eq!(engine.calls, requests);
    let returned = cache
        .read(&new_image, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    assert_eq!(returned.old, best.old);
    assert_eq!(returned.new, best.new);
    assert!(!cache.deferred());
    assert_eq!(engine.calls, requests);
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    engine.old_focused = true;
    engine.new = "Ether Daggers Nova\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71".into();
    let mut replacement_pixels = new_pixels.clone();
    for y in 915..935usize {
        for x in 1690..1710usize {
            let offset = (y * new_frame.width as usize + x) * 4;
            replacement_pixels[offset..offset + 3].fill(0);
        }
    }
    let replacement_image = ImageView::new(
        new_frame.width,
        new_frame.height,
        new_frame.width as usize * 4,
        PixelFormat::Rgba8,
        &replacement_pixels,
    )
    .unwrap();
    let replacement = cache
        .read(&replacement_image, &mut engine, Some(&export), None, || {
            false
        })
        .unwrap()
        .unwrap();
    assert!(!replacement.new_complete);
    assert_eq!(cache.current.as_ref().unwrap().attempts, 1);
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    engine.new =
        "Ether Daggers Nova\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested".into();
    let retried = cache
        .read(&replacement_image, &mut engine, Some(&export), None, || {
            false
        })
        .unwrap()
        .unwrap();
    assert_eq!(retried.new.len(), replacement.new.len() + 1);
    assert_eq!(cache.current.as_ref().unwrap().attempts, 2);
    let restored = cache
        .read(&old_image, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    assert_eq!(restored.old, best.old);
    assert_eq!(restored.new, best.new);
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    engine.old_focused = false;
    engine.old.clear();
    engine.new.clear();
    let departed = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/mods.png"
    ))
    .unwrap();
    let departed_pixels = departed.rgba().unwrap();
    let departed_image = ImageView::new(
        departed.width,
        departed.height,
        departed.width as usize * 4,
        PixelFormat::Rgba8,
        &departed_pixels,
    )
    .unwrap();
    assert!(
        cache
            .read(&departed_image, &mut engine, Some(&export), None, || false)
            .unwrap()
            .is_none()
    );
    assert!(
        cache.current.is_none(),
        "a confirmed departure withdraws the cached pair"
    );
    let departure = with_pending_riven(Ok(None), cache.deferred());
    assert_eq!(presence.observe(&departure), ManualEvidence::ValidatedLoss);
}

include!("manual_overlay_refresh_tests.rs");
