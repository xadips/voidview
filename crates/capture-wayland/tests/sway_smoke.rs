//! Smoke test against a headless Sway (1.12+, wlroots 0.20, pixman renderer).
//!
//! `#[ignore]` and also skipped unless `VOIDVIEW_SWAY_SMOKE=1`: it starts its own `sway` in a
//! private `XDG_RUNTIME_DIR` and never touches `$WAYLAND_DISPLAY`. CI runs it in an
//! `archlinux` container:
//!
//! ```text
//! VOIDVIEW_SWAY_SMOKE=1 cargo nextest run -p capture-wayland --run-ignored only
//! ```

#![cfg(target_os = "linux")]

mod support;

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use capture::matching::Criteria;
use capture::{
    BufferRect, CaptureBackend, GameWindow, GameWindowSource, LogicalRect, SourceKind, WindowHandle,
};
use capture_wayland::sway::SwayPlacement;
use capture_wayland::{ImageCopyCapture, Options, SourcePreference, WaylandWindowSource};
use support::{assert_pixels, toplevel_pixel};
use wayland_test_support::sway::Sway;
use wayland_test_support::xdg_client::SmokeClient;

const APP_ID: &str = "voidview.smoke";
const TITLE: &str = "Voidview Smoke";
const START_TIMEOUT: Duration = Duration::from_secs(15);

fn find_window(source: &mut WaylandWindowSource) -> GameWindow {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if let Some(window) = source.find().expect("find") {
            return window;
        }
        assert!(
            Instant::now() < deadline,
            "the smoke client never showed up"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn corners(frame: &capture::Frame) -> [BufferRect; 5] {
    let b = frame.geometry().buffer_px();
    let (w, h) = (b.width, b.height);
    [
        BufferRect::new(0, 0, 8, 8),
        BufferRect::new(w - 8, 0, 8, 8),
        BufferRect::new(0, h - 8, 8, 8),
        BufferRect::new(w - 8, h - 8, 8, 8),
        BufferRect::new(w / 2, h / 2, 8, 8),
    ]
}

#[test]
#[ignore = "starts a headless sway; set VOIDVIEW_SWAY_SMOKE=1 and run with --run-ignored only"]
fn headless_sway_joins_and_captures_the_game_toplevel() {
    if std::env::var("VOIDVIEW_SWAY_SMOKE").as_deref() != Ok("1") {
        eprintln!("skipped: set VOIDVIEW_SWAY_SMOKE=1 to start a headless sway");
        return;
    }
    let sway = Sway::start();

    let ipc_socket = sway.ipc_socket();
    let placement = SwayPlacement::new(ipc_socket.clone());
    let criteria = Criteria {
        app_id: Some(APP_ID.into()),
        title: Some(TITLE.into()),
    };

    let client = SmokeClient::start(sway.stream(), APP_ID, TITLE);
    assert!(
        client.wait_mapped(START_TIMEOUT),
        "the smoke client never committed a buffer:\n{}",
        sway.log()
    );

    let mut source = WaylandWindowSource::from_connection(sway.connection())
        .expect("source")
        .with_criteria(criteria.clone())
        .with_placement(Box::new(placement.clone()));
    let window = find_window(&mut source);
    assert_eq!(window.app_id, APP_ID);
    assert_eq!(window.logical_rect, window.output.logical_rect);
    assert!(window.fullscreen);
    let focused = placement
        .focused_game(&criteria, Instant::now() + START_TIMEOUT)
        .expect("focused game query")
        .expect("focused game");
    assert_eq!(
        window.handle,
        WindowHandle::ForeignToplevel {
            identifier: focused.identifier.clone(),
            hyprland_address: None,
        }
    );
    assert_eq!(focused.placement.logical_rect, window.logical_rect);
    assert_eq!(focused.placement.output, window.output);

    // The toplevel: exactly the client's picture.
    let mut backend = ImageCopyCapture::from_connection(sway.connection())
        .expect("backend")
        .with_options(Options {
            source: SourcePreference::ToplevelOnly,
            ..Options::default()
        });
    let frame = capture_with_retry(&mut backend, &window);
    let g = frame.geometry();
    assert_eq!(g.source(), SourceKind::Window);
    assert_eq!(g.buffer_px().width, window.logical_rect.width);
    assert_eq!(g.buffer_px().height, window.logical_rect.height);
    for rect in corners(&frame) {
        assert_pixels(&frame, rect, toplevel_pixel);
    }
    backend.release();

    // The output: the fullscreen client covers it, so the monitor shows the same picture.
    let mut monitor = ImageCopyCapture::from_connection(sway.connection())
        .expect("output backend")
        .with_options(Options {
            source: SourcePreference::OutputOnly,
            ..Options::default()
        });
    let frame = capture_with_retry(&mut monitor, &window);
    assert_eq!(frame.geometry().source(), SourceKind::Output);
    assert_eq!(
        frame.geometry().buffer_px().width,
        window.output.logical_rect.width
    );
    for rect in corners(&frame) {
        assert_pixels(&frame, rect, toplevel_pixel);
    }
    monitor.release();

    sway_command(
        &ipc_socket,
        "[app_id=voidview.smoke] fullscreen disable, floating enable, border none, resize set 640 px 360 px, move position 80 px 60 px",
    );
    let window = find_window(&mut source);
    assert!(!window.fullscreen);
    assert_eq!(window.logical_rect, LogicalRect::new(80, 60, 640, 360));
    let frame = capture_with_retry(&mut backend, &window);
    assert_eq!(frame.geometry().source(), SourceKind::Window);
    for rect in corners(&frame) {
        assert_pixels(&frame, rect, toplevel_pixel);
    }
    backend.release();

    // This client keeps 1× buffers when Sway reports a 1.25× output.
    sway_command(
        &ipc_socket,
        &format!("output {} scale 1.25", window.output.name),
    );
    let window = find_window(&mut source);
    assert_eq!(window.output.scale, capture::Scale120::new(150).unwrap());
    let mut unplaced = backend.with_unplaced_window_pixels();
    let frame = capture_with_retry(&mut unplaced, &window);
    assert_eq!(
        frame.geometry().buffer_px(),
        capture::BufferSize::new(640, 360)
    );
    assert_eq!(
        frame.geometry().foreign_toplevel(),
        Some(focused.identifier.as_str())
    );
    assert!(!frame.geometry().has_placement());
    for rect in corners(&frame) {
        assert_pixels(&frame, rect, toplevel_pixel);
    }
    unplaced.release();
    sway_command(&ipc_socket, "workspace number 2");
    assert!(
        placement
            .focused_game(&criteria, Instant::now() + START_TIMEOUT)
            .expect("focus loss query")
            .is_none()
    );
    assert!(source.find().expect("hidden window query").is_none());
}

fn sway_command(socket: &Path, command: &str) {
    let output = Command::new("swaymsg")
        .arg("--socket")
        .arg(socket)
        .arg(command)
        .output()
        .expect("swaymsg");
    assert!(
        output.status.success(),
        "private swaymsg failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Sway may still be laying the window out for the first frames: retry `Resized` and brief
/// failures for a few seconds.
fn capture_with_retry(backend: &mut ImageCopyCapture, window: &GameWindow) -> capture::Frame {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        match backend.capture(window, Duration::from_secs(3)) {
            Ok(frame) => return frame,
            Err(e) if Instant::now() < deadline => {
                eprintln!("capture retry: {e}");
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => panic!("capture failed: {e}"),
        }
    }
}
