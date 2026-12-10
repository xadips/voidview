use super::entry_fixture::{KioskBackend, NOW, PrivateHost, until, until_with_timeout};
use super::*;
use runtime::access::{AccessMode, PersistedSetup, Preferences};
use runtime::fake::FakeBackend;
use runtime::{LogStamp, Observation, Runtime};
use std::sync::Mutex;
use wayland_test_support::ipc::FakeHyprland;

fn riven_private_fixture(scenario: u8) {
    scan_fixture(scenario, false);
}

fn scan_fixture(scenario: u8, portal: bool) {
    let downgrade = scenario == 1;
    let hold_past_deadline = matches!(scenario, 2 | 8);
    let disable = scenario == 4;
    let lifetime = Duration::from_secs(if scenario == 2 { 10 } else { 45 });
    use capture::fake::{FakeBackend as CaptureFake, FakeWindowSource};
    use capture::{
        BackendKind, BufferSize, Frame, FrameGeometry, GameWindow, LogicalRect, OutputInfo,
        PixelLayout, Scale120, SourceKind, Transform, WindowHandle,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
        assert!(
            std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none(),
            "models required"
        );
        return;
    };
    #[derive(Default)]
    struct Recorder {
        presented: AtomicBool,
        shown: AtomicBool,
        hidden: AtomicBool,
    }
    impl Observer for Recorder {
        fn riven_presented(&self, graded: bool) {
            self.shown.store(true, Ordering::SeqCst);
            if graded {
                self.presented.store(true, Ordering::SeqCst);
            }
        }
        fn riven_visibility(&self, visible: bool, _: bool) {
            if !visible && self.shown.load(Ordering::SeqCst) {
                self.hidden.store(true, Ordering::SeqCst);
            }
        }
    }
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("EE.cfg"), "Unrelated=1\n").unwrap();
    let cache = temp.path().join("cache");
    std::fs::create_dir(&cache).unwrap();
    let export = crate::riven_overlay::export();
    if scenario != 28 {
        std::fs::write(
            cache.join("export.json"),
            serde_json::to_vec(
                &serde_json::json!({"version":1,"fetched_unix":NOW,"export":export}),
            )
            .unwrap(),
        )
        .unwrap();
    }
    let rect = LogicalRect::new(0, 0, 2560, 1440);
    let output = OutputInfo {
        name: "DP-1".into(),
        logical_rect: rect,
        scale: Scale120::ONE,
    };
    let geometry = FrameGeometry::new(
        BufferSize::new(2560, 1440),
        rect,
        output.clone(),
        Scale120::ONE,
        Transform::Normal,
        SourceKind::Window,
    )
    .unwrap();
    let (geometry, backend) = if portal {
        (
            geometry
                .with_portal_generation(1)
                .with_portal_placement_since(Instant::now()),
            BackendKind::Portal,
        )
    } else {
        (geometry, BackendKind::Fake)
    };
    let mut decoded: Vec<(&'static [u8], Arc<[u8]>)> = Vec::new();
    let mut frame = |bytes: &'static [u8], seq| {
        let pixels =
            if let Some((_, pixels)) = decoded.iter().find(|(png, _)| std::ptr::eq(*png, bytes)) {
                Arc::clone(pixels)
            } else {
                let pixels: Arc<[u8]> = corpus_test_data::decode_png(bytes)
                    .unwrap()
                    .rgba()
                    .unwrap()
                    .into();
                decoded.push((bytes, Arc::clone(&pixels)));
                pixels
            };
        Frame::new(
            geometry.clone(),
            PixelLayout::Abgr8888,
            2560 * 4,
            pixels,
            seq,
            Instant::now(),
            backend,
        )
        .unwrap()
    };
    let mut capture = CaptureFake::new();
    let held = if hold_past_deadline {
        let bytes = if scenario == 2 {
            include_bytes!("../../recognize/tests/fixtures/riven-cycle/comparison.png").as_slice()
        } else {
            include_bytes!("../../recognize/tests/fixtures/riven-cycle/before2.png").as_slice()
        };
        Some((
            frame(bytes, 1),
            frame(
                include_bytes!("../../recognize/tests/fixtures/riven-cycle/mods.png"),
                2,
            ),
        ))
    } else {
        None
    };
    if scenario == 28 {
        for sequence in 0..15 {
            capture.push_frame(frame(
                include_bytes!("../../recognize/tests/fixtures/riven-preview/akarius.png"),
                sequence,
            ));
        }
    } else if scenario == 20 {
        let image = corpus::pixels::Rgba::decode_png(include_bytes!(
            "../../corpus/data/reward-masked/frames/reward-masked-4card-fps.png"
        ))
        .unwrap()
        .resize(2560, 1440)
        .unwrap();
        let pixels: Arc<[u8]> = image.data().to_vec().into();
        for sequence in 0..8 {
            capture.push_frame(
                Frame::new(
                    geometry.clone(),
                    PixelLayout::Abgr8888,
                    2560 * 4,
                    Arc::clone(&pixels),
                    sequence,
                    Instant::now(),
                    backend,
                )
                .unwrap(),
            );
        }
    } else if scenario == 19 {
        let kiosk_frame = frame(
            include_bytes!("../../corpus/data/own-kiosk/frames/ducats-1440-full-1.png"),
            0,
        );
        for _ in 0..8 {
            capture.push_frame(kiosk_frame.clone());
        }
    } else if scenario == 12 {
        for sequence in 0..10 {
            capture.push_frame(frame(
                include_bytes!("../../recognize/tests/fixtures/riven-cycle/mods.png"),
                sequence,
            ));
        }
    } else if scenario == 13 {
        for _ in 0..3 {
            capture.push_error(capture::CaptureError::Timeout);
        }
    } else if scenario == 14 {
        capture.push_error(capture::CaptureError::PermissionDenied("private detail"));
    } else if scenario == 10 {
        capture.push_error(capture::CaptureError::Timeout);
    } else if !hold_past_deadline && !downgrade && !disable && scenario <= 7 {
        capture.push_frame(frame(
            include_bytes!("../../recognize/tests/fixtures/riven-cycle/before2.png"),
            0,
        ));
    }
    if !hold_past_deadline && (scenario < 7 || scenario == 10 || scenario == 17) {
        capture.push_frame(frame(
            include_bytes!("../../recognize/tests/fixtures/riven-cycle/comparison.png"),
            1,
        ));
    }
    if disable {
        for sequence in 2..12 {
            capture.push_frame(frame(
                include_bytes!("../../recognize/tests/fixtures/riven-cycle/comparison.png"),
                sequence,
            ));
        }
    } else if !hold_past_deadline && scenario >= 7 {
        for sequence in 2..12 {
            capture.push_frame(frame(
                include_bytes!("../../recognize/tests/fixtures/riven-cycle/mods.png"),
                sequence,
            ));
        }
    } else if !hold_past_deadline {
        capture.push_frame(frame(
            include_bytes!("../../recognize/tests/fixtures/riven-cycle/after.png"),
            2,
        ));
    }
    let counters = capture.counters();
    let window = GameWindow {
        handle: WindowHandle::Fake(1),
        app_id: "warframe.x64.exe".into(),
        title: "Warframe".into(),
        pid: None,
        logical_rect: rect,
        output,
        fullscreen: true,
    };
    struct PendingCapture {
        inner: CaptureFake,
        entered: std::sync::mpsc::Sender<()>,
        resume: std::sync::mpsc::Receiver<()>,
    }
    impl capture::CaptureBackend for PendingCapture {
        fn kind(&self) -> capture::BackendKind {
            self.inner.kind()
        }
        fn status(&self) -> capture::CaptureStatus {
            self.inner.status()
        }
        fn capture(
            &mut self,
            window: &GameWindow,
            timeout: Duration,
        ) -> Result<Frame, capture::CaptureError> {
            self.entered.send(()).unwrap();
            self.resume.recv_timeout(Duration::from_secs(30)).unwrap();
            self.inner.capture(window, timeout)
        }
        fn release(&mut self) {
            self.inner.release();
        }
    }
    struct HeldCardCapture {
        inner: CaptureFake,
        card: Frame,
        departure: Frame,
        departed: Arc<AtomicBool>,
    }
    impl capture::CaptureBackend for HeldCardCapture {
        fn kind(&self) -> capture::BackendKind {
            self.inner.kind()
        }
        fn status(&self) -> capture::CaptureStatus {
            self.inner.status()
        }
        fn capture(
            &mut self,
            window: &GameWindow,
            timeout: Duration,
        ) -> Result<Frame, capture::CaptureError> {
            let frame = if self.departed.load(Ordering::SeqCst) {
                &self.departure
            } else {
                &self.card
            };
            self.inner.push_frame(frame.clone());
            self.inner.capture(window, timeout)
        }
        fn release(&mut self) {
            self.inner.release();
        }
    }
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (resume, resume_rx) = std::sync::mpsc::channel();
    let departed = Arc::new(AtomicBool::new(false));
    let capture: Box<dyn capture::CaptureBackend> = if downgrade {
        Box::new(PendingCapture {
            inner: capture,
            entered: entered_tx,
            resume: resume_rx,
        })
    } else if let Some((card, departure)) = held {
        Box::new(HeldCardCapture {
            inner: capture,
            card,
            departure,
            departed: Arc::clone(&departed),
        })
    } else {
        Box::new(capture)
    };
    let cfg = temp.path().join("EE.cfg");
    let screen = crate::screen::Screen::new(capture, Box::new(FakeWindowSource::fixed(window)))
        .with_ee_cfg(move || Some(cfg.clone()));
    let compositor = super::compositor::start(super::compositor::Config {
        auto_frames: true,
        outputs: vec![super::compositor::OutputSpec {
            name: "DP-1",
            position: (0, 0),
            logical: (2560, 1440),
            wl_scale: 1,
            preferred: Some(120),
        }],
        ..Default::default()
    });
    let clients = r#"[{"address":"0x1","class":"warframe.x64.exe","title":"Warframe","mapped":true,"monitor":0,"workspace":{"id":1},"at":[0,0],"size":[2560,1440]}]"#;
    let tracked_clients = if scenario == 17 {
        clients.replace("[2560,1440]", "[1920,1080]")
    } else {
        clients.to_owned()
    };
    let hypr = FakeHyprland::start([
            ("j/clients", tracked_clients),
            ("j/monitors", r#"[{"id":0,"name":"DP-1","width":2560,"height":1440,"scale":1,"activeWorkspace":{"id":1}}]"#.into()),
        ]);
    let evidence = Arc::new(Recorder::default());
    let mut inner = OverlayHost::new(Some(evidence.clone()));
    inner.riven = Some(Arc::new(crate::riven_overlay::Config::fixture(
        screen,
        recognize::choice::Locations::with_models(models),
        &cache,
        lifetime,
    )));
    let private_host = PrivateHost {
        host: inner,
        connection: Mutex::new(Some(compositor.connection())),
        ipc: hypr.ipc(),
    };
    let host: Arc<dyn runtime::overlay::OverlayBackend> = Arc::new(private_host);
    let mut fake = FakeBackend::new().with_setup(PersistedSetup {
        mode: AccessMode::Overlay,
        preferences: Preferences::default(),
    });
    if scenario == 19 || scenario == 20 {
        let manifest: serde_json::Value =
            serde_json::from_slice(include_bytes!("../../corpus/data/own-kiosk/manifest.json"))
                .unwrap();
        let rewards: Vec<_> = if scenario == 19 {
            manifest["frames"][0]["tiles"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tile| serde_json::json!({"item": {"name": tile["name"]}}))
                .collect()
        } else {
            let manifest: corpus::Manifest = serde_json::from_slice(include_bytes!(
                "../../corpus/data/reward-masked/manifest.json"
            ))
            .unwrap();
            let frame = manifest
                .frame("reward-masked-4card-fps")
                .expect("reward fixture");
            let mut cards: Vec<_> = frame.cards.iter().collect();
            cards.sort_by_key(|card| card.slot);
            cards
                .iter()
                .map(|card| serde_json::json!({"item": {"name": card.name}}))
                .collect()
        };
        let data = serde_json::to_vec(&serde_json::json!([{
            "uniqueName": "/Lotus/Types/Game/Projections/T1VoidProjectionLithA1Bronze",
            "rewards": rewards,
        }]))
        .unwrap();
        let index = warframe_acquisition::RelicRewardIndex::from_wfcd_json(&data).unwrap();
        let prices = warframe_acquisition::PriceTable::from_dump_json(
            br#"{"Ballistica Prime Blueprint":[{"order_type":"sell","median":20.0,"volume":10}],"Paris Prime String":[{"order_type":"sell","median":20.0,"volume":10}]}"#,
            "2026-07-27",
        )
        .unwrap();
        fake = fake
            .with_cached_relic_catalog(index, NOW)
            .with_cached_prices(prices);
    }
    let fake = Arc::new(fake);
    let mut backends = fake.backends();
    backends.kiosk_poller = Arc::new(KioskBackend);
    let runtime = Runtime::start_with_overlay(backends, Some(host), true).unwrap();
    until("monitor", || !fake.monitor_sinks().is_empty());
    if scenario == 19 || scenario == 20 {
        until("cached relic catalogue", || {
            runtime.snapshot().slices.collection.relic_catalog.is_some()
        });
    }
    until("tracker", || !hypr.requests().is_empty());
    let sink = fake.monitor_sinks().pop().unwrap();
    assert!(sink.send(Observation::GameProcess { running: true }));
    until("game", || runtime.snapshot().slices.health.game_running);
    std::thread::sleep(Duration::from_millis(300));
    if scenario == 28 {
        let status = runtime.snapshot().slices.overlay_scan_status.clone();
        assert!(sink.send(Observation::RivenChatPreview {
            open: true,
            at: LogStamp::default()
        }));
        until("chat preview rendered", || {
            evidence.shown.load(Ordering::SeqCst)
        });
        until("chat preview buffer commit", || {
            !compositor.log.buffer_commits().is_empty()
        });
        assert_eq!(*runtime.snapshot().slices.overlay_scan_status, *status);
        assert!(sink.send(Observation::RivenChatPreview {
            open: false,
            at: LogStamp::default()
        }));
        until("chat preview hidden", || {
            evidence.hidden.load(Ordering::SeqCst)
        });
        until("chat capture released", || counters.releases() > 0);
        assert_eq!(*runtime.snapshot().slices.overlay_scan_status, *status);
        assert!(runtime.shutdown_within(Duration::from_secs(15)));
        return;
    }
    if matches!(scenario, 7 | 8)
        || (12..=14).contains(&scenario)
        || scenario == 17
        || scenario == 19
        || scenario == 20
    {
        let sub = runtime.subscribe(|| {});
        let id = runtime.dispatch(runtime::OverlayIntent::ScanScreen);
        until("accepted explicit Riven scan", || {
            sub.changes().outcomes.iter().any(|(candidate, outcome)| {
                *candidate == id && matches!(outcome, runtime::Outcome::Done)
            })
        });
        let expected = match scenario {
            7 | 8 => runtime::overlay::OverlayScanStatus::Current,
            12 => runtime::overlay::OverlayScanStatus::NoSupportedScreen,
            13 | 14 => runtime::overlay::OverlayScanStatus::CaptureUnavailable,
            17 => runtime::overlay::OverlayScanStatus::WindowUnavailable,
            19 => runtime::overlay::OverlayScanStatus::Kiosk,
            20 => runtime::overlay::OverlayScanStatus::Reward,
            _ => unreachable!("only explicit scan scenarios reach this branch"),
        };
        let display_timeout = Duration::from_secs(if scenario == 8 { 60 } else { 30 });
        until_with_timeout("explicit scan displayed", display_timeout, || {
            runtime.snapshot().slices.overlay_scan_status.status == expected
        });
        if scenario == 19 || scenario == 20 {
            if scenario == 19 {
                assert!(counters.captures() >= 2, "kiosk requires two settled looks");
            }
            until("manual overlay buffer commit", || {
                !compositor.log.buffer_commits().is_empty()
            });
            until("dismissal withdraws manual view", || {
                runtime.snapshot().slices.overlay_scan_status.status
                    == runtime::overlay::OverlayScanStatus::NoSupportedScreen
            });
            until("dismissed view released", || counters.releases() > 0);
            assert!(runtime.shutdown_within(Duration::from_secs(15)));
            return;
        }
        if (12..=14).contains(&scenario) || scenario == 17 {
            until("failed scan released", || counters.releases() > 0);
            match scenario {
                12 => assert!(
                    counters.captures() < 10,
                    "unsupported screen releases promptly"
                ),
                13 => assert_eq!(counters.captures(), 3, "timeout retries are limited"),
                14 => assert_eq!(counters.captures(), 1, "permission failure is immediate"),
                17 => assert_eq!(counters.captures(), 1, "mismatched placement stops capture"),
                _ => unreachable!(),
            }
            assert!(!evidence.shown.load(Ordering::SeqCst));
            assert!(runtime.shutdown_within(Duration::from_secs(15)));
            return;
        }
    } else {
        assert!(sink.send(Observation::RivenCycle {
            at: LogStamp::default()
        }));
    }
    if downgrade {
        entered
            .recv_timeout(Duration::from_secs(30))
            .expect("pending capture");
        let sub = runtime.subscribe(|| {});
        let id = runtime.dispatch(runtime::access::AccessIntent::SetAccessMode(
            AccessMode::Companion,
        ));
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            !sub.changes()
                .outcomes
                .iter()
                .any(|(candidate, outcome)| *candidate == id && outcome.is_final())
        );
        resume.send(()).unwrap();
        until("downgrade and worker join", || {
            runtime.snapshot().slices.setup.mode == AccessMode::Companion && counters.releases() > 0
        });
        assert!(
            !evidence.presented.load(Ordering::SeqCst),
            "stale completion must never present"
        );
    } else {
        until("Riven presentation", || {
            if matches!(scenario, 7 | 8) {
                evidence.shown.load(Ordering::SeqCst)
            } else {
                evidence.presented.load(Ordering::SeqCst)
            }
        });
        if hold_past_deadline {
            let keep_until = Instant::now() + lifetime + Duration::from_secs(1);
            while Instant::now() < keep_until {
                assert!(!evidence.hidden.load(Ordering::SeqCst));
                assert_eq!(counters.releases(), 0);
                std::thread::sleep(Duration::from_millis(50));
            }
            departed.store(true, Ordering::SeqCst);
        }
        if disable {
            runtime.dispatch(runtime::access::AccessIntent::SetRivenOverlay(false));
            until("Riven feature disabled", || {
                !runtime.snapshot().slices.setup.preferences.riven_overlay
            });
        }
        until("after frame withdrawal", || {
            evidence.hidden.load(Ordering::SeqCst)
        });
        until("capture released after withdrawal", || {
            counters.releases() > 0
        });
        if matches!(scenario, 7 | 8) {
            until("terminal status withdraws shown result", || {
                runtime.snapshot().slices.overlay_scan_status.status
                    == runtime::overlay::OverlayScanStatus::NoSupportedScreen
            });
        }
        if disable {
            let completed = counters.captures();
            runtime.dispatch(runtime::access::AccessIntent::SetRivenOverlay(true));
            until("Riven feature re-enabled", || {
                runtime.snapshot().slices.setup.preferences.riven_overlay
            });
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(
                counters.captures(),
                completed,
                "an old cue must not restart capture"
            );
        }
        if scenario < 7 && !hold_past_deadline && !disable {
            assert!(
                counters.captures() >= 3,
                "initial negative frame must retry before showing comparison"
            );
        }
        if scenario >= 7 && !hold_past_deadline {
            assert!(
                counters.captures() < 12,
                "departure must release before consuming the full script"
            );
        }
    }
    assert!(runtime.shutdown_within(Duration::from_secs(15)));
    assert!(counters.releases() > 0);
}

#[cfg(test)]
mod chat_tests {
    use super::*;

    #[test]
    fn chat_cue_renders_pinned_preview_and_close_withdraws_it() {
        riven_private_fixture(28);
    }
}

#[test]
fn riven_cycle_appears_with_grades_and_clears_on_a_private_compositor() {
    riven_private_fixture(0);
}

#[test]
fn downgrade_joins_pending_riven_capture_and_discards_the_stale_result() {
    riven_private_fixture(1);
}

#[test]
fn automatic_comparison_stays_visible_past_the_scan_deadline_until_departure() {
    riven_private_fixture(2);
}

#[test]
fn manual_selected_riven_stays_visible_past_the_scan_deadline_until_departure() {
    riven_private_fixture(8);
}

#[test]
fn disabling_riven_withdraws_and_reenable_requires_a_new_cue() {
    riven_private_fixture(4);
}

#[test]
fn explicit_scan_shows_an_already_open_single_card_and_releases_after_departure() {
    riven_private_fixture(7);
}

#[test]
fn manual_scan_finds_and_dismisses_a_settled_kiosk_without_log_events() {
    riven_private_fixture(19);
}

#[test]
fn manual_scan_finds_and_dismisses_four_rewards_without_log_events() {
    riven_private_fixture(20);
}

#[test]
fn portal_pixels_dispatch_to_the_existing_riven_reader() {
    scan_fixture(7, true);
}

#[test]
fn automatic_scan_recovers_from_a_transient_capture_timeout() {
    riven_private_fixture(10);
}

#[test]
fn unsupported_manual_screen_reports_and_releases_promptly() {
    riven_private_fixture(12);
}

#[test]
fn capture_timeout_retries_are_limited() {
    riven_private_fixture(13);
}

#[test]
fn capture_permission_failure_is_immediate_and_sanitized() {
    riven_private_fixture(14);
}

#[test]
fn mismatched_capture_placement_is_withdrawn_and_reported() {
    riven_private_fixture(17);
}
