use super::*;

#[test]
fn late_sheet_reprojects_settled_preview_without_ocr() {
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
    let Look::Present(Some(first)) = cache
        .read(
            &frame(&pixels),
            &mut engine,
            Some(&data),
            Some(&catalog),
            || false,
        )
        .unwrap()
    else {
        panic!("expected preview")
    };
    assert!(first.complete && first.verdict.is_none());
    let sheet = |negative: &str| {
        let csv = format!(
            "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nPhenmor,DMG CORRO MS,{negative},\n"
        );
        Arc::new(riven::Sheet::parse([(riven::SheetTab::Primary, csv.as_str())]).unwrap())
    };
    cache.set_sheet(Some(sheet("CC")));
    let Look::Present(Some(good)) = cache
        .read(
            &frame(&pixels),
            &mut engine,
            Some(&data),
            Some(&catalog),
            || false,
        )
        .unwrap()
    else {
        panic!("expected preview")
    };
    assert_eq!(good.verdict.as_deref(), Some("Excellent"));
    cache.set_sheet(Some(sheet("ZOOM")));
    let Look::Present(Some(changed)) = cache
        .read(
            &frame(&pixels),
            &mut engine,
            Some(&data),
            Some(&catalog),
            || false,
        )
        .unwrap()
    else {
        panic!("expected preview")
    };
    assert_eq!(changed.verdict.as_deref(), Some("Mixed"));
    cache.set_sheet(None);
    let Look::Present(Some(withdrawn)) = cache
        .read(
            &frame(&pixels),
            &mut engine,
            Some(&data),
            Some(&catalog),
            || false,
        )
        .unwrap()
    else {
        panic!("expected preview")
    };
    assert!(withdrawn.verdict.is_none());
    assert_eq!(withdrawn.stats, first.stats);
    assert_eq!(engine.requests().len(), 1);
}
