use super::*;
use std::sync::mpsc;

fn rectangle(pixels: &mut [u8], x: u32, y: u32, width: u32, height: u32, rgb: [u8; 3]) {
    for y in y / 2..(y + height) / 2 {
        for x in x / 2..(x + width) / 2 {
            let at = ((y * 1280 + x) * 3) as usize;
            pixels[at..at + 3].copy_from_slice(&rgb);
        }
    }
}

fn card() -> Vec<u8> {
    let mut pixels = vec![20; 1280 * 720 * 3];
    rectangle(&mut pixels, 1263, 511, 34, 6, [245, 240, 250]);
    rectangle(&mut pixels, 1268, 520, 25, 6, [245, 240, 250]);
    rectangle(&mut pixels, 1276, 534, 9, 6, [245, 240, 250]);
    rectangle(&mut pixels, 1122, 725, 6, 10, [220, 210, 235]);
    rectangle(&mut pixels, 1432, 725, 6, 10, [220, 210, 235]);
    for i in 0..8 {
        rectangle(&mut pixels, 1218 + i * 17, 950, 5, 5, [145, 205, 240]);
    }
    for i in 0..4 {
        rectangle(&mut pixels, 1145, 734 + i * 28, 180, 12, [190, 100, 210]);
    }
    pixels
}

fn output(critical: &str) -> recognize::OcrOutput {
    recognize::OcrOutput {
        lines: ["Paris Name", "+1% Status Chance", critical, "-3% Multishot"]
            .into_iter()
            .enumerate()
            .map(|(i, text)| {
                let bbox = recognize::PixelRect {
                    x: 2,
                    y: (25 + i * 14) as u32,
                    width: 100,
                    height: 10,
                };
                recognize::OcrLine {
                    words: vec![recognize::OcrWord {
                        text: text.into(),
                        confidence: 0.98,
                        bbox,
                        symbols: vec![],
                    }],
                    confidence: 0.98,
                    bbox,
                }
            })
            .collect(),
        elapsed: Duration::ZERO,
    }
}

struct DisableDuringRead {
    fake: recognize::FakeEngine,
    runtime: runtime::Runtime,
    feed: OverlayFeed,
}

impl recognize::OcrEngine for DisableDuringRead {
    fn info(&self) -> &recognize::EngineInfo {
        self.fake.info()
    }
    fn recognize(
        &mut self,
        _: &recognize::OcrRequest<'_>,
    ) -> Result<recognize::OcrOutput, recognize::OcrError> {
        self.runtime
            .dispatch(runtime::access::AccessIntent::SetRivenOverlay(false));
        let until = Instant::now() + Duration::from_secs(5);
        while self.feed.snapshot().slices.setup.preferences.riven_overlay {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(output("+3% Critical Chance"))
    }
}

#[test]
fn same_card_reocr_does_not_publish_withdrawal_but_changed_or_unreadable_does() {
    let (runtime, feed) = tests::fixture();
    runtime.dispatch(runtime::access::AccessIntent::SetRelicOverlay(false));
    let until = Instant::now() + Duration::from_secs(5);
    while feed.snapshot().slices.setup.preferences.relic_overlay {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    runtime.dispatch(runtime::OverlayIntent::ScanScreen);
    while feed.snapshot().slices.overlay_scan.requested_at.is_none() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    let temp = tempfile::tempdir().unwrap();
    let cfg = temp.path().join("EE.cfg");
    std::fs::write(&cfg, "Unrelated=1\n").unwrap();
    let screen = crate::screen::Screen::new(
        Box::new(capture::fake::FakeBackend::new()),
        Box::new(capture::fake::FakeWindowSource::new()),
    )
    .with_ee_cfg(move || Some(cfg.clone()));
    let config = Config {
        screen: Arc::new(screen),
        models: recognize::choice::Locations::with_models(temp.path()),
        export: crate::rivens::LiveRivenData::offline(temp.path()),
        lifetime: Duration::from_secs(45),
    };
    let base = riven::Base {
        value: 1.0,
        unit: riven::Unit::Percent,
        reverse: false,
    };
    let data = riven::RivenExport {
        affixes: Default::default(),
        weapons: Default::default(),
        classes: [(
            riven::RivenClass::Rifle,
            [
                ("WeaponStunChanceMod".into(), base),
                ("WeaponCritChanceMod".into(), base),
                ("WeaponFireIterationsMod".into(), base),
            ]
            .into_iter()
            .collect(),
        )]
        .into_iter()
        .collect(),
    };
    let (send, receive) = mpsc::channel();
    let run = CaptureRun {
        outer: CancelToken::new(),
        worker_cancel: CancelToken::new(),
        allowed: Arc::new(AtomicBool::new(true)),
        send,
        deadline: CaptureDeadline::new(Instant::now() + LIFETIME),
        manual_request: Some(0),
        snapshot: None,
        chat: None,
    };
    let script = recognize::FakeScript::new();
    script.push(Ok(output("+2% Critical Chance")));
    script.push(Ok(output("+2% Critical Chance")));
    script.push(Ok(output("+3% Critical Chance")));
    script.push(Err(recognize::OcrError::ModelMissing));
    let mut engine = recognize::FakeEngine::with_script(script);
    let mut readers = Readers::new(None, ReadOptions::default());
    let mut pixels = card();
    let read = |readers: &mut Readers, engine: &mut dyn recognize::OcrEngine, pixels: &[u8]| {
        let image = ImageView::new(1280, 720, 1280 * 3, PixelFormat::Rgb8, pixels).unwrap();
        readers.read(&image, &config, &feed, &run, engine, Some(&data))
    };
    match read(&mut readers, &mut engine, &pixels) {
        Ok(Some(Read::Preview(view))) => assert!(view.complete, "{view:?}"),
        Ok(Some(_)) => panic!("different reader"),
        Ok(None) => panic!("no reader"),
        Err(status) => panic!("status {status:?}"),
    }
    rectangle(&mut pixels, 1180, 785, 12, 8, [200, 150, 240]);
    for _ in 0..2 {
        assert!(
            matches!(read(&mut readers, &mut engine, &pixels), Ok(Some(Read::Preview(view))) if view.complete)
        );
    }
    assert!(
        receive.try_recv().is_err(),
        "same-card OCR must not withdraw"
    );
    rectangle(&mut pixels, 1200, 785, 12, 8, [200, 150, 240]);
    assert!(
        matches!(read(&mut readers, &mut engine, &pixels), Ok(Some(Read::Preview(view))) if view.stats[1].text == "+2% Critical Chance")
    );
    assert!(
        matches!(read(&mut readers, &mut engine, &pixels), Ok(Some(Read::Preview(view))) if view.stats[1].text == "+3% Critical Chance")
    );
    assert!(matches!(
        receive.try_recv(),
        Ok(Message::ManualStatus(_, ManualEvidence::PreviewChanged))
    ));
    rectangle(&mut pixels, 1220, 785, 12, 8, [200, 150, 240]);
    assert!(matches!(
        read(&mut readers, &mut engine, &pixels),
        Ok(Some(Read::Preview(_)))
    ));
    assert!(matches!(
        read(&mut readers, &mut engine, &pixels),
        Err(OverlayScanStatus::ModelUnavailable)
    ));
    assert!(matches!(
        receive.try_recv(),
        Ok(Message::ManualStatus(_, ManualEvidence::PreviewChanged))
    ));
    readers.preview_cache.reset();
    let base_pixels = card();
    let mut fresh = recognize::FakeEngine::always(Ok(output("+2% Critical Chance")));
    assert!(
        matches!(read(&mut readers, &mut fresh, &base_pixels), Ok(Some(Read::Preview(view))) if view.complete)
    );
    assert!(matches!(
        read(&mut readers, &mut fresh, &pixels),
        Ok(Some(Read::Preview(_)))
    ));
    let mut disabling = DisableDuringRead {
        fake: recognize::FakeEngine::new(),
        runtime: runtime.clone(),
        feed: feed.clone(),
    };
    assert!(matches!(
        read(&mut readers, &mut disabling, &pixels),
        Err(OverlayScanStatus::Idle)
    ));
    assert!(
        receive.try_recv().is_err(),
        "retired request must not publish deferred status"
    );
    assert!(runtime.shutdown_within(Duration::from_secs(5)));
}
