//! Storage confirmations use fake backends and an isolated profile.
use std::sync::Arc;

use i_slint_backend_testing::{ElementHandle, TestingBackend, TestingBackendOptions};
use platform::paths::Paths;
use runtime::{Runtime, fake::FakeBackend};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, PhysicalSize};
use ui::{
    shell::{Shell, ShellOptions},
    view::Page,
};

fn click(ui: &ui::MainWindow, label: &str) {
    ui.window().take_snapshot().unwrap();
    ElementHandle::find_by_accessible_label(ui, label)
        .next()
        .unwrap_or_else(|| panic!("missing {label}"))
        .invoke_accessible_default_action();
}

fn reveal_storage(ui: &ui::MainWindow) {
    for _ in 0..20 {
        if ElementHandle::find_by_accessible_label(ui, "CLEAR DATA")
            .next()
            .is_some()
        {
            break;
        }
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(500.0, 300.0),
            delta_x: 0.0,
            delta_y: -120.0,
        });
        ui.window().take_snapshot().unwrap();
    }
}

fn key(ui: &ui::MainWindow, key: Key) {
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
}

#[test]
fn storage_actions_require_confirmation_and_support_escape() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::under(temp.path());
    paths.ensure().unwrap();
    std::fs::write(paths.setup_file(), "unchanged").unwrap();
    let runtime = Runtime::start(Arc::new(FakeBackend::new()).backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Setup,
            paths: Some(paths.clone()),
            allow_storage_clear: true,
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.show().unwrap();
    ui.window().take_snapshot().unwrap();
    reveal_storage(ui);
    click(ui, "CLEAR DATA");
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(ui, "CLEAR AND CLOSE")
            .next()
            .is_some()
    );
    click(ui, "CANCEL");
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(ui, "CLEAR AND CLOSE")
            .next()
            .is_none()
    );
    assert!(paths.setup_file().is_file());
    click(ui, "CLEAR CACHE");
    key(ui, Key::Escape);
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(ui, "CLEAR AND CLOSE")
            .next()
            .is_none()
    );
    assert!(paths.setup_file().is_file());
    // Escape returns focus to the initiating action. Enter reopens the same dialog, and its
    // initial focus is the safe Cancel action rather than Clear and Close.
    key(ui, Key::Return);
    assert!(
        ElementHandle::find_by_accessible_label(ui, "CLEAR AND CLOSE")
            .next()
            .is_some()
    );
    key(ui, Key::Return);
    assert!(
        ElementHandle::find_by_accessible_label(ui, "CLEAR AND CLOSE")
            .next()
            .is_none()
    );
    assert!(ui.window().is_visible());
    assert!(paths.setup_file().is_file());
    click(ui, "CLEAR DATA");
    click(ui, "CLEAR AND CLOSE");
    assert!(!ui.window().is_visible());
    assert!(paths.setup_file().is_file());
    drop(shell);
    runtime.shutdown();

    // A fake session cannot request clearing even if the callback is invoked directly.
    let runtime = Runtime::start(Arc::new(FakeBackend::new()).backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Setup,
            paths: Some(paths.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    shell.window().show().unwrap();
    shell.window().invoke_setup_clear_storage(1);
    assert!(shell.window().window().is_visible());
    drop(shell);
    runtime.shutdown();

    let runtime = Runtime::start(Arc::new(FakeBackend::new()).backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Setup,
            paths: Some(paths.clone()),
            allow_storage_clear: true,
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.show().unwrap();
    ui.window().take_snapshot().unwrap();
    reveal_storage(ui);
    click(ui, "CLEAR CACHE");
    click(ui, "CLEAR AND CLOSE");
    assert!(!ui.window().is_visible());
    assert!(paths.setup_file().is_file());
    drop(shell);
    runtime.shutdown();
}
