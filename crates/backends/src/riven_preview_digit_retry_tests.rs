use super::*;
use riven::{Base, RivenClass, Unit};
use std::collections::BTreeMap;

#[test]
fn native_row_retry_corrects_and_rejects_conflicting_digits() {
    let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
        assert!(std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none());
        return;
    };
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(models)).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let decoded = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/dual-zoren-scrubbed.png"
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
    let riven_preview::Observation::Present { located, text } =
        riven_preview::read_unless(engine.as_mut(), frame, recognize::Interface::Full, || false)
            .unwrap()
    else {
        panic!("card missing")
    };
    let mut data = RivenExport::default();
    data.weapons.insert(
        "/Lotus/DualZoren".into(),
        riven::Weapon {
            name: "Dual Zoren".into(),
            category: "Melee".into(),
            attenuation: Some(0.5),
        },
    );
    let pct = |value| Base {
        value,
        unit: Unit::Percent,
        reverse: false,
    };
    data.classes.insert(
        RivenClass::Melee,
        BTreeMap::from([
            ("WeaponSlashDamageMod".into(), pct(0.0133333)),
            ("WeaponCritChanceMod".into(), pct(0.02)),
            ("WeaponCritDamageMod".into(), pct(0.01)),
            (
                "WeaponMeleeFactionDamageInfested".into(),
                Base {
                    value: 0.005,
                    unit: Unit::Multiplier,
                    reverse: false,
                },
            ),
        ]),
    );
    let text = super::super::retry::repair_unless(
        &frame,
        &located,
        text,
        engine.as_mut(),
        Some(&data),
        || false,
    )
    .unwrap();
    let index = text
        .lines
        .iter()
        .position(|line| {
            line.words
                .first()
                .is_some_and(|word| word.text == "+i01.1%")
        })
        .unwrap();
    let mut fresh = text.lines[index].clone();
    let rect = riven_preview::single_band_rect(&frame, &located, &fresh).unwrap();
    fresh.bbox = PixelRect {
        x: 0,
        y: 0,
        width: rect.width,
        height: rect.height,
    };
    for word in &mut fresh.words {
        word.bbox = PixelRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        word.confidence = 0.99;
    }
    fresh.confidence = 0.99;
    let response = |line| OcrOutput {
        lines: vec![line],
        elapsed: std::time::Duration::ZERO,
    };
    let side = riven_preview::SideLabels::default();
    let mut fake = recognize::FakeEngine::always(Ok(response(fresh.clone())));
    let repaired = repair_unless(
        &frame,
        &located,
        text.clone(),
        &mut fake,
        Some(&data),
        (&side, None),
        &|| false,
    )
    .unwrap();
    assert_eq!(repaired.lines[index].words[0].text, "+101.1%");
    assert_eq!(fake.requests().len(), 1);
    fresh.words[0].text = "+111.1%".into();
    let mut fake = recognize::FakeEngine::always(Ok(response(fresh)));
    let rejected = repair_unless(
        &frame,
        &located,
        text.clone(),
        &mut fake,
        Some(&data),
        (&side, None),
        &|| false,
    )
    .unwrap();
    assert_eq!(rejected, text);
    assert_eq!(fake.requests().len(), 1);
}
