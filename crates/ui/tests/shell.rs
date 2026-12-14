//! The shell on Slint's headless testing backend: navigation by clicks, slices reaching the
//! pages after the runtime changes, and intents' outcomes in the status line. The runtime runs
//! on its fake backends; no display server, network, keyring or game is touched. One test per
//! process because the platform can only be set once.

use crate::harness;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use i_slint_backend_testing::ElementHandle;
use platform::paths::Paths;
use runtime::access::AccessMode;
use runtime::collection::CollectionIntent;
use runtime::fake::FakeBackend;
use runtime::reward_session::{PreReadStage, ReadError, RewardBackend, RewardReader};
use runtime::{LogStamp, Observation, PlayerKey, RewardEvent, Runtime, SliceId};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model};
use std::sync::atomic::{AtomicUsize, Ordering};
use ui::PageData;
use ui::shell::{Shell, ShellOptions};
use ui::view::{About, Page};
use warframe_acquisition::MemoryAccess;

struct SoloBackend(Arc<AtomicUsize>);

impl RewardBackend for SoloBackend {
    fn open(&self) -> Result<Box<dyn RewardReader>, ReadError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(ReadError::Unavailable("test reader".into()))
    }
}

thread_local! {
    static SHELL: RefCell<Option<Shell>> = const { RefCell::new(None) };
}

const WAIT: Duration = Duration::from_secs(30);

/// Runs `f` on the UI thread (the one running the event loop) and returns its answer.
fn on_ui<T: Send + 'static>(f: impl FnOnce(&Shell) -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    slint::invoke_from_event_loop(move || {
        let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            SHELL.with(|shell| f(shell.borrow().as_ref().expect("the shell exists")))
        }));
        let _ = tx.send(answer);
    })
    .expect("the event loop is running");
    match rx.recv_timeout(WAIT).expect("the UI thread answered") {
        Ok(answer) => answer,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// Polls `check` on the UI thread until it holds.
fn until(what: &str, check: impl Fn(&Shell) -> bool + Send + Clone + 'static) {
    let start = Instant::now();
    loop {
        if on_ui(check.clone()) {
            return;
        }
        assert!(start.elapsed() < WAIT, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn figure(data: &PageData, label: &str) -> Option<String> {
    data.figures
        .iter()
        .find(|figure| figure.label == label)
        .map(|figure| figure.value.to_string())
}

fn row(data: &PageData, label: &str) -> Option<String> {
    data.sections
        .iter()
        .flat_map(|section| section.rows.iter().collect::<Vec<_>>())
        .find(|row| row.label == label)
        .map(|row| row.value.to_string())
}

fn page(shell: &Shell, page: Page) -> PageData {
    shell.page_data(page).expect("every page is built")
}

fn out_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-tests")
}

fn save_png(buffer: &slint::SharedPixelBuffer<slint::Rgba8Pixel>, name: &str) {
    if std::env::var_os("VOIDVIEW_TEST_SCREENSHOTS").is_none() {
        return;
    }
    harness::write_png(buffer, &out_dir().join(name));
}

fn screenshot(shell: &Shell, name: &str) {
    if std::env::var_os("VOIDVIEW_TEST_SCREENSHOTS").is_some() {
        save_png(&shell.window().window().take_snapshot().unwrap(), name);
    }
}

/// A click in the middle of the rail's entry `entry`.
fn click_entry(shell: &Shell, entry: usize) {
    let ui = shell.window();
    let window = ui.window();
    let position = LogicalPosition::new(
        ui.invoke_rail_centre_x(),
        ui.invoke_rail_centre_y(entry as i32),
    );
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

fn click_control(shell: &Shell, label: &str) {
    let handle = ElementHandle::find_by_accessible_label(shell.window(), label)
        .next()
        .unwrap_or_else(|| panic!("missing control {label}"));
    let p = handle.absolute_position();
    let s = handle.size();
    let position = LogicalPosition::new(p.x + s.width / 2.0, p.y + s.height / 2.0);
    let window = shell.window().window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

fn key(shell: &Shell, key: Key) {
    shell
        .window()
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    shell
        .window()
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
}

fn key_text(shell: &Shell, text: &str) {
    let window = shell.window().window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.into() });
    window.dispatch_event(WindowEvent::KeyReleased { text: text.into() });
}

fn assert_focus_ring(shell: &Shell, label: &str) {
    let handle = ElementHandle::find_by_accessible_label(shell.window(), label)
        .next()
        .unwrap_or_else(|| panic!("missing control {label}"));
    let p = handle.absolute_position();
    let size = handle.size();
    let image = shell.window().window().take_snapshot().unwrap();
    let x = (p.x + size.width / 2.0).round() as usize;
    let y = p.y.round() as usize;
    let pixel = image.as_slice()[y * image.width() as usize + x];
    assert_eq!(
        [pixel.r, pixel.g, pixel.b],
        [0xd8, 0xb0, 0x4a],
        "{label} has a visible gold focus ring"
    );
}

fn accessible_activate(shell: &Shell, label: &str) {
    ElementHandle::find_by_accessible_label(shell.window(), label)
        .next()
        .unwrap_or_else(|| panic!("missing control {label}"))
        .invoke_accessible_default_action();
}

#[test]
fn navigation_slice_delivery_and_intent_outcomes() {
    if !super::in_subprocess("shell::navigation_slice_delivery_and_intent_outcomes") {
        return;
    }
    harness::set_headless_platform(true);

    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::under(temp.path());
    let data_dir = paths.data.clone();
    std::fs::create_dir_all(&paths.config).unwrap();
    std::fs::write(paths.config.join("rounded-corners"), "1\n").unwrap();
    let corners_file = paths.config.join("rounded-corners");
    let fake = Arc::new(FakeBackend::new());
    let opens = Arc::new(AtomicUsize::new(0));
    let mut backends = fake.backends();
    backends.reward_session = Arc::new(SoloBackend(Arc::clone(&opens)));
    let runtime = Runtime::start(backends).expect("core thread");
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            paths: Some(paths),
            about: About {
                version: "test-build-id".into(),
                logs_dir: "/test/logs".into(),
                data_dir: "/test/data".into(),
                session: "test session".into(),
                ..About::default()
            },
            ..ShellOptions::default()
        },
    )
    .expect("window");
    shell.window().show().unwrap();
    SHELL.with(|slot| *slot.borrow_mut() = Some(shell));

    let driver_runtime = runtime.clone();
    let driver = std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            drive(driver_runtime, fake, data_dir, corners_file, opens)
        }));
        let _ = slint::quit_event_loop();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    });
    slint::run_event_loop().unwrap();
    driver.join().expect("the script passed");
    runtime.shutdown();
}

fn drive(
    runtime: Runtime,
    fake: Arc<FakeBackend>,
    data_dir: PathBuf,
    corners_file: PathBuf,
    opens: Arc<AtomicUsize>,
) {
    // Every page was built from the slices the runtime had already published, and the window
    // read them once at start.
    on_ui(|shell| {
        assert!(
            shell.window().get_rounded_corners(),
            "saved corners load at startup"
        );
        assert_eq!(shell.window().get_pages().row_count(), Page::ALL.len());
        assert!(shell.wakeups() >= 1);
        assert_eq!(shell.window().get_page(), 0);
        assert_eq!(shell.window().get_access_label(), "Companion access");
        assert_eq!(shell.window().get_game_label(), "Game status unknown");
        assert!(!shell.window().get_footer_visible());
        assert!(shell.window().get_state_detail().contains("GAME UNKNOWN"));
        assert_eq!(
            figure(&page(shell, Page::Diagnostics), "GAME").as_deref(),
            Some("UNKNOWN")
        );
        assert_eq!(
            figure(&page(shell, Page::Rewards), "GAME").as_deref(),
            Some("UNKNOWN")
        );
        assert!(!shell.window().get_overlay_can_scan());
        assert_eq!(
            shell.window().get_state_name().as_str(),
            "READY",
            "the local store is the only backend up"
        );
    });

    // Navigation: click every rail entry, then the page on screen is the page that was clicked.
    for entry in 0..Page::ALL.len() {
        on_ui(move |shell| click_entry(shell, entry));
        assert_eq!(
            on_ui(|shell| shell.window().get_page()),
            entry as i32,
            "rail entry {entry}"
        );
    }
    on_ui(|shell| shell.window().set_page(Page::Collection.index() as i32));

    // Collection page metadata still follows the live slice; the rail no longer shows it.
    runtime.dispatch(CollectionIntent::LoadFakeSession);
    let expected = {
        let start = Instant::now();
        loop {
            let slice = runtime.snapshot().slices.collection;
            if slice.total_entries > 0 {
                break slice;
            }
            assert!(start.elapsed() < WAIT, "the fake session never loaded");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let entries = expected.total_entries.to_string();
    until("collection page metadata to show the fake rows", {
        let entries = entries.clone();
        move |shell| page(shell, Page::Collection).badge.as_str() == entries
    });
    on_ui(move |shell| {
        assert_eq!(page(shell, Page::Collection).badge.as_str(), entries);
        assert_eq!(shell.window().get_state_name().as_str(), "DEGRADED");
        assert!(shell.slices().collection.total_entries > 0);
    });

    // The package version remains visible and the rail stays usable at minimum size.
    on_ui(|shell| {
        let window = shell.window().window();
        let previous = window.size();
        window.set_size(slint::LogicalSize::new(900.0, 560.0));
        for destination in Page::ALL {
            click_entry(shell, destination.index());
            window.take_snapshot().unwrap();
            assert_eq!(shell.window().get_page(), destination.index() as i32);
            let version = ElementHandle::find_by_accessible_label(
                shell.window(),
                &format!("Version {}", env!("CARGO_PKG_VERSION")),
            )
            .next()
            .expect("package version in the rail");
            assert!(version.absolute_position().y + version.size().height <= 560.0);
            assert!(
                shell
                    .window()
                    .invoke_rail_centre_y(destination.index() as i32)
                    < version.absolute_position().y
            );
        }
        screenshot(shell, "shell-diagnostics-minimum.png");
        click_entry(shell, Page::Setup.index());
        screenshot(shell, "shell-setup-minimum.png");
        // Tab reveals the off-screen control through its normal focus handler.
        for _ in 0..80 {
            if ElementHandle::find_by_accessible_label(shell.window(), "Rounded corners")
                .next()
                .is_some_and(|switch| (45.0..480.0).contains(&switch.absolute_position().y))
            {
                break;
            }
            key(shell, Key::Tab);
        }
        let switch = ElementHandle::find_by_accessible_label(shell.window(), "Rounded corners")
            .next()
            .expect("rounded corners switch");
        assert_eq!(switch.accessible_checked(), Some(true));
        assert!((45.0..480.0).contains(&switch.absolute_position().y));
        screenshot(shell, "corners-switch-900x560.png");
        click_control(shell, "Rounded corners");
        assert!(!shell.window().get_rounded_corners());
        key_text(shell, " ");
        assert!(
            shell.window().get_rounded_corners(),
            "Space activates focused switch"
        );
        assert_eq!(switch.accessible_checked(), Some(true));
        click_entry(shell, Page::Collection.index());
        screenshot(shell, "corners-rounded-900x560.png");
        let rounded = window.take_snapshot().unwrap();
        shell.window().invoke_rounded_corners_selected(false);
        screenshot(shell, "corners-square-900x560.png");
        let square = window.take_snapshot().unwrap();
        assert_ne!(
            rounded.as_bytes(),
            square.as_bytes(),
            "the preference changes rendered pixels"
        );
        click_entry(shell, Page::Setup.index());
        for _ in 0..80 {
            if ElementHandle::find_by_accessible_label(
                shell.window(),
                "Open Voidview source on GitHub",
            )
            .next()
            .is_some()
            {
                break;
            }
            key(shell, Key::Tab);
        }
        assert!(
            ElementHandle::find_by_accessible_label(
                shell.window(),
                "Open Voidview source on GitHub"
            )
            .next()
            .is_some()
        );
        window.set_size(previous);
    });

    assert_eq!(std::fs::read_to_string(corners_file).unwrap(), "0\n");

    // The diagnostics page counts what was delivered and names the runtime's epochs.
    let collection_epoch = runtime.snapshot().epoch(SliceId::Collection).get();
    assert!(collection_epoch >= 2, "published at start and by the load");
    on_ui(move |shell| {
        let data = page(shell, Page::Diagnostics);
        assert_eq!(row(&data, "RENDERER").as_deref(), Some("not reported"));
        for name in [
            "ITEM CATALOGUE",
            "RELICS",
            "BULK PLATINUM",
            "RIVEN EXPORT",
            "RIVEN SHEET",
            "WORLDSTATE",
        ] {
            let value = row(&data, name).expect("a dataset freshness row");
            assert!(
                value.contains("last attempt") && value.contains("last success"),
                "{value}"
            );
        }
        let line = row(&data, "COLLECTION").expect("a collection epoch row");
        assert!(line.starts_with("epoch "), "{line}");
        let shown: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        assert!(shown >= 2, "{line}");
        assert!(!line.contains("0 delivered"), "{line}");
        assert_eq!(row(&data, "BUILD").as_deref(), Some("test-build-id"));
        assert_eq!(row(&data, "LOGS").as_deref(), Some("/test/logs"));
        assert_eq!(row(&data, "DATA").as_deref(), Some("/test/data"));
        assert_eq!(row(&data, "SESSION").as_deref(), Some("test session"));
        assert!(
            data.register.contains("COLLECTION e"),
            "the register line shows epochs: {}",
            data.register
        );
    });

    // The actual diagnostics action writes a shareable file and exposes both outcomes.
    on_ui(|shell| {
        click_entry(shell, Page::Diagnostics.index());
        assert_eq!(
            row(&page(shell, Page::Diagnostics), "WAKE-UPS").unwrap(),
            shell.wakeups().to_string()
        );
        let window = shell.window().window();
        let viewport = ElementHandle::find_by_accessible_label(
            shell.window(),
            "Diagnostics. Use arrow keys, Page Up, Page Down, Home and End to scroll",
        )
        .next()
        .unwrap();
        let origin = viewport.absolute_position();
        let size = viewport.size();
        let scroll_point =
            LogicalPosition::new(origin.x + size.width / 2.0, origin.y + size.height / 2.0);
        let reveal = |label: &str, towards_top: bool| {
            for _ in 0..40 {
                window.take_snapshot().unwrap();
                let control = ElementHandle::find_by_accessible_label(shell.window(), label).next();
                let delta_y = if let Some(control) = control {
                    let p = control.absolute_position();
                    let height = control.size().height;
                    if p.y >= origin.y && p.y + height <= origin.y + size.height {
                        return;
                    }
                    if p.y < origin.y { 160.0 } else { -160.0 }
                } else if towards_top {
                    160.0
                } else {
                    -160.0
                };
                window.dispatch_event(WindowEvent::PointerScrolled {
                    position: scroll_point,
                    delta_x: 0.0,
                    delta_y,
                });
            }
            panic!("{label} did not scroll into the Diagnostics viewport");
        };
        reveal("Minimize SLICES", false);
        click_control(shell, "Show all APPLICATION");
        screenshot(shell, "shell-diagnostics-application.png");
        click_control(shell, "Show less APPLICATION");
        click_control(shell, "Minimize SLICES");
        assert!(
            ElementHandle::find_by_accessible_label(shell.window(), "Minimize BACKENDS")
                .next()
                .is_some()
        );
        reveal("Expand SLICES", false);
        click_control(shell, "Expand SLICES");
        reveal("Minimize SLICES", false);
        reveal("COLLECT REPORT", true);
        click_entry(shell, Page::Diagnostics.index());
        shell.window().window().take_snapshot().unwrap();
        key(shell, Key::Tab);
        assert_focus_ring(shell, "COLLECT REPORT");
        key(shell, Key::Return);
    });
    until("report collection success", |shell| {
        row(&page(shell, Page::Diagnostics), "LAST REPORT")
            .is_some_and(|value| value.starts_with("Saved to "))
    });
    let reports = data_dir.join("reports");
    let files: Vec<_> = std::fs::read_dir(&reports)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    let text = std::fs::read_to_string(&files[0]).unwrap();
    assert!(text.contains("\"backends\""));
    assert!(!text.contains("Fake session") && !text.contains(&data_dir.display().to_string()));
    std::fs::remove_dir_all(&reports).unwrap();
    std::fs::write(&reports, "blocked").unwrap();
    on_ui(|shell| accessible_activate(shell, "COLLECT REPORT"));
    until("report collection failure", |shell| {
        row(&page(shell, Page::Diagnostics), "LAST REPORT")
            .is_some_and(|value| value.starts_with("Failed:"))
    });
    on_ui(|shell| {
        // Restore focus to the rail and tab through the diagnostics controls.
        click_entry(shell, Page::Diagnostics.index());
        key(shell, Key::Tab);
        key(shell, Key::Tab);
        assert_focus_ring(shell, "RECHECK MODELS");
        key_text(shell, " ");
        assert_eq!(
            row(&page(shell, Page::Diagnostics), "OCR MODELS").as_deref(),
            Some("checking…")
        );
    });
    until("model preflight completion", |shell| {
        row(&page(shell, Page::Diagnostics), "OCR MODELS").is_some_and(|value| value != "checking…")
    });

    on_ui(|shell| {
        accessible_activate(shell, "RECHECK MODELS");
        assert_eq!(
            row(&page(shell, Page::Diagnostics), "OCR MODELS").as_deref(),
            Some("checking…")
        );
    });
    until("accessible model preflight completion", |shell| {
        row(&page(shell, Page::Diagnostics), "OCR MODELS").is_some_and(|value| value != "checking…")
    });

    on_ui(|shell| {
        shell
            .window()
            .set_update_status("Version 9.0.0 is available.".into());
        shell
            .window()
            .set_update_action_label("Update and restart".into());
        click_entry(shell, Page::Setup.index());
        assert!(
            ElementHandle::find_by_accessible_label(shell.window(), "Version 9.0.0 is available.")
                .next()
                .is_some()
        );
        let window = shell.window().window();
        let previous_size = window.size();
        window.set_size(slint::LogicalSize::new(900.0, 700.0));
        window.take_snapshot().unwrap();
        let button = ElementHandle::find_by_accessible_label(shell.window(), "Update and restart")
            .next()
            .expect("update action is visible on the narrow window");
        assert!(button.absolute_position().y + button.size().height <= 700.0);
        let actions = Arc::new(AtomicUsize::new(0));
        let handled = Arc::clone(&actions);
        shell.window().on_update_action(move || {
            handled.fetch_add(1, Ordering::SeqCst);
        });
        accessible_activate(shell, "Update and restart");
        assert_eq!(actions.load(Ordering::SeqCst), 1);
        shell.window().set_update_notice_version("9.0.0".into());
        let weak = shell.window().as_weak();
        shell.window().on_update_dismissed(move || {
            if let Some(window) = weak.upgrade() {
                window.set_update_dismissed_version(window.get_update_notice_version());
            }
        });
        assert!(
            ElementHandle::find_by_accessible_label(shell.window(), "Dismiss update notification")
                .next()
                .is_none()
        );
        click_entry(shell, Page::Diagnostics.index());
        assert!(
            ElementHandle::find_by_accessible_label(shell.window(), "Update and restart")
                .next()
                .is_some()
        );
        accessible_activate(shell, "Update and restart");
        assert_eq!(actions.load(Ordering::SeqCst), 2);
        accessible_activate(shell, "Dismiss update notification");
        assert_eq!(shell.window().get_update_dismissed_version(), "9.0.0");
        shell.window().set_update_notice_version("9.0.0".into());
        assert!(
            ElementHandle::find_by_accessible_label(shell.window(), "Dismiss update notification")
                .next()
                .is_none()
        );
        click_entry(shell, Page::Setup.index());
        assert!(
            ElementHandle::find_by_accessible_label(shell.window(), "Update and restart")
                .next()
                .is_some()
        );
        shell.window().set_update_notice_version("9.1.0".into());
        click_entry(shell, Page::Diagnostics.index());
        assert!(
            ElementHandle::find_by_accessible_label(shell.window(), "Dismiss update notification")
                .next()
                .is_some()
        );
        shell.window().set_update_notice_version("".into());
        shell.window().set_update_status("".into());
        shell.window().set_update_action_label("".into());
        window.set_size(previous_size);
        click_entry(shell, Page::Diagnostics.index());
    });

    // An intent is fire-and-forget; its outcome comes back through the slices' wake-up.
    on_ui(|shell| {
        shell
            .window()
            .invoke_page_action(Page::Setup.index() as i32)
    });
    until("the recheck outcome in the status line", |shell| {
        shell
            .window()
            .get_footer_left()
            .contains("RECHECK MEMORY ACCESS: done")
    });

    // Selection is a draft, including keyboard navigation, until explicitly confirmed.
    on_ui(|shell| {
        shell.window().set_page(Page::Setup.index() as i32);
        shell.window().window().take_snapshot().unwrap();
        click_control(shell, "COMPANION");
        key(shell, Key::RightArrow);
        key(shell, Key::RightArrow);
        assert_eq!(shell.window().get_setup_selected(), 2);
        assert_eq!(shell.window().get_setup_effective(), 0);
        assert!(!shell.window().get_setup_configured());
        assert!(
            shell
                .window()
                .get_setup_review()
                .contains("read-only process memory")
        );
    });
    fake.fail_saves(true);
    on_ui(|shell| click_control(shell, "Switch to Full"));
    until("failed upgrade", |shell| {
        shell.window().get_setup_result().contains("failed")
    });
    on_ui(|shell| assert_eq!(shell.window().get_setup_result_target(), 1));
    assert_eq!(runtime.snapshot().slices.setup.mode, AccessMode::Companion);
    assert!(!runtime.snapshot().slices.setup.configured);
    fake.fail_saves(false);
    fake.set_memory_access(MemoryAccess::Denied { scope: Some(1) });
    on_ui(|shell| click_control(shell, "Switch to Full"));
    until("Full mode and memory guidance", |shell| {
        shell.window().get_setup_effective() == 2
            && row(&page(shell, Page::Setup), "FIX 1").is_some()
    });
    on_ui(|shell| {
        let window = shell.window().window();
        let previous = window.size();
        window.set_size(slint::LogicalSize::new(900.0, 560.0));
        shell
            .window()
            .set_update_status("A new version is available.".into());
        shell.window().set_update_action_label("View update".into());
        window.take_snapshot().unwrap();
        for label in ["View update", "COMPANION", "OVERLAY", "FULL"] {
            let control = ElementHandle::find_by_accessible_label(shell.window(), label)
                .next()
                .unwrap();
            let position = control.absolute_position();
            assert!(
                position.y >= 45.0 && position.y + control.size().height <= 520.0,
                "{label}"
            );
        }
        click_control(shell, "COMPANION");
        window.take_snapshot().unwrap();
        assert_eq!(shell.window().get_setup_effective(), 2);
        assert_eq!(shell.window().get_setup_selected(), 0);
        let confirm =
            ElementHandle::find_by_accessible_label(shell.window(), "Switch to Companion")
                .next()
                .unwrap();
        let position = confirm.absolute_position();
        assert!(position.y >= 45.0 && position.y + confirm.size().height <= 520.0);
        let review = ElementHandle::find_by_accessible_label(
            shell.window(),
            shell.window().get_setup_review().as_str(),
        )
        .next()
        .unwrap();
        let position = review.absolute_position();
        assert!(position.y >= 45.0 && position.y + review.size().height <= 520.0);
        assert!(review.size().height <= 40.0);
        click_control(shell, "FULL");
        shell.window().set_update_status("".into());
        shell.window().set_update_action_label("".into());
        window.set_size(previous);
    });
    fake.fail_saves(true);
    on_ui(|shell| shell.window().invoke_setup_riven_overlay_changed(false));
    until("failed overlay save", |shell| {
        shell.window().get_setup_result_target() == 3
            && shell.window().get_setup_result().contains("failed")
    });
    on_ui(|shell| assert!(shell.window().get_setup_riven_overlay()));
    on_ui(|shell| shell.window().invoke_setup_mastery_changed(false));
    until("failed mastery save", |shell| {
        shell.window().get_setup_result_target() == 6
            && shell.window().get_setup_result().contains("failed")
    });
    on_ui(|shell| assert!(shell.window().get_setup_mastery()));
    fake.fail_saves(false);
    on_ui(|shell| shell.window().invoke_setup_riven_overlay_changed(false));
    until("saved overlay", |shell| {
        shell.window().get_setup_result_target() == 3
            && shell.window().get_setup_result().contains("done")
            && !shell.window().get_setup_riven_overlay()
    });
    on_ui(|shell| shell.window().invoke_setup_riven_overlay_changed(true));
    until("restored overlay", |shell| {
        shell.window().get_setup_riven_overlay()
    });
    on_ui(|shell| {
        assert_eq!(shell.window().get_access_label(), "Full access");
        for (width, height, scale) in [(1280.0, 800.0, 1.0), (900.0, 560.0, 1.6)] {
            let window = shell.window().window();
            window.dispatch_event(WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
            window.set_size(slint::PhysicalSize::new(
                (width * scale) as u32,
                (height * scale) as u32,
            ));
            window.dispatch_event(WindowEvent::Resized {
                size: slint::LogicalSize::new(width, height),
            });
            window.take_snapshot().unwrap();
            let button = ElementHandle::find_by_accessible_label(shell.window(), "Scan Screen")
                .next()
                .unwrap();
            let position = button.absolute_position();
            let size = button.size();
            window.dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(
                    position.x + size.width / 2.0,
                    position.y + size.height / 2.0,
                ),
            });
            assert!(shell.window().get_scan_explanation_visible());
            window.take_snapshot().unwrap();
            let tip = ElementHandle::find_by_accessible_label(shell.window(), "Scan availability")
                .next()
                .unwrap();
            let single_line_height = tip.size().height;
            assert!(
                (30.0..=36.0).contains(&single_line_height),
                "single line tooltip height: {single_line_height}"
            );
            key(shell, Key::Escape);
            assert!(
                !shell.window().get_scan_explanation_visible(),
                "Escape dismisses while hovered"
            );
            window.dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(500.0, 100.0),
            });
            window.dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(
                    position.x + size.width / 2.0,
                    position.y + size.height / 2.0,
                ),
            });
            assert!(
                shell.window().get_scan_explanation_visible(),
                "returning the pointer rearms the explanation"
            );
            let status = shell.window().get_overlay_scan_status();
            shell.window().set_overlay_scan_status("A longer explanation about scan availability that wraps across multiple lines while remaining readable in the tooltip.".into());
            window.take_snapshot().unwrap();
            let tip = ElementHandle::find_by_accessible_label(shell.window(), "Scan availability")
                .next()
                .unwrap();
            assert!(
                tip.size().height > single_line_height,
                "wrapped text increases tooltip height"
            );
            assert!(tip.size().width <= 320.0);
            shell.window().set_overlay_scan_status(status);
            screenshot(
                shell,
                if width == 900.0 {
                    "shell-header-900.png"
                } else {
                    "shell-header-1280.png"
                },
            );
            let mut previous_right = 0.0;
            for label in [
                "Full access".to_owned(),
                "Game status unknown".to_owned(),
                format!(
                    "Data freshness, {}",
                    shell.window().get_freshness_overall_status()
                ),
                "Scan Screen".to_owned(),
                "Minimize".to_owned(),
                "Maximize".to_owned(),
                "Close".to_owned(),
            ] {
                let handle = ElementHandle::find_by_accessible_label(shell.window(), &label)
                    .next()
                    .unwrap_or_else(|| panic!("missing {label}"));
                let pos = handle.absolute_position();
                let size = handle.size();
                assert!(
                    pos.x >= previous_right && pos.x + size.width <= width,
                    "{label} clipped or overlapping at {width}: {pos:?} {size:?}"
                );
                previous_right = pos.x + size.width;
            }
        }
        let window = shell.window().window();
        window.dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(500.0, 100.0),
        });
        window.dispatch_event(WindowEvent::PointerPressed {
            position: LogicalPosition::new(500.0, 100.0),
            button: PointerEventButton::Left,
        });
        window.dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(500.0, 100.0),
            button: PointerEventButton::Left,
        });
        assert!(
            !shell.window().get_shell_capture_focused(),
            "blank clicks must not focus the shell capture wrapper"
        );
        let mut scan_visits = 0;
        for _ in 0..100 {
            key(shell, Key::Tab);
            assert!(
                !shell.window().get_shell_capture_focused(),
                "the shell capture wrapper must not be a tab stop"
            );
            if shell.window().get_scan_explanation_visible() {
                scan_visits += 1;
            }
        }
        assert!(
            scan_visits >= 2,
            "Tab traversed the controls more than once"
        );
        for _ in 0..50 {
            if shell.window().get_scan_explanation_visible() {
                break;
            }
            key(shell, Key::Tab);
        }
        assert!(
            shell.window().get_scan_explanation_visible(),
            "keyboard can reach the scan explanation"
        );
        key(shell, Key::Escape);
        assert!(
            !shell.window().get_scan_explanation_visible(),
            "Escape dismisses while focused"
        );
        let sequence = shell.slices().overlay_scan.sequence;
        key(shell, Key::Return);
        key_text(shell, " ");
        assert!(!shell.window().get_scan_explanation_visible());
        assert_eq!(shell.slices().overlay_scan.sequence, sequence);
        key(shell, Key::Tab);
        key(shell, Key::Backtab);
        assert!(
            shell.window().get_scan_explanation_visible(),
            "returning focus rearms the explanation"
        );
        let data = page(shell, Page::Setup);
        assert!(row(&data, "FIX 1").unwrap().contains("Steam"));
        assert!(row(&data, "TRADE-OFF").unwrap().contains("ptrace_scope=0"));
        assert!(
            row(&data, "STEAM LAUNCH OPTIONS")
                .unwrap()
                .contains("PROTON_LOG=1 %command%")
        );
        assert!(row(&data, "CAPTURE STATUS").is_some());
        shell.window().invoke_setup_select(1);
        assert!(
            shell
                .window()
                .get_setup_review()
                .contains("hides ownership")
        );
    });
    fake.set_memory_access(MemoryAccess::Granted { scope: Some(1) });
    on_ui(|shell| shell.window().invoke_setup_recheck());
    until("memory recheck", |shell| {
        shell.window().get_setup_result_target() == 2
            && row(&page(shell, Page::Setup), "MEMORY ACCESS")
                .is_some_and(|text| text.contains("READY"))
    });
    fake.fail_saves(true);
    on_ui(|shell| {
        assert_eq!(
            shell.window().get_setup_selected(),
            1,
            "recheck keeps the draft"
        );
        assert!(row(&page(shell, Page::Setup), "FIX 1").is_none());
        shell.window().invoke_setup_confirm();
    });
    until("failed downgrade", |shell| {
        shell.window().get_setup_effective() == 1
            && shell.window().get_setup_result().contains("failed")
    });
    on_ui(|shell| {
        assert!(
            row(&page(shell, Page::Setup), "NOTE")
                .unwrap()
                .contains("not saved")
        );
        assert!(shell.window().get_setup_can_confirm());
    });
    fake.fail_saves(false);
    on_ui(|shell| shell.window().invoke_setup_confirm());
    until("downgrade saved on retry", |shell| {
        shell.window().get_setup_result().contains("done")
            && row(&page(shell, Page::Setup), "NOTE").is_none()
    });
    // A mode change and a monitor observation reach their pages.
    until("the setup page to show the new mode", |shell| {
        figure(&page(shell, Page::Setup), "ACCESS MODE").as_deref() == Some("OVERLAY")
            && row(&page(shell, Page::Setup), "CAPTURE THE SCREEN").as_deref() == Some("yes")
    });
    let start = Instant::now();
    let sink = loop {
        let sinks = fake.monitor_sinks();
        if sinks.len() >= 2 {
            break sinks.last().unwrap().clone();
        }
        assert!(start.elapsed() < WAIT, "the monitor never started");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(sink.send(Observation::GameProcess { running: true }));
    until("the game to show as running", |shell| {
        figure(&page(shell, Page::Rewards), "GAME").as_deref() == Some("RUNNING")
            && shell.window().get_state_detail().contains("GAME RUNNING")
    });
    on_ui(|shell| {
        assert_eq!(shell.window().get_game_label(), "Game running");
        assert!(shell.window().get_overlay_can_scan());
        click_control(shell, "Scan Screen");
    });
    until("unavailable overlay actor feedback", |shell| {
        shell
            .window()
            .get_footer_left()
            .contains("SCREEN SCAN: failed")
            && shell
                .window()
                .get_footer_left()
                .contains("overlay is not ready")
    });
    // The runtime marks a solo screen with typed evidence: it is not a failed read.
    assert!(sink.send(Observation::RewardScreen {
        event: RewardEvent::Choices {
            expected_choices: 1,
            local_reward_path: None
        },
        at: LogStamp::default(),
    }));
    until("solo reward status", |shell| {
        row(&page(shell, Page::Rewards), "STATUS")
            .is_some_and(|value| value.contains("solo reward screen"))
    });
    on_ui(|shell| {
        let slice = shell.slices().reward;
        assert_eq!(
            slice.read_progress.as_ref().unwrap().snapshot().stage,
            PreReadStage::Solo
        );
        assert!(
            !row(&page(shell, Page::Rewards), "STATUS")
                .unwrap()
                .contains("could not")
        );
    });
    assert_eq!(opens.load(Ordering::SeqCst), 0);
    assert!(sink.send(Observation::RewardScreen {
        event: RewardEvent::Closed,
        at: LogStamp::default()
    }));
    let player = PlayerKey::new("fixture-player");
    assert!(sink.send(Observation::RewardScreen {
        event: RewardEvent::ResponsesComplete {
            responders: vec![player.clone()],
            screen_order: vec![player],
            local_reward_path: None,
            local_player: None,
        },
        at: LogStamp::default(),
    }));
    until("solo roster status", |shell| {
        let reward = shell.slices().reward;
        reward.phase == runtime::reward_session::RewardPhase::Unread
            && reward.expected_cards.is_none()
            && reward
                .read_progress
                .as_ref()
                .is_some_and(|progress| progress.snapshot().stage == PreReadStage::Solo)
            && row(&page(shell, Page::Rewards), "STATUS")
                .is_some_and(|value| value.contains("solo reward screen"))
    });
    assert_eq!(opens.load(Ordering::SeqCst), 0);
    assert!(sink.send(Observation::RewardScreen {
        event: RewardEvent::Closed,
        at: LogStamp::default()
    }));
    assert!(sink.send(Observation::RewardScreen {
        event: RewardEvent::Choices {
            expected_choices: 2,
            local_reward_path: None
        },
        at: LogStamp::default(),
    }));
    until("failed non-solo status", |shell| {
        row(&page(shell, Page::Rewards), "STATUS")
            .is_some_and(|value| value.contains("could not be read"))
    });
    on_ui(|shell| {
        let slice = shell.slices().reward;
        assert_eq!(
            slice.read_progress.as_ref().unwrap().snapshot().stage,
            PreReadStage::NoCatalogue
        );
    });

    on_ui(|shell| {
        shell.window().set_page(Page::Rewards.index() as i32);
        screenshot(shell, "shell-rewards.png");
        shell.window().set_page(Page::Setup.index() as i32);
        screenshot(shell, "shell-setup.png");
        shell.window().set_page(Page::Diagnostics.index() as i32);
        screenshot(shell, "shell-diagnostics.png");
        shell.window().set_page(Page::Collection.index() as i32);
        screenshot(shell, "shell-collection.png");
    });

    // A scale change reaches Diagnostics without a restart.
    on_ui(|shell| {
        let window = shell.window().window();
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.6 });
        // The testing window converts sizes at scale 1: record the physical size, then
        // announce the logical one, as a real backend does.
        window.set_size(slint::PhysicalSize::new(1888, 1216));
        window.dispatch_event(WindowEvent::Resized {
            size: slint::LogicalSize::new(1180.0, 760.0),
        });
        // Change handlers run after layout.
        window.take_snapshot().unwrap();
        screenshot(shell, "shell-diagnostics-1.6.png");
    });
    until("the scale factor in Diagnostics", |shell| {
        row(&page(shell, Page::Diagnostics), "SCALE FACTOR").as_deref() == Some("1.60")
    });

    on_ui(|_| {
        let _ = slint::quit_event_loop();
    });
}
