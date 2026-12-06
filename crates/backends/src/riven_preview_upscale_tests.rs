use super::*;

#[test]
fn scaled_multiplier_requires_preserved_digits_and_no_conflicting_native_evidence() {
    let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
        assert!(std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none());
        return;
    };
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(models)).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let decoded = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/ogris.png"
    ))
    .unwrap();
    let pixels = decoded.rgba().unwrap();
    let frame = ImageView::new(
        decoded.width,
        decoded.height,
        decoded.width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &pixels,
    )
    .unwrap();
    let riven_preview::Observation::Present { located, mut text } =
        riven_preview::read_unless(engine.as_mut(), frame, Interface::Full, || false).unwrap()
    else {
        panic!("missing Riven preview");
    };
    let index = text
        .lines
        .iter()
        .position(|line| line.words.first().is_some_and(|word| word.text == "xO.62"))
        .unwrap();
    // Use a non-zero glyph ambiguity so the test stays independent of xO normalization.
    text.lines[index].words[0].text = "xL.62".into();
    text.lines[index].words[0].confidence = 0.99;
    let original = text.lines[index].clone();
    let mut data = export();
    data.classes.get_mut(&RivenClass::Rifle).unwrap().insert(
        "WeaponFactionDamageGrineer".into(),
        Base {
            value: 0.005,
            unit: Unit::Multiplier,
            reverse: false,
        },
    );
    let mut scaled = original.clone();
    scaled.bbox.y = 0;
    for word in &mut scaled.words {
        word.bbox.y = 0;
    }
    scaled.words[0].text = "x0.62".into();
    scaled.confidence = 0.99;
    for word in &mut scaled.words {
        word.confidence = 0.99;
        word.bbox.x *= 2;
        word.bbox.y *= 2;
        word.bbox.width *= 2;
        word.bbox.height *= 2;
    }
    scaled.bbox.x *= 2;
    scaled.bbox.width *= 2;
    scaled.bbox.height *= 2;
    let output = |row: recognize::OcrLine| recognize::OcrOutput {
        lines: vec![row],
        elapsed: std::time::Duration::ZERO,
    };
    let script = recognize::FakeScript::new();
    script.push(Err(recognize::OcrError::Engine("native failed")));
    script.push(Ok(output(scaled.clone())));
    let mut fake = recognize::FakeEngine::with_script(script);
    let repaired = retry::repair_unless(
        &frame,
        &located,
        text.clone(),
        &mut fake,
        Some(&data),
        || false,
    )
    .unwrap();
    assert_eq!(repaired.lines[index].words[0].text, "x0.62");
    assert_eq!(repaired.lines[index].bbox, original.bbox);
    assert_eq!(repaired.lines[index].words[0].bbox, original.words[0].bbox);
    let requests = fake.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].width, requests[0].width * 2);
    assert_eq!(requests[1].height, requests[0].height * 2);
    assert_eq!(requests[1].format, recognize::PixelFormat::Rgb8);

    // A weak native alternative may be promoted only when the scaled reading agrees.
    let mut native = original.clone();
    native.bbox.y = 0;
    for word in &mut native.words {
        word.bbox.y = 0;
    }
    native.words[0].text = "x0.62".into();
    native.words[0].confidence = 0.80;
    let script = recognize::FakeScript::new();
    script.push(Ok(output(native.clone())));
    script.push(Ok(output(scaled.clone())));
    let mut fake = recognize::FakeEngine::with_script(script);
    let repaired = retry::repair_unless(
        &frame,
        &located,
        text.clone(),
        &mut fake,
        Some(&data),
        || false,
    )
    .unwrap();
    assert_eq!(repaired.lines[index].words[0].text, "x0.62");
    assert_eq!(fake.requests().len(), 2);

    native.words[0].text = "x0.61".into();
    let script = recognize::FakeScript::new();
    script.push(Ok(output(native)));
    script.push(Ok(output(scaled.clone())));
    let mut fake = recognize::FakeEngine::with_script(script);
    let rejected = retry::repair_unless(
        &frame,
        &located,
        text.clone(),
        &mut fake,
        Some(&data),
        || false,
    )
    .unwrap();
    assert_eq!(rejected.lines[index], original);
    assert_eq!(fake.requests().len(), 2);

    scaled.words[0].text = "x0.63".into();
    let script = recognize::FakeScript::new();
    script.push(Err(recognize::OcrError::Engine("native failed")));
    script.push(Ok(output(scaled)));
    let mut fake = recognize::FakeEngine::with_script(script);
    let rejected = retry::repair_unless(
        &frame,
        &located,
        text.clone(),
        &mut fake,
        Some(&data),
        || false,
    )
    .unwrap();
    assert_eq!(rejected.lines[index], original);
    assert_eq!(fake.requests().len(), 2);

    let mut conflicting = original.clone();
    conflicting.bbox.y = 0;
    for word in &mut conflicting.words {
        word.bbox.y = 0;
    }
    conflicting.words[0].text = "x0.63".into();
    let mut fake = recognize::FakeEngine::always(Ok(output(conflicting)));
    let rejected =
        retry::repair_unless(&frame, &located, text, &mut fake, Some(&data), || false).unwrap();
    assert_eq!(rejected.lines[index], original);
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn scaled_weak_row_keeps_signed_value_and_original_geometry() {
    let mut pixels = card();
    rectangle(&mut pixels, 1145, 846, 180, 12, [190, 100, 210]);
    let frame = frame(&pixels);
    let located = riven_preview::locate(&frame, Interface::Full).unwrap();
    let mut text = output(&[
        "Paris Name",
        "+1% Status Chance",
        "+2% Critical Chance",
        "+3% Multishot",
        "-6%Z0om",
    ]);
    text.lines[4].confidence = 0.86;
    text.lines[4].words[0].confidence = 0.86;
    let original = text.lines[4].clone();
    let mut data = export();
    data.classes.get_mut(&RivenClass::Rifle).unwrap().insert(
        "WeaponZoomFovMod".into(),
        Base {
            value: 0.01,
            unit: Unit::Percent,
            reverse: false,
        },
    );
    let response = |value: &str| {
        let mut row = output(&[value]);
        row.lines[0].bbox.y = 0;
        row.lines[0].bbox.x *= 2;
        row.lines[0].bbox.width *= 2;
        row.lines[0].bbox.height *= 2;
        for word in &mut row.lines[0].words {
            word.bbox.y = 0;
            word.bbox.x *= 2;
            word.bbox.width *= 2;
            word.bbox.height *= 2;
        }
        row
    };
    for (value, accepted) in [("-6% Zoom", true), ("-7% Zoom", false)] {
        let script = recognize::FakeScript::new();
        script.push(Err(recognize::OcrError::Engine("native failed")));
        script.push(Ok(response(value)));
        let mut engine = recognize::FakeEngine::with_script(script);
        let repaired = retry::repair_unless(
            &frame,
            &located,
            text.clone(),
            &mut engine,
            Some(&data),
            || false,
        )
        .unwrap();
        assert_eq!(engine.requests().len(), 2);
        if accepted {
            assert_eq!(repaired.lines[4].words[0].text, "-6% Zoom");
            assert_eq!(repaired.lines[4].bbox, original.bbox);
            assert_eq!(repaired.lines[4].words[0].bbox, original.words[0].bbox);
            assert_eq!(&repaired.lines[..4], &text.lines[..4]);
        } else {
            assert_eq!(repaired.lines[4], original);
        }
    }
}
