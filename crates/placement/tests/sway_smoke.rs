//! Headless Sway smoke test (1.12+, wlroots 0.20, pixman renderer): captures a fullscreen
//! fractional-scale-aware SmokeClient toplevel, derives `Placement::from_frame`, maps
//! `LayerShellSurface`, draws kiosk chip and corner markers, captures the composited Sway output,
//! and verifies every marker's measured physical-pixel offset is within 1 px at scale 1.0 and 1.5.
//!
//! `#[ignore]` and skipped unless `VOIDVIEW_SWAY_SMOKE=1`:
//! ```text
//! VOIDVIEW_SWAY_SMOKE=1 cargo nextest run -p placement --run-ignored only
//! ```

#![cfg(target_os = "linux")]

use std::time::{Duration, Instant};

use capture::matching::Criteria;
use capture::{CaptureBackend, CaptureError, GameWindow, GameWindowSource, SourceKind};
use capture_wayland::{
    ImageCopyCapture, Options, Placement as WinPlacement, SourcePreference, ToplevelRef,
    WaylandWindowSource, WindowPlacement,
};
use overlay::{Damage, DrawList, OverlaySurface, Placement, SurfaceEvent, SurfaceTarget};
use overlay_wayland::LayerShellSurface;
use placement::{build_markers, draw_markers, measure_marker};
use wayland_test_support::sway::Sway;
use wayland_test_support::xdg_client::SmokeClient;

const APP_ID: &str = "voidview.smoke";
const TITLE: &str = "Voidview Smoke";
const START_TIMEOUT: Duration = Duration::from_secs(15);

struct FullscreenOnFirstOutput;
impl WindowPlacement for FullscreenOnFirstOutput {
    fn place(
        &mut self,
        toplevel: &ToplevelRef<'_>,
        _: Instant,
    ) -> Result<Option<WinPlacement>, CaptureError> {
        let Some(output) = toplevel.outputs.first().cloned() else {
            return Ok(None);
        };
        Ok(Some(WinPlacement {
            hyprland_address: None,
            logical_rect: output.logical_rect,
            output,
            pid: None,
            fullscreen: true,
        }))
    }
}

fn find_window(source: &mut WaylandWindowSource) -> GameWindow {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if let Some(w) = source.find().expect("find") {
            return w;
        }
        assert!(Instant::now() < deadline, "window missing");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn capture_retry(backend: &mut ImageCopyCapture, win: &GameWindow, label: &str) -> capture::Frame {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        match backend.capture(win, Duration::from_secs(3)) {
            Ok(f) => return f,
            Err(e) if Instant::now() < deadline => {
                eprintln!("[{label}] capture retry: {e}");
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => panic!("[{label}] capture failed: {e}"),
        }
    }
}

fn pump_until(surface: &mut LayerShellSurface, mut pred: impl FnMut(&SurfaceEvent) -> bool) {
    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        for ev in surface.wait(Duration::from_millis(50)).expect("wait") {
            if pred(&ev) {
                return;
            }
        }
    }
    panic!("surface event timeout");
}

#[test]
#[ignore = "starts a headless sway; set VOIDVIEW_SWAY_SMOKE=1 and run with --run-ignored only"]
fn headless_sway_places_markers_within_one_pixel_at_scale_1_and_1_5() {
    if std::env::var("VOIDVIEW_SWAY_SMOKE").as_deref() != Ok("1") {
        eprintln!("skipped: set VOIDVIEW_SWAY_SMOKE=1 to start headless sway");
        return;
    }
    let sway = Sway::start();
    let client = SmokeClient::start_fractional(sway.stream(), APP_ID, TITLE);
    assert!(
        client.wait_mapped(START_TIMEOUT),
        "smoke client never mapped"
    );

    let mut source = WaylandWindowSource::from_connection(sway.connection())
        .expect("source")
        .with_criteria(Criteria {
            app_id: Some(APP_ID.into()),
            title: Some(TITLE.into()),
        })
        .with_placement(Box::new(FullscreenOnFirstOutput));
    let mut top_backend = ImageCopyCapture::from_connection(sway.connection()).expect("top");
    let mut out_backend = ImageCopyCapture::from_connection(sway.connection())
        .expect("out")
        .with_options(Options {
            source: SourcePreference::OutputOnly,
            ..Options::default()
        });
    let mut surface = LayerShellSurface::from_connection(sway.connection()).expect("surface");

    for scale in [None, Some("1.5")] {
        let win = find_window(&mut source);
        if let Some(s) = scale {
            sway.run_command(&format!(
                "output {} mode 1920x1080 scale {s}",
                win.output.name
            ));
            std::thread::sleep(Duration::from_millis(300));
        }
        let win = find_window(&mut source);
        // At scale 1.0, wlroots toplevel capture matches 1:1. At 1.5, wlroots toplevel capture
        // emits logical dimensions while Hyprland emits monitor-scaled physical dimensions;
        // output capture verifies the 1.5 fractional-scale overlay path on Sway.
        let base_frame = if scale.is_none() {
            capture_retry(&mut top_backend, &win, "top-1.0")
        } else {
            capture_retry(&mut out_backend, &win, "base-1.5")
        };
        top_backend.release();
        out_backend.release();
        let fg = base_frame.geometry();

        surface
            .map(&SurfaceTarget {
                output: fg.output().name.clone(),
                logical: fg.output().logical_rect,
            })
            .expect("map");
        let mut config = None;
        pump_until(&mut surface, |e| {
            if let SurfaceEvent::Configured(c) = e {
                config = Some(c.clone());
            }
            matches!(e, SurfaceEvent::Configured(_))
        });
        for ev in surface.wait(Duration::from_millis(100)).expect("wait") {
            if let SurfaceEvent::Configured(c) = ev {
                config = Some(c);
            }
        }
        let config = config.expect("configured");
        if scale.is_some() {
            assert_eq!(config.scale.get(), 180);
        }
        let placement = Placement::from_frame(config.logical, config.scale, fg).expect("placement");
        let markers = build_markers(&placement);
        let mut list = DrawList::new(config.buffer_size());
        draw_markers(&mut list, &markers);
        surface.present(&list, Damage::Full).expect("present");
        pump_until(&mut surface, |e| matches!(e, SurfaceEvent::FrameReady));

        let out_frame = capture_retry(&mut out_backend, &win, &format!("out-{scale:?}"));
        out_backend.release();
        assert_eq!(out_frame.geometry().source(), SourceKind::Output);
        let buf = out_frame.geometry().buffer_px();
        let mut rgba = Vec::new();
        out_frame
            .rgba8(out_frame.geometry().buffer_rect(), &mut rgba)
            .expect("rgba");

        for m in &markers {
            let hit = measure_marker(&rgba, buf.width, buf.height, m, 8)
                .unwrap_or_else(|| panic!("missed marker {} at scale {scale:?}", m.name));
            assert!(
                hit.offset_px <= 1.0,
                "marker {} offset {} px (> 1.0) at scale {scale:?}",
                m.name,
                hit.offset_px
            );
        }
        surface.unmap();
    }
    drop(client);
}
