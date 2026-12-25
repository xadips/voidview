//! Exercise Rewards through the real Shell with scrubbed, scripted reads and no live session.
use crate::harness;
use i_slint_backend_testing::ElementHandle;
use runtime::access::{AccessIntent, AccessMode, PersistedSetup, Preferences};
use runtime::fake::FakeBackend;
use runtime::kiosk_poller::{
    ChipRect, KioskBackend, KioskBasketRow, KioskCancel, KioskCell, KioskPoll, KioskRead,
    LookFailure, LookReport, StartError,
};
use runtime::overlay::{OverlayBackend, OverlayFeed, OverlayScanStatus};
use runtime::reward_session::{
    Read, ReadCard, ReadError, ReadRequest, RewardBackend, RewardPhase, RewardReader,
};
use runtime::{
    BackendError, CancelToken, KioskEvent, LogStamp, Observation, PlayerKey, RewardEvent, Runtime,
};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, PhysicalSize};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use ui::shell::{Shell, ShellOptions};
use ui::view::Page;
use warframe_acquisition::RelicRewardIndex;

const RELIC: &str = "/Lotus/Types/Game/Projections/T1VoidProjectionLithA1Bronze";
const OWN: &str = "Braton Prime Blueprint";
const REWARDS: [&str; 4] = [
    OWN,
    "Forma Blueprint",
    "Burston Prime Stock",
    "Paris Prime String",
];
const LONG_ITEM: &str = "Braton Prime Blueprint, Burston Prime Stock, Paris Prime String, Trumna Prime Blueprint, Akbolto Prime Barrel, and Lex Prime Receiver";
const SCROLL: &str = "Rewards. Use arrow keys, Page Up, Page Down, Home and End to scroll";

#[derive(Clone, Debug, Default)]
struct Scripted {
    reward_ready: Arc<AtomicBool>,
    kiosk_ready: Arc<AtomicBool>,
}

impl OverlayBackend for Scripted {
    fn run(
        &self,
        feed: OverlayFeed,
        cancel: &CancelToken,
        ready: Box<dyn FnOnce(Result<(), BackendError>) + Send>,
    ) -> Result<(), BackendError> {
        ready(Ok(()));
        let mut seen = 0;
        while !cancel.is_cancelled() {
            let slice = feed.snapshot().slices.overlay_scan;
            if slice.requested_at.is_some() && slice.sequence != seen {
                seen = slice.sequence;
                feed.overlay_scan_status(seen, OverlayScanStatus::Reward);
            }
            cancel.sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}

impl RewardBackend for Scripted {
    fn open(&self) -> Result<Box<dyn RewardReader>, ReadError> {
        Ok(Box::new(self.clone()))
    }
}

impl RewardReader for Scripted {
    fn release(&mut self) {}

    fn read(&mut self, _: &ReadRequest<'_>) -> Result<Read, ReadError> {
        if !self.reward_ready.load(Ordering::Relaxed) {
            return Err(ReadError::Unavailable("scripted unread screen".into()));
        }
        Ok(Read {
            win32_window: None,
            window_geometry: None,
            cards: REWARDS
                .iter()
                .map(|&name| ReadCard {
                    name: name.into(),
                    confidence: 0.93,
                })
                .collect(),
            interface: "full".into(),
            capture: Duration::from_millis(7),
            ocr: Duration::from_millis(31),
        })
    }
}

impl KioskBackend for Scripted {
    fn start(&self) -> Result<Box<dyn KioskPoll>, StartError> {
        Ok(Box::new(self.clone()))
    }
}

impl KioskPoll for Scripted {
    fn reset(&mut self) {}

    fn look(&mut self, _: &KioskCancel<'_>) -> Result<LookReport, LookFailure> {
        let rect = ChipRect {
            x: 0,
            y: 0,
            width: 10,
            height: 10,
        };
        Ok(LookReport {
            geometry: None,
            scroll: Some(0),
            read: self.kiosk_ready.load(Ordering::Relaxed).then(|| KioskRead {
                grid: None,
                cells: (0..16)
                    .map(|i| KioskCell {
                        col: i % 4,
                        row: i / 4,
                        name: if i == 0 {
                            LONG_ITEM.into()
                        } else {
                            format!("Prime part {}", i + 1)
                        },
                        score: 0.94,
                        rect,
                    })
                    .collect(),
                basket: vec![KioskBasketRow {
                    index: 0,
                    name: "Lex Prime Receiver".into(),
                    quantity: 3,
                    score: 0.96,
                    rect,
                }],
                scroll_dy: 0,
            }),
            revalidated: false,
            grid_absent: false,
            latency: Duration::from_millis(101),
            engine: "scripted".into(),
            interface: "full".into(),
        })
    }
}

fn until(shell: &Shell, name: &str, check: impl Fn() -> bool) {
    let start = Instant::now();
    loop {
        shell.pump();
        if check() {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "waiting for {name}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn label(shell: &Shell, text: &str) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(shell.window(), text).next()
}

fn element(shell: &Shell, text: &str) -> ElementHandle {
    label(shell, text).unwrap_or_else(|| panic!("missing {text}"))
}

fn key(shell: &Shell, key: Key) {
    let window = shell.window().window();
    let text: slint::SharedString = key.into();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

fn tab_to_button(shell: &Shell, button: &ElementHandle, scale: f32) -> usize {
    let pos = button.absolute_position();
    let size = button.size();
    let x = ((pos.x + size.width / 2.0) * scale).round() as usize;
    let top = (pos.y * scale).round() as usize;
    for tabs in 0..24 {
        let image = shell.window().window().take_snapshot().unwrap();
        let pixels = image.as_slice();
        if (top..top + 3).any(|y| {
            let pixel = pixels[y * image.width() as usize + x];
            [pixel.r, pixel.g, pixel.b] == [0xd8, 0xb0, 0x4a]
        }) {
            return tabs;
        }
        key(shell, Key::Tab);
    }
    panic!("Tab did not reach the button's focus ring");
}

fn size(shell: &Shell, width: f32, height: f32, scale: f32) {
    let window = shell.window().window();
    window.dispatch_event(WindowEvent::ScaleFactorChanged {
        scale_factor: scale,
    });
    window.set_size(PhysicalSize::new(
        (width * scale) as u32,
        (height * scale) as u32,
    ));
    window.dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(width, height),
    });
    window.take_snapshot().unwrap();
}

fn screenshot(shell: &Shell, name: &str) {
    let Some(directory) = std::env::var_os("VOIDVIEW_REWARDS_SCREENSHOTS") else {
        return;
    };
    let path = Path::new(&directory).join(format!("{name}.png"));
    let image = shell.window().window().take_snapshot().unwrap();
    harness::write_png(&image, &path);
}

#[test]
fn rewards_guides_each_access_state_and_keeps_live_reads_first() {
    harness::set_headless_platform(false);

    let catalogue = serde_json::json!([{
        "uniqueName": RELIC,
        "name": "Lith A1 Intact",
        "rewards": REWARDS.iter().map(|name| serde_json::json!({ "item": { "name": name } })).collect::<Vec<_>>(),
    }]);
    let catalogue = RelicRewardIndex::from_wfcd_json(catalogue.to_string().as_bytes()).unwrap();
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Companion,
                preferences: Preferences::default(),
            })
            .with_cached_relic_catalog(catalogue, 100)
            .with_clock(100),
    );
    let mut backends = fake.backends();
    let scripted = Arc::new(Scripted::default());
    backends.reward_session = scripted.clone();
    backends.kiosk_poller = scripted.clone();
    let runtime = Runtime::start_with_overlay(backends, Some(scripted.clone()), true).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Rewards,
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.show().unwrap();

    until(&shell, "the public catalogue", || {
        shell.slices().collection.relic_catalog.is_some()
    });
    for (name, width, height, scale) in [
        ("desktop", 1280.0, 800.0, 1.0),
        ("compact", 900.0, 560.0, 1.6),
    ] {
        size(&shell, width, height, scale);
        let browse = element(&shell, "Browse relics");
        let pos = browse.absolute_position();
        let bounds = browse.size();
        assert!(pos.x >= 0.0 && pos.x + bounds.width <= width);
        assert!(pos.y >= 40.0 && pos.y + bounds.height < height);
        assert_eq!(bounds.height, 36.0);
        eprintln!(
            "{name}: Browse relics at ({:.1}, {:.1}), {:.1} × {:.1} logical px",
            pos.x, pos.y, bounds.width, bounds.height
        );
        screenshot(&shell, &format!("{name}-companion"));
        if scale == 1.0 {
            browse.mock_single_click(PointerEventButton::Left);
        } else {
            let tabs = tab_to_button(&shell, &browse, scale);
            eprintln!("{name}: {tabs} Tab presses and Return open public Relics Browse");
            screenshot(&shell, "compact-companion-keyboard-focus");
            key(&shell, Key::Return);
        }
        until(&shell, "public Relics Browse", || {
            ui.get_page() == Page::Relics.index() as i32
                && ui.get_relic_view() == 0
                && ui.get_relic_browse_owned() == 0
        });
        until(&shell, "the public catalogue row", || {
            ui.window().take_snapshot().unwrap();
            ui.get_relic_browse_status().starts_with("1 relic ·")
        });
        ui.set_page(Page::Rewards.index() as i32);
        size(&shell, width, height, scale);
        element(&shell, "Open Settings").mock_single_click(PointerEventButton::Left);
        until(&shell, "Settings", || {
            ui.get_page() == Page::Setup.index() as i32
        });
        ui.set_page(Page::Rewards.index() as i32);
        size(&shell, width, height, scale);
    }

    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Overlay));
    until(&shell, "Overlay mode and monitor startup", || {
        shell.slices().setup.mode == AccessMode::Overlay && !fake.monitor_sinks().is_empty()
    });
    let sink = fake.monitor_sinks().pop().unwrap();
    assert_eq!(ui.get_access_label(), "Overlay access");
    assert_eq!(ui.get_game_label(), "Game status unknown");
    screenshot(&shell, "compact-overlay-unobserved");
    assert!(sink.send(Observation::GameProcess { running: false }));
    until(&shell, "observed absence", || {
        shell.slices().health.game_presence_observed
    });
    assert_eq!(ui.get_game_label(), "Game not running");
    screenshot(&shell, "compact-overlay-absent");
    let browse = element(&shell, "Browse relics");
    tab_to_button(&shell, &browse, 1.6);
    let details = element(&shell, "Show reader details");
    assert_eq!(tab_to_button(&shell, &details, 1.6), 1);

    // Missing models remain actionable before the game starts, with public browsing available.
    ui.invoke_models_finished(false, "model missing: cargo xtask fetch-models".into());
    until(&shell, "model guidance", || {
        label(&shell, "Open Diagnostics").is_some()
    });
    for (width, height, scale) in [(1280.0, 800.0, 1.0), (900.0, 560.0, 1.6)] {
        size(&shell, width, height, scale);
        for name in ["Open Diagnostics", "Browse relics", "Show reader details"] {
            let button = element(&shell, name);
            let pos = button.absolute_position();
            assert!(
                pos.y >= 40.0 && pos.y + button.size().height < height,
                "{name}"
            );
        }
        element(&shell, "Show reader details").mock_single_click(PointerEventButton::Left);
        element(&shell, "unavailable · see Diagnostics");
        assert!(
            label(
                &shell,
                "unavailable: model missing: cargo xtask fetch-models"
            )
            .is_none()
        );
        element(&shell, "Hide reader details").mock_single_click(PointerEventButton::Left);
    }
    let browse = element(&shell, "Browse relics");
    tab_to_button(&shell, &browse, 1.6);
    key(&shell, Key::Return);
    until(&shell, "browse while models are missing", || {
        ui.get_page() == Page::Relics.index() as i32
    });
    ui.set_page(Page::Rewards.index() as i32);
    size(&shell, 900.0, 560.0, 1.6);
    element(&shell, "Open Diagnostics").mock_single_click(PointerEventButton::Left);
    until(&shell, "model diagnostics", || {
        ui.get_page() == Page::Diagnostics.index() as i32
    });
    ui.set_page(Page::Rewards.index() as i32);
    ui.invoke_models_finished(true, "".into());
    until(&shell, "ready waiting state", || {
        label(&shell, "Browse relics").is_some()
    });
    assert!(sink.send(Observation::GameProcess { running: true }));
    until(&shell, "running", || shell.slices().health.game_running);
    assert_eq!(ui.get_game_label(), "Game running");
    screenshot(&shell, "compact-overlay-running");
    assert!(label(&shell, "Scan result. Open a supported screen and scan it.").is_none());
    let scan = element(&shell, "Scan for in-game overlay");
    scan.mock_single_click(PointerEventButton::Left);
    until(&shell, "the scan request", || {
        shell.slices().overlay_scan.requested_at.is_some()
    });
    let sequence = shell.slices().overlay_scan.sequence;
    key(&shell, Key::Return);
    until(&shell, "a second scan request from Return", || {
        shell.slices().overlay_scan.sequence > sequence
    });

    const SCAN_FEEDBACK: &str = "Scan result. Relic rewards are shown in the overlay.";
    until(&shell, "local scan feedback", || {
        label(&shell, SCAN_FEEDBACK).is_some()
    });
    screenshot(&shell, "compact-rewards-scan-feedback");
    assert!(sink.send(Observation::RewardScreen {
        event: RewardEvent::RelicsLoaded {
            relic_paths: vec![RELIC.into()]
        },
        at: LogStamp::default(),
    }));
    until(&shell, "armed reward screen", || {
        shell.slices().reward.phase == RewardPhase::Armed
    });
    element(&shell, "Scan for in-game overlay");
    assert!(sink.send(Observation::RewardScreen {
        event: RewardEvent::Choices {
            expected_choices: 2,
            local_reward_path: None
        },
        at: LogStamp::default(),
    }));
    until(&shell, "unread reward screen", || {
        shell.slices().reward.phase == RewardPhase::Unread
    });
    let sequence = shell.slices().overlay_scan.sequence;
    element(&shell, "Scan for in-game overlay").mock_single_click(PointerEventButton::Left);
    until(&shell, "retry from unread rewards", || {
        shell.slices().overlay_scan.sequence > sequence
    });
    assert!(sink.send(Observation::RewardScreen {
        event: RewardEvent::Closed,
        at: LogStamp::default()
    }));
    scripted.reward_ready.store(true, Ordering::Relaxed);

    let player = PlayerKey::new("fixture-player");
    let choices = vec![
        player.clone(),
        PlayerKey::new("fixture-2"),
        PlayerKey::new("fixture-3"),
        PlayerKey::new("fixture-4"),
    ];
    for event in [
        RewardEvent::RelicsLoaded {
            relic_paths: vec![RELIC.into()],
        },
        RewardEvent::ResponsesComplete {
            responders: choices.clone(),
            screen_order: choices,
            local_reward_path: Some(
                "/Lotus/StoreItems/Types/Recipes/Weapons/BratonPrimeBlueprint".into(),
            ),
            local_player: Some(player),
        },
        RewardEvent::Choices {
            expected_choices: 4,
            local_reward_path: Some(
                "/Lotus/StoreItems/Types/Recipes/Weapons/BratonPrimeBlueprint".into(),
            ),
        },
    ] {
        assert!(sink.send(Observation::RewardScreen {
            event,
            at: LogStamp::default()
        }));
    }
    until(&shell, "the four identified choices", || {
        shell.slices().reward.cards.len() == 4
    });
    let automatic_read = shell.slices().reward;
    let sequence = shell.slices().overlay_scan.sequence;
    element(&shell, "Scan Screen").mock_single_click(PointerEventButton::Left);
    until(&shell, "manual scan reports an overlay result", || {
        let slices = shell.slices();
        slices.overlay_scan.sequence > sequence
            && slices.overlay_scan_status.sequence == slices.overlay_scan.sequence
            && slices.overlay_scan_status.generation == slices.overlay_scan.generation
            && ui.get_overlay_scan_status() == "Relic rewards are shown in the overlay."
    });
    assert_eq!(shell.slices().reward, automatic_read);
    screenshot(
        &shell,
        "compact-automatic-desktop-read-with-manual-overlay-result",
    );
    for (name, width, height, scale) in [
        ("desktop", 1280.0, 800.0, 1.0),
        ("compact", 900.0, 560.0, 1.6),
    ] {
        size(&shell, width, height, scale);
        element(&shell, "Choice 1 · Yours");
        assert!(label(&shell, SCAN_FEEDBACK).is_none());
        for reward in REWARDS {
            let row = element(&shell, reward);
            assert!(row.absolute_position().y + row.size().height < height);
        }
        assert!(label(&shell, "OCR MODELS").is_none());
        assert!(label(&shell, "Screen read · 93% match").is_none());
        screenshot(&shell, &format!("{name}-reward-choices"));
    }
    element(&shell, "Show reader details").mock_single_click(PointerEventButton::Left);
    element(&shell, "Named in the game log");
    element(&shell, "Screen read · 93% match");
    key(&shell, Key::Return);
    assert!(label(&shell, "Screen read · 93% match").is_none());
    key(&shell, Key::Return);
    element(&shell, "Screen read · 93% match");
    screenshot(&shell, "compact-reward-evidence");

    assert!(sink.send(Observation::RewardScreen {
        event: RewardEvent::Closed,
        at: LogStamp::default()
    }));
    assert!(sink.send(Observation::Kiosk {
        event: KioskEvent::Opened,
        at: LogStamp::default()
    }));
    until(&shell, "open kiosk awaiting a read", || {
        label(&shell, "Waiting for a readable kiosk view.").is_some()
    });
    let sequence = shell.slices().overlay_scan.sequence;
    element(&shell, "Scan for in-game overlay").mock_single_click(PointerEventButton::Left);
    until(&shell, "retry from empty kiosk", || {
        shell.slices().overlay_scan.sequence > sequence
    });
    scripted.kiosk_ready.store(true, Ordering::Relaxed);
    until(&shell, "kiosk grid and basket", || {
        shell.slices().kiosk.cells.len() == 16 && shell.slices().reward.cards.is_empty()
    });
    element(&shell, "Hide reader details").mock_single_click(PointerEventButton::Left);
    for (name, width, height, scale) in [
        ("desktop", 1280.0, 800.0, 1.0),
        ("compact", 900.0, 560.0, 1.6),
    ] {
        size(&shell, width, height, scale);
        let long = element(&shell, LONG_ITEM);
        assert!(long.size().height > element(&shell, "Prime part 2").size().height);
        screenshot(&shell, &format!("{name}-kiosk"));
    }

    element(&shell, "Show reader details").mock_single_click(PointerEventButton::Left);
    let first_grid_y = element(&shell, "Ducat Kiosk").absolute_position().y;
    assert!(label(&shell, "3 × Lex Prime Receiver").is_none());
    element(&shell, SCROLL);
    key(&shell, Key::Tab);
    key(&shell, Key::End);
    let basket_y = element(&shell, "3 × Lex Prime Receiver")
        .absolute_position()
        .y;
    assert!((40.0..560.0).contains(&basket_y));
    eprintln!("compact: End brings the offscreen basket into view at y={basket_y:.1} logical px");
    screenshot(&shell, "compact-kiosk-end");
    key(&shell, Key::Home);
    assert_eq!(
        element(&shell, "Ducat Kiosk").absolute_position().y,
        first_grid_y
    );
    assert!(label(&shell, "3 × Lex Prime Receiver").is_none());

    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(400.0, 300.0),
        delta_x: 0.0,
        delta_y: -160.0,
    });
    assert!(
        label(&shell, "Ducat Kiosk")
            .is_none_or(|title| { title.absolute_position().y < first_grid_y })
    );

    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    until(
        &shell,
        "downgrade clears observed state and restores the idle view",
        || {
            ui.window().take_snapshot().unwrap();
            shell.slices().setup.mode == AccessMode::Companion
                && label(&shell, "Browse relics").is_some()
                && ui.get_game_label() == "Game status unknown"
        },
    );
    assert!(!shell.slices().health.game_presence_observed);
    assert!(shell.slices().kiosk.cells.is_empty());
    assert!(label(&shell, LONG_ITEM).is_none());
    assert!(label(&shell, "Show reader details").is_none());
    screenshot(&shell, "compact-downgraded-companion");

    ui.hide().unwrap();
    runtime.shutdown();
}
