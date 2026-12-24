//! Hover, keyboard, and minimum-size layout of the shared freshness panel.
use crate::harness;
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use runtime::{
    Observation, Runtime,
    access::{AccessIntent, AccessMode, PersistedSetup, Preferences},
    collection::{CollectionIntent, fake_session},
    fake::FakeBackend,
};
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, PhysicalSize, VecModel,
    platform::{Key, PointerEventButton, WindowEvent},
};
use std::{cell::Cell, path::Path, rc::Rc, sync::Arc, time::Duration};
use ui::{
    FreshnessIndicator, FreshnessTone,
    shell::{Shell, ShellOptions},
    view::Page,
};

fn capture(shell: &Shell, name: &str) {
    if !harness::screenshots_enabled() {
        return;
    }
    let image = shell.window().window().take_snapshot().unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-tests");
    harness::write_png(&image, &dir.join(name));
}

fn move_pointer(shell: &Shell, position: LogicalPosition) {
    shell
        .window()
        .window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    shell.window().window().take_snapshot().unwrap();
}
fn click(shell: &Shell, position: LogicalPosition) {
    let window = shell.window().window();
    window.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    window.take_snapshot().unwrap();
}
fn key(shell: &Shell, key: Key) {
    let window = shell.window().window();
    window.dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    window.dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    window.take_snapshot().unwrap();
}

fn row_description(label: &str, status: &str, source: &str, coverage: &str, age: &str) -> String {
    let coverage = if coverage.is_empty() {
        String::new()
    } else {
        format!(", {coverage}")
    };
    let age = if age.is_empty() {
        if label == "Inventory" {
            "Scan time unknown".to_owned()
        } else {
            "Fetch time unknown".to_owned()
        }
    } else if label == "Inventory" {
        format!("Scanned {age}")
    } else {
        format!("Fetched {age}")
    };
    format!("{label}, {status}{coverage}, {age}, {source}")
}

fn wait_for<T>(shell: &Shell, condition: impl Fn() -> Option<T>) -> T {
    let start = std::time::Instant::now();
    loop {
        shell.pump();
        if let Some(result) = condition() {
            return result;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn check_game_transitions(shell: &Shell, runtime: &Runtime, fake: &FakeBackend) {
    // The restarted monitor registers its sink on its own thread, after the access mode is shown.
    // Until then the last sink belongs to the retired monitor and refuses observations.
    let sink = wait_for(shell, || {
        let sink = fake.monitor_sinks().pop()?;
        sink.send(Observation::GameProcess { running: true })
            .then_some(sink)
    });
    let ui = shell.window();
    let inventory = || ui.get_freshness_indicators().row_data(0).unwrap();
    let status = |label: &str| (inventory().status == label).then_some(());

    wait_for(shell, || shell.slices().health.game_running.then_some(()));
    runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_for(shell, || status("Live"));

    assert!(sink.send(Observation::GameProcess { running: false }));
    wait_for(shell, || status("Stale snapshot"));
    assert_eq!(inventory().source, "Account snapshot");
    assert!(!inventory().age.is_empty());

    assert!(sink.send(Observation::GameProcess { running: true }));
    wait_for(shell, || shell.slices().health.game_running.then_some(()));
    assert_eq!(inventory().status, "Stale snapshot");
    runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_for(shell, || status("Live"));
}

#[test]
fn freshness_control_opens_on_hover_and_supports_pinning() {
    harness::set_headless_platform(false);
    let fake = Arc::new(FakeBackend::new().with_setup(PersistedSetup {
        mode: AccessMode::Full,
        preferences: Preferences::default(),
    }));
    fake.set_game_read(fake_session::inventory());
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Timers,
            ..ShellOptions::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    ui.show().unwrap();
    assert_eq!(ui.get_page(), Page::Timers.index() as i32);
    wait_for(&shell, || ui.get_collection_refresh_enabled().then_some(()));
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    wait_for(&shell, || {
        (!ui.get_collection_refresh_enabled()).then_some(())
    });
    assert_eq!(ui.get_page(), Page::Timers.index() as i32);
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Full));
    wait_for(&shell, || ui.get_collection_refresh_enabled().then_some(()));
    assert_eq!(ui.get_page(), Page::Timers.index() as i32);
    check_game_transitions(&shell, &runtime, &fake);
    let inventory_calls = Rc::new(Cell::new(0));
    let item_calls = Rc::new(Cell::new(0));
    let calls = inventory_calls.clone();
    ui.on_collection_refresh(move || calls.set(calls.get() + 1));
    let calls = item_calls.clone();
    ui.on_collection_mastery_action_clicked(move |action| {
        if action == ui::MasteryAction::RefreshData {
            calls.set(calls.get() + 1);
        }
    });
    for page in [Page::Collection, Page::Foundry] {
        ui.set_page(page.index() as i32);
        ui.window().take_snapshot().unwrap();
        for label in [
            "REFRESH INVENTORY",
            "REFRESH ITEM DATA",
            "OPEN SETTINGS",
            "Refresh inventory",
            "Refresh item data",
            "Open settings",
        ] {
            assert!(
                ElementHandle::find_by_accessible_label(ui, label)
                    .next()
                    .is_none(),
                "duplicate {label}"
            );
        }
    }
    // The synthetic rows below must survive the scale event's normal runtime refresh.
    let scale = Rc::new(Cell::new(0.0));
    let observed_scale = scale.clone();
    ui.on_scale_changed(move |value| observed_scale.set(value));
    let fixtures = [
        (
            "Inventory",
            "Saved",
            "Account snapshot",
            "",
            "2h ago",
            FreshnessTone::Saved,
        ),
        (
            "Items",
            "Fresh",
            "WFCD items",
            "",
            "4h ago",
            FreshnessTone::Fresh,
        ),
        (
            "Relics",
            "Stale",
            "WFCD pinned Relics catalogue",
            "Snapshot 2026-11-01",
            "8d ago",
            FreshnessTone::Stale,
        ),
        (
            "Bulk prices",
            "Failed · cached",
            "relics.run warframe.market dump",
            "Prices cover 2026-11-27",
            "2d ago",
            FreshnessTone::RetainedFailure,
        ),
        (
            "Riven export",
            "Refreshing",
            "DE Public Export",
            "Upgrades 2026-11-20, weapons 2026-11-21",
            "3h ago",
            FreshnessTone::Refreshing,
        ),
        (
            "Riven sheet",
            "Unavailable",
            "44bananas community sheet",
            "",
            "",
            FreshnessTone::Unavailable,
        ),
        (
            "Worldstate",
            "Fresh",
            "DE worldState.php",
            "Payload 2026-11-29 12:00:00 UTC",
            "35s ago",
            FreshnessTone::Fresh,
        ),
    ];
    let rows = fixtures
        .iter()
        .map(
            |(label, status, source, coverage, age, tone)| FreshnessIndicator {
                label: (*label).into(),
                status: (*status).into(),
                source: (*source).into(),
                coverage: (*coverage).into(),
                age: (*age).into(),
                tone: *tone,
            },
        )
        .collect::<Vec<_>>();
    ui.set_freshness_indicators(ModelRc::new(VecModel::from(rows)));
    ui.set_freshness_overall_status("Attention".into());
    ui.set_freshness_overall_tone(FreshnessTone::Stale);
    capture(&shell, "freshness-closed-900.png");
    assert!(!ui.get_freshness_open());
    let button = ElementHandle::find_by_accessible_label(ui, "Data freshness, Attention")
        .next()
        .unwrap();
    assert_eq!(button.accessible_expanded(), Some(false));
    for _ in 0..64 {
        if ui.get_freshness_focused() {
            break;
        }
        key(&shell, Key::Tab);
    }
    assert!(
        ui.get_freshness_focused(),
        "freshness control is reachable by Tab"
    );
    key(&shell, Key::Return);
    assert!(ui.get_freshness_open(), "keyboard opens the panel");
    key(&shell, Key::Escape);
    assert!(!ui.get_freshness_open());
    let origin = button.absolute_position();
    let size = button.size();
    assert!(
        (origin.y - 6.0).abs() < 1.0,
        "freshness control is centered in the title bar"
    );
    let chip = LogicalPosition::new(origin.x + size.width / 2.0, origin.y + size.height / 2.0);
    assert!(origin.x >= 0.0 && origin.x + size.width <= 900.0 && origin.y + size.height <= 40.0);
    for label in ["Minimize", "Maximize", "Close"] {
        let control = ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap();
        assert!(control.absolute_position().x + control.size().width <= 900.0);
    }
    move_pointer(&shell, chip);
    assert!(ui.get_freshness_open());
    assert_eq!(button.accessible_expanded(), Some(true));
    capture(&shell, "freshness-open-900.png");
    let panel = ElementHandle::find_by_accessible_label(ui, "Data freshness details")
        .next()
        .unwrap();
    let origin = panel.absolute_position();
    let size = panel.size();
    assert!(origin.x >= 0.0 && origin.x + size.width <= 900.0 && origin.y + size.height <= 560.0);
    for (label, status, source, coverage, age, _) in fixtures {
        let description = row_description(label, status, source, coverage, age);
        let row = ElementHandle::find_by_accessible_label(ui, &description)
            .next()
            .unwrap();
        let pos = row.absolute_position();
        assert!(
            pos.y >= origin.y && pos.y + row.size().height <= origin.y + size.height,
            "{label}"
        );
    }
    move_pointer(&shell, LogicalPosition::new(chip.x, 37.0));
    mock_elapsed_time(Duration::from_millis(250));
    ui.window().take_snapshot().unwrap();
    assert!(
        ui.get_freshness_open(),
        "hover remains open in the gap above the panel"
    );
    move_pointer(&shell, LogicalPosition::new(chip.x, origin.y + 8.0));
    mock_elapsed_time(Duration::from_millis(250));
    ui.window().take_snapshot().unwrap();
    assert!(ui.get_freshness_open(), "hover crossing stays open");
    let inventory_action = ElementHandle::find_by_accessible_label(ui, "Refresh inventory")
        .next()
        .unwrap();
    let inventory_pos = inventory_action.absolute_position();
    let inventory_target = LogicalPosition::new(
        inventory_pos.x + inventory_action.size().width / 2.0,
        inventory_pos.y + inventory_action.size().height / 2.0,
    );
    ui.set_collection_refresh_enabled(false);
    click(&shell, inventory_target);
    assert_eq!(
        inventory_calls.get(),
        0,
        "disabled inventory cannot refresh"
    );
    ui.set_collection_refresh_enabled(true);
    move_pointer(&shell, inventory_target);
    mock_elapsed_time(Duration::from_millis(250));
    ui.window().take_snapshot().unwrap();
    assert!(ui.get_freshness_open(), "pointer reaches inventory action");
    let action = ElementHandle::find_by_accessible_label(ui, "Refresh item data")
        .next()
        .unwrap();
    let pos = action.absolute_position();
    let target = LogicalPosition::new(
        pos.x + action.size().width / 2.0,
        pos.y + action.size().height / 2.0,
    );
    move_pointer(&shell, target);
    mock_elapsed_time(Duration::from_millis(250));
    ui.window().take_snapshot().unwrap();
    assert!(
        ui.get_freshness_open(),
        "pointer can traverse into an action"
    );
    click(&shell, target);
    assert_eq!(item_calls.get(), 1);
    move_pointer(&shell, LogicalPosition::new(80.0, 500.0));
    mock_elapsed_time(Duration::from_millis(250));
    ui.window().take_snapshot().unwrap();
    assert!(!ui.get_freshness_open());
    move_pointer(&shell, chip);
    click(&shell, chip);
    move_pointer(&shell, LogicalPosition::new(80.0, 500.0));
    mock_elapsed_time(Duration::from_millis(250));
    ui.window().take_snapshot().unwrap();
    assert!(ui.get_freshness_open(), "click pins the panel");
    key(&shell, Key::Escape);
    assert!(!ui.get_freshness_open());
    key(&shell, Key::Return);
    assert!(ui.get_freshness_open(), "Enter pins the panel");
    key(&shell, Key::Return);
    assert!(!ui.get_freshness_open(), "Enter toggles the panel");
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: " ".into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: " ".into() });
    ui.window().take_snapshot().unwrap();
    assert!(ui.get_freshness_open(), "Space pins the panel");
    ui.set_collection_refresh_enabled(true);
    key(&shell, Key::Tab);
    assert!(ui.get_freshness_open(), "Tab enters the pinned panel");
    key(&shell, Key::Return);
    assert_eq!(
        inventory_calls.get(),
        1,
        "keyboard activates inventory refresh"
    );
    key(&shell, Key::Tab);
    key(&shell, Key::Return);
    assert_eq!(item_calls.get(), 2, "keyboard activates item data refresh");
    key(&shell, Key::Tab);
    mock_elapsed_time(Duration::from_millis(10));
    ui.window().take_snapshot().unwrap();
    assert!(
        !ui.get_freshness_open(),
        "Tab leaving the group dismisses it"
    );
    click(&shell, chip);
    key(&shell, Key::Tab);
    key(&shell, Key::Escape);
    assert!(!ui.get_freshness_open(), "Escape dismisses from an action");
    click(&shell, chip);
    key(&shell, Key::Backtab);
    mock_elapsed_time(Duration::from_millis(10));
    ui.window().take_snapshot().unwrap();
    assert!(
        !ui.get_freshness_open(),
        "Shift+Tab leaving the chip dismisses it"
    );
    move_pointer(&shell, chip);
    click(&shell, chip);
    click(&shell, LogicalPosition::new(80.0, 500.0));
    assert!(
        !ui.get_freshness_open(),
        "outside click dismisses the panel"
    );
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.6 });
    ui.window().set_size(PhysicalSize::new(1440, 896));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    capture(&shell, "freshness-closed-1.6.png");
    let button = ElementHandle::find_by_accessible_label(ui, "Data freshness, Attention")
        .next()
        .unwrap();
    let origin = button.absolute_position();
    move_pointer(
        &shell,
        LogicalPosition::new(
            origin.x + button.size().width / 2.0,
            origin.y + button.size().height / 2.0,
        ),
    );
    assert!(ui.get_freshness_open());
    assert!((scale.get() - 1.6_f32).abs() < f32::EPSILON);
    capture(&shell, "freshness-open-1.6.png");
    let panel = ElementHandle::find_by_accessible_label(ui, "Data freshness details")
        .next()
        .unwrap();
    let pos = panel.absolute_position();
    assert!(
        pos.x >= 0.0 && pos.x + panel.size().width <= 900.0 && pos.y + panel.size().height <= 560.0
    );
    for (label, status, source, coverage, age, _) in fixtures {
        let description = row_description(label, status, source, coverage, age);
        let row = ElementHandle::find_by_accessible_label(ui, &description)
            .next()
            .unwrap();
        let row_pos = row.absolute_position();
        assert!(
            row_pos.y >= pos.y && row_pos.y + row.size().height <= pos.y + panel.size().height,
            "{label} at 1.6 scale"
        );
    }
    ui.set_freshness_overall_status("Saved".into());
    ui.set_freshness_overall_tone(FreshnessTone::Saved);
    capture(&shell, "freshness-saved-1.6.png");
    let chip = ElementHandle::find_by_accessible_label(ui, "Data freshness, Saved")
        .next()
        .unwrap();
    assert!(chip.absolute_position().x + chip.size().width <= 900.0);
    let image = ui.window().take_snapshot().unwrap();
    assert!(
        image
            .as_bytes()
            .as_chunks::<4>()
            .0
            .contains(&[0xaa, 0xb7, 0xe1, 0xff]),
        "saved inventory uses its own cool status color"
    );
    ui.set_freshness_overall_status("Public only".into());
    ui.set_freshness_overall_tone(FreshnessTone::Unavailable);
    capture(&shell, "freshness-public-only-1.6.png");
    assert_eq!(ui.get_freshness_indicators().row_count(), 7);
    ui.hide().unwrap();
    runtime.shutdown();
}
