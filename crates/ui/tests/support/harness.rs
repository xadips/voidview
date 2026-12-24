//! Helpers shared by the headless UI tests: the testing platform, polling, input and PNG output.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use i_slint_backend_testing::{ElementHandle, TestingBackend, TestingBackendOptions};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Rgba8Pixel, SharedPixelBuffer, SharedString};
use ui::shell::Shell;

// The guard opens the gate before the runtime is dropped, including during unwinding.
#[derive(Default)]
pub(crate) struct RequestGate {
    closed: Mutex<bool>,
    changed: Condvar,
}

impl RequestGate {
    pub(crate) fn close(&self) -> RequestGateGuard<'_> {
        *self.closed.lock().unwrap() = true;
        RequestGateGuard(self)
    }

    pub(crate) fn wait(&self) {
        let closed = self.closed.lock().unwrap();
        drop(self.changed.wait_while(closed, |closed| *closed).unwrap());
    }
}

pub(crate) struct RequestGateGuard<'a>(&'a RequestGate);

impl Drop for RequestGateGuard<'_> {
    fn drop(&mut self) {
        *self.0.closed.lock().unwrap_or_else(|e| e.into_inner()) = false;
        self.0.changed.notify_all();
    }
}

/// Installs the software testing platform with mocked time. `threading` enables Slint's
/// event-loop proxy for tests that drive the shell from other threads. Tests that build the window
/// without a shell get the same symbol font as the application.
pub fn set_headless_platform(threading: bool) {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    #[cfg(windows)]
    ui::fonts::add_symbol_fallback();
}

#[track_caller]
/// Pumps the shell until `done` holds, failing after ten seconds.
pub fn wait(shell: &Shell, done: impl Fn() -> bool) {
    let start = Instant::now();
    loop {
        shell.pump();
        if done() {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The first element with this accessible label.
pub fn element(ui: &impl ComponentHandle, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(ui, label)
        .next()
        .unwrap_or_else(|| panic!("missing {label}"))
}

/// The centre of an element in window coordinates.
pub fn center(item: &ElementHandle) -> LogicalPosition {
    let position = item.absolute_position();
    let size = item.size();
    LogicalPosition::new(
        position.x + size.width / 2.0,
        position.y + size.height / 2.0,
    )
}

/// Presses and releases the left button at `position`, first moving the pointer there when `moved`.
pub fn click_at(ui: &impl ComponentHandle, position: LogicalPosition, moved: bool) {
    let window = ui.window();
    if moved {
        window.dispatch_event(WindowEvent::PointerMoved { position });
    }
    window.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

/// Lays the window out, then clicks the centre of the element with this accessible label.
pub fn click(ui: &impl ComponentHandle, label: &str) {
    ui.window().take_snapshot().unwrap();
    click_at(ui, center(&element(ui, label)), true);
}

/// Sends a key press followed by its release.
pub fn press(ui: &impl ComponentHandle, key: impl Into<SharedString>) {
    let text = key.into();
    let window = ui.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

/// Encodes `image` as an RGBA PNG at `path`, creating the parent directory.
pub fn write_png(image: &SharedPixelBuffer<Rgba8Pixel>, path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut encoder = png::Encoder::new(
        BufWriter::new(File::create(path).unwrap()),
        image.width(),
        image.height(),
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(image.as_bytes())
        .unwrap();
}

pub fn screenshots_enabled() -> bool {
    std::env::var_os("VOIDVIEW_TEST_SCREENSHOTS").is_some()
}
