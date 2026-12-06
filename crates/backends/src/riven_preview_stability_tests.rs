use super::*;

#[test]
fn complete_preview_debounces_one_mask_change_but_bounds_consecutive_mismatches() {
    let pixels = card();
    let mut first_noise = pixels.clone();
    rectangle(&mut first_noise, 1180, 785, 12, 8, [200, 150, 240]);
    let mut second_noise = pixels.clone();
    rectangle(&mut second_noise, 1200, 785, 12, 8, [200, 150, 240]);
    let original = [
        "Paris Name",
        "+1% Status Chance",
        "+2% Critical Chance",
        "-3% Multishot",
    ];
    let changed = [
        "Paris Name",
        "+1% Status Chance",
        "+3% Critical Chance",
        "-3% Multishot",
    ];
    let script = recognize::FakeScript::new();
    script.push(Ok(output(&original)));
    script.push(Ok(output(&original)));
    script.push(Ok(output(&changed)));
    let mut engine = recognize::FakeEngine::with_script(script);
    let mut cache = Cache::default();
    let data = export();
    let Look::Present(Some(before)) = cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing preview")
    };
    assert!(before.complete);
    assert!(!cache.changed(&frame(&first_noise)));
    assert!(
        matches!(cache.read(&frame(&first_noise), &mut engine, Some(&data), None, || false).unwrap(), Look::Present(Some(view)) if view == before)
    );
    assert!(!cache.changed(&frame(&pixels)));
    assert!(
        matches!(cache.read(&frame(&pixels), &mut engine, Some(&data), None, || false).unwrap(), Look::Present(Some(view)) if view == before)
    );
    assert!(!cache.changed(&frame(&first_noise)));
    assert!(
        matches!(cache.read(&frame(&first_noise), &mut engine, Some(&data), None, || false).unwrap(), Look::Present(Some(view)) if view == before)
    );
    assert!(
        cache.changed(&frame(&second_noise)),
        "successive different noise must still force OCR"
    );
    assert!(
        matches!(cache.read(&frame(&second_noise), &mut engine, Some(&data), None, || false).unwrap(), Look::Present(Some(view)) if view == before)
    );
    assert_eq!(engine.requests().len(), 2);
    assert!(!cache.changed(&frame(&first_noise)));
    assert!(
        matches!(cache.read(&frame(&first_noise), &mut engine, Some(&data), None, || false).unwrap(), Look::Present(Some(view)) if view == before)
    );
    assert!(cache.changed(&frame(&first_noise)));
    let Look::Present(Some(after)) = cache
        .read(&frame(&first_noise), &mut engine, Some(&data), None, || {
            false
        })
        .unwrap()
    else {
        panic!("missing replacement")
    };
    assert!(after.complete);
    assert_eq!(after.stats[1].text, "+3% Critical Chance");
    assert_ne!(after, before);
    let absent = vec![20; pixels.len()];
    assert!(
        cache.changed(&frame(&absent)),
        "dismissal has no grace period"
    );
    assert!(matches!(
        cache
            .read(&frame(&absent), &mut engine, Some(&data), None, || false)
            .unwrap(),
        Look::Absent
    ));
}

#[test]
fn tall_preview_anchors_identity_at_verified_title_and_detects_text_replacement() {
    let mut pixels = card();
    rectangle(&mut pixels, 1135, 680, 290, 195, [20, 20, 20]);
    let starts = [636, 674, 702, 732, 753, 778, 804, 829];
    for y in starts {
        rectangle(&mut pixels, 1160, y, 170, 12, [190, 100, 210]);
    }
    let mut rows = output(&[
        "Paris Pari-",
        "toxitin",
        "+1% Status",
        "Chance",
        "+2% Critical",
        "Chance",
        "+3% Multishot",
        "-4% Toxin",
    ]);
    for (line, y) in rows.lines.iter_mut().zip(starts) {
        line.bbox.y = (y - 600) / 2 - 1;
        line.words[0].bbox = line.bbox;
    }
    let mut engine = recognize::FakeEngine::always(Ok(rows.clone()));
    let mut cache = Cache::default();
    let data = export();
    let Look::Present(Some(before)) = cache
        .read(&frame(&pixels), &mut engine, Some(&data), None, || false)
        .unwrap()
    else {
        panic!("missing tall preview")
    };
    assert!(before.complete, "{before:?}");
    assert!(cache.title_offset.is_some());
    let original_requests = engine.requests().len();
    let mut artwork = pixels.clone();
    rectangle(&mut artwork, 1160, 604, 50, 12, [190, 100, 210]);
    let unanchored = riven_preview::locate(&frame(&pixels), Interface::Full).unwrap();
    let art_location = riven_preview::locate(&frame(&artwork), Interface::Full).unwrap();
    assert!(!unanchored.fingerprint.same_text(&art_location.fingerprint));
    for _ in 0..3 {
        assert!(!cache.changed(&frame(&artwork)));
        assert!(matches!(
            cache.read(&frame(&artwork), &mut engine, Some(&data), None, || false).unwrap(),
            Look::Present(Some(view)) if view == before
        ));
    }
    assert_eq!(engine.requests().len(), original_requests);
    let mut bright_artwork = pixels.clone();
    rectangle(&mut bright_artwork, 1135, 600, 290, 26, [240, 240, 240]);
    assert_ne!(
        riven_preview::locate(&frame(&bright_artwork), Interface::Full)
            .unwrap()
            .regions
            .text,
        unanchored.regions.text,
        "the adaptive crop becomes short"
    );
    for _ in 0..3 {
        assert!(!cache.changed(&frame(&bright_artwork)));
        assert!(matches!(
            cache.read(&frame(&bright_artwork), &mut engine, Some(&data), None, || false).unwrap(),
            Look::Present(Some(view)) if view == before
        ));
    }
    assert_eq!(engine.requests().len(), original_requests);
    let mut changed_with_bright_artwork = bright_artwork.clone();
    rectangle(
        &mut changed_with_bright_artwork,
        1160,
        636,
        30,
        12,
        [20, 20, 20],
    );
    assert!(!cache.changed(&frame(&changed_with_bright_artwork)));
    assert!(cache.changed(&frame(&changed_with_bright_artwork)));
    assert!(!cache.changed(&frame(&pixels)));
    for y in [636, 804] {
        let mut edited = pixels.clone();
        rectangle(&mut edited, 1160, y, 30, 12, [20, 20, 20]);
        assert!(!cache.changed(&frame(&edited)));
        assert!(
            cache.changed(&frame(&edited)),
            "title/body edit must invalidate"
        );
        assert!(!cache.changed(&frame(&pixels)));
    }
    assert!(!cache.changed(&frame(&card())));
    assert!(
        cache.changed(&frame(&card())),
        "short replacement must invalidate"
    );
    assert!(cache.changed(&frame(&vec![20; pixels.len()])));

    let mut partial = Cache::default();
    let mut partial_engine = recognize::FakeEngine::always(Ok(rows));
    assert!(matches!(
        partial.read(&frame(&pixels), &mut partial_engine, None, None, || false).unwrap(),
        Look::Present(Some(view)) if !view.complete
    ));
    assert!(partial.title_offset.is_some());
    assert!(
        partial.changed(&frame(&artwork)),
        "unverified title cannot mask artwork"
    );
    assert!(!partial.changed(&frame(&pixels)));
    partial.sheet_dirty = true;
    partial.refresh_evidence(Some(&data), None);
    assert!(partial.best.as_ref().is_some_and(|view| view.complete));
    assert!(
        !partial.changed(&frame(&artwork)),
        "late promotion must use the retained anchor"
    );
}
