use super::*;
use runtime::access::{AccessIntent, AccessMode, PersistedSetup, Preferences};
use runtime::fake::FakeBackend;
use runtime::overlay::OverlayBackend;
use runtime::{Observation, Runtime};
use std::sync::{Mutex, mpsc};

struct FeedHost(Mutex<Option<mpsc::Sender<OverlayFeed>>>);
impl OverlayBackend for FeedHost {
    fn run(
        &self,
        feed: OverlayFeed,
        cancel: &CancelToken,
        ready: Box<dyn FnOnce(Result<(), runtime::BackendError>) + Send>,
    ) -> Result<(), runtime::BackendError> {
        self.0.lock().unwrap().take().unwrap().send(feed).unwrap();
        ready(Ok(()));
        cancel.sleep(Duration::from_secs(30));
        Ok(())
    }
}

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(Instant::now() < deadline, "fixture timeout");
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn fixture() -> (Runtime, OverlayFeed) {
    fixture_with_riven_data(None)
}

fn fixture_with_riven_data(
    data: Option<Arc<dyn runtime::rivens::RivenData>>,
) -> (Runtime, OverlayFeed) {
    let preferences = Preferences {
        riven_overlay: true,
        relic_overlay: true,
        kiosk_overlay: false,
        ..Preferences::default()
    };
    let mut fake = FakeBackend::new().with_setup(PersistedSetup {
        mode: AccessMode::Overlay,
        preferences,
    });
    if let Some(data) = data {
        fake = fake.with_riven_data(data);
    }
    let fake = Arc::new(fake);
    let (send, receive) = mpsc::channel();
    let host = Arc::new(FeedHost(Mutex::new(Some(send))));
    let runtime = Runtime::start_with_overlay(fake.backends(), Some(host), true).unwrap();
    let feed = receive.recv_timeout(Duration::from_secs(30)).unwrap();
    until(|| !fake.monitor_sinks().is_empty());
    assert!(
        fake.monitor_sinks()
            .pop()
            .unwrap()
            .send(Observation::GameProcess { running: true })
    );
    until(|| feed.snapshot().slices.health.game_running);
    runtime.dispatch(runtime::OverlayIntent::ScanScreen);
    until(|| feed.snapshot().slices.overlay_scan.requested_at.is_some());
    (runtime, feed)
}

#[test]
fn late_runtime_sheet_reprojects_auto_and_manual_without_another_ocr() {
    use runtime::rivens::{RivensIntent, Stamped, fake::ScriptedRivenData};
    let data = ScriptedRivenData::new();
    data.set_clock(1_000_000);
    data.hold_fetches(true);
    let sheet = Arc::new(
        Sheet::parse([(
            riven::SheetTab::Melee,
            "WEAPON,POSITIVE,NEGATIVE\nEther Daggers,HEAT DTG,DTI/REC\n",
        )])
        .unwrap(),
    );
    data.script_sheet(Ok(Stamped {
        data: sheet.clone(),
        fetched_unix: 1_000_000,
        export_modified_unix: [None; 2],
    }));
    let (runtime, feed) = fixture_with_riven_data(Some(data.clone()));
    runtime.dispatch(AccessIntent::SetRelicOverlay(false));
    until(|| !feed.snapshot().slices.setup.preferences.relic_overlay && data.sheet_fetches() > 0);
    runtime.dispatch(runtime::OverlayIntent::ScanScreen);
    until(|| feed.snapshot().slices.overlay_scan.requested_at.is_some());
    assert!(overlay_sheet(&feed.snapshot(), None).is_none());
    let fallback = Arc::new(
        Sheet::parse([(
            riven::SheetTab::Melee,
            "WEAPON,POSITIVE,NEGATIVE\nEther Daggers,HEAT DTG,ZOOM\n",
        )])
        .unwrap(),
    );
    assert!(Arc::ptr_eq(
        &overlay_sheet(&feed.snapshot(), Some(&fallback)).unwrap(),
        &fallback
    ));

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
    let card = recognize::riven::Screen::Current(recognize::riven::Current {
        text:
            "Ether Daggers Argi-vex\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested"
                .into(),
        rank: Some(8),
        complete: true,
    });
    let export = super::super::super::tests::export();
    let make_cache = || {
        let (best, identity) = riven_view(&card, Some(&export), None);
        RivenCache {
            current: Some(RivenRead {
                fingerprint: card_fingerprint(&image, [false, true, false]).unwrap(),
                occupied: [false, true, false],
                best,
                screen: card.clone(),
                identity,
                catalog: None,
                attempts: 1,
                next_attempt: Instant::now(),
            }),
            ..RivenCache::default()
        }
    };
    let mut automatic = make_cache();
    let mut readers = Readers::new(None, ReadOptions::default());
    readers.riven_cache = make_cache();
    let (send, _) = mpsc::channel();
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
    let mut engine =
        recognize::FakeEngine::always(Err(recognize::OcrError::Engine("unexpected OCR")));
    automatic.set_sheet(overlay_sheet(&feed.snapshot(), None));
    let before = automatic
        .read(&image, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    assert!(!before.old_details.advice_available);
    let Read::Riven(before_manual) = readers
        .read(&image, &config, &feed, &run, &mut engine, Some(&export))
        .unwrap()
        .unwrap()
    else {
        panic!("expected cycle card")
    };
    assert!(!before_manual.old_details.advice_available);
    data.hold_fetches(false);
    until(|| feed.snapshot().slices.rivens.public_sheet.is_some());
    let published = overlay_sheet(&feed.snapshot(), None).unwrap();
    assert!(Arc::ptr_eq(&published, &sheet));
    assert!(Arc::ptr_eq(
        &overlay_sheet(&feed.snapshot(), Some(&fallback)).unwrap(),
        &sheet
    ));
    automatic.set_sheet(Some(published));
    let after = automatic
        .read(&image, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    let Read::Riven(after_manual) = readers
        .read(&image, &config, &feed, &run, &mut engine, Some(&export))
        .unwrap()
        .unwrap()
    else {
        panic!("expected cycle card")
    };
    assert_eq!(after.old_details.verdict.as_deref(), Some("Excellent"));
    assert_eq!(
        after_manual.old_details.verdict.as_deref(),
        Some("Excellent")
    );
    assert_eq!(after.old, before.old);
    assert_eq!(after_manual.old, before_manual.old);
    assert!(engine.requests().is_empty());

    let replacement = Arc::new(
        Sheet::parse([(
            riven::SheetTab::Melee,
            "WEAPON,POSITIVE,NEGATIVE\nEther Daggers,HEAT DTG,ZOOM\n",
        )])
        .unwrap(),
    );
    data.script_sheet(Ok(Stamped {
        data: replacement.clone(),
        fetched_unix: 1_000_001,
        export_modified_unix: [None; 2],
    }));
    runtime.dispatch(RivensIntent::RefreshData);
    until(|| {
        feed.snapshot()
            .slices
            .rivens
            .public_sheet
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &replacement))
    });
    automatic.set_sheet(overlay_sheet(&feed.snapshot(), None));
    let replaced = automatic
        .read(&image, &mut engine, Some(&export), None, || false)
        .unwrap()
        .unwrap();
    let Read::Riven(replaced_manual) = readers
        .read(&image, &config, &feed, &run, &mut engine, Some(&export))
        .unwrap()
        .unwrap()
    else {
        panic!("expected cycle card")
    };
    assert_eq!(replaced.old_details.verdict.as_deref(), Some("Mixed"));
    assert_eq!(
        replaced_manual.old_details.verdict.as_deref(),
        Some("Mixed")
    );
    assert!(engine.requests().is_empty());
    assert!(runtime.shutdown_within(Duration::from_secs(5)));
}

fn card() -> Vec<u8> {
    let mut pixels = vec![20; 1280 * 720 * 3];
    let mut rect = |x: u32, y: u32, width: u32, height: u32, rgb: [u8; 3]| {
        for y in y / 2..(y + height) / 2 {
            for x in x / 2..(x + width) / 2 {
                let at = ((y * 1280 + x) * 3) as usize;
                pixels[at..at + 3].copy_from_slice(&rgb);
            }
        }
    };
    rect(1263, 511, 34, 6, [245, 240, 250]);
    rect(1268, 520, 25, 6, [245, 240, 250]);
    rect(1276, 534, 9, 6, [245, 240, 250]);
    rect(1122, 725, 6, 10, [220, 210, 235]);
    rect(1432, 725, 6, 10, [220, 210, 235]);
    pixels
}

struct ToggleDuringOcr {
    fake: recognize::FakeEngine,
    runtime: Runtime,
    feed: OverlayFeed,
}
impl recognize::OcrEngine for ToggleDuringOcr {
    fn info(&self) -> &recognize::EngineInfo {
        self.fake.info()
    }
    fn recognize(
        &mut self,
        _: &recognize::OcrRequest<'_>,
    ) -> Result<recognize::OcrOutput, recognize::OcrError> {
        self.runtime.dispatch(AccessIntent::SetRivenOverlay(false));
        until(|| !self.feed.snapshot().slices.setup.preferences.riven_overlay);
        Ok(recognize::OcrOutput {
            lines: vec![],
            elapsed: Duration::ZERO,
        })
    }
}

#[test]
fn disabling_riven_during_preview_ocr_cancels_the_runtime_request() {
    let (runtime, feed) = fixture();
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
    let pixels = card();
    let image = ImageView::new(1280, 720, 1280 * 3, PixelFormat::Rgb8, &pixels).unwrap();
    let mut readers = Readers::new(None, ReadOptions::default());
    readers.cached = Some(CachedRead {
        hash: image.pixel_hash(0),
        reward: Some(Read::Reward(vec![], Interface::Full)),
    });
    let (send, _) = mpsc::channel();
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
    let mut engine = ToggleDuringOcr {
        fake: recognize::FakeEngine::new(),
        runtime: runtime.clone(),
        feed: feed.clone(),
    };
    assert!(matches!(
        readers.read(&image, &config, &feed, &run, &mut engine, None),
        Err(OverlayScanStatus::Idle)
    ));
    assert!(!feed.snapshot().slices.setup.preferences.riven_overlay);
    assert!(feed.snapshot().slices.setup.preferences.relic_overlay);
    assert!(feed.snapshot().slices.overlay_scan.requested_at.is_none());
    assert!(runtime.shutdown_within(Duration::from_secs(5)));
}

#[test]
fn transient_preview_cancellation_only_aborts_a_retired_request() {
    let mut request = runtime::overlay::OverlayScanRequest {
        sequence: 4,
        generation: 7,
        requested_at: Some(Instant::now()),
    };
    assert!(request_is_current(true, &request, 4, 7));
    let reward = Read::Reward(vec![], Interface::Full);
    assert!(matches!(
        unique([None, Some(reward), None], None),
        Ok(Some(Read::Reward(_, _)))
    ));
    assert!(!request_is_current(false, &request, 4, 7));
    assert!(!request_is_current(true, &request, 5, 7));
    assert!(!request_is_current(true, &request, 4, 8));
    request.requested_at = None;
    assert!(!request_is_current(true, &request, 4, 7));
}

#[test]
fn retrying_preview_does_not_start_the_missing_screen_timer() {
    let start = Instant::now();
    let mut missing = Some(start);
    for seconds in [0, 3, 6] {
        super::super::update_missing(
            &mut missing,
            OverlayScanStatus::Scanning,
            true,
            start + Duration::from_secs(seconds),
        );
        assert!(missing.is_none());
    }
    let terminal = start + Duration::from_secs(7);
    super::super::update_missing(
        &mut missing,
        OverlayScanStatus::RivenIncomplete,
        false,
        terminal,
    );
    assert_eq!(missing, Some(terminal));
    super::super::update_missing(
        &mut missing,
        OverlayScanStatus::RivenIncomplete,
        false,
        terminal + Duration::from_secs(3),
    );
    assert_eq!(missing, Some(terminal));
}

#[test]
fn manual_visit_deadline_stops_retries_even_when_request_is_current() {
    let (runtime, feed) = fixture();
    let (send, _) = mpsc::channel();
    let mut run = CaptureRun {
        outer: CancelToken::new(),
        worker_cancel: CancelToken::new(),
        allowed: Arc::new(AtomicBool::new(true)),
        send,
        deadline: CaptureDeadline::new(Instant::now() + LIFETIME),
        manual_request: Some(0),
        snapshot: None,
        chat: None,
    };
    assert!(run.permitted(&feed));
    run.deadline = CaptureDeadline::new(Instant::now());
    assert!(!run.permitted(&feed));
    assert!(runtime.shutdown_within(Duration::from_secs(5)));
}
