//! The capture backend against the mock compositor.

#![cfg(target_os = "linux")]

mod support;

use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use capture::{
    BackendKind, BufferRect, BufferSize, CaptureBackend, CaptureError, CaptureStatus,
    GeometryError, LogicalRect, PixelLayout, Scale120, SourceKind, WindowHandle,
};
use capture_wayland::{ImageCopyCapture, Options, SourcePreference};
use support::{
    Config, FORMATS_8BIT, FORMATS_10BIT, FrameScript, IDENTIFIER, Stats, T, assert_pixels, backend,
    default_window, dp1, dp2, output_pixel, start, toplevel_pixel, window,
};
use wayland_client::Connection;

/// A configuration tweak.
type Change = fn(&mut Config);

fn full(frame: &capture::Frame) -> BufferRect {
    frame.geometry().buffer_rect()
}

#[test]
fn a_toplevel_frame_has_exact_pixels_and_geometry() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    assert_eq!(backend.kind(), BackendKind::ExtImageCopyCapture);
    assert_eq!(backend.status(), CaptureStatus::Available);

    let w = default_window();
    let frame = backend.capture(&w, T).expect("frame");
    assert_eq!(frame.backend(), BackendKind::ExtImageCopyCapture);
    assert_eq!(frame.sequence(), 1);
    // Hyprland lists the alpha variant first; the opaque one wins.
    assert_eq!(frame.layout(), PixelLayout::Xrgb8888);
    assert_eq!(frame.stride(), 64 * 4);
    let g = frame.geometry();
    assert_eq!(g.source(), SourceKind::Window);
    assert_eq!(g.buffer_px(), BufferSize::new(64, 48));
    assert_eq!(g.window_logical_rect(), w.logical_rect);
    assert_eq!(g.output(), &w.output);
    assert_eq!(g.scale_120(), Scale120::ONE);
    assert_pixels(&frame, full(&frame), toplevel_pixel);

    // The session and the buffer are reused, the sequence keeps counting.
    let again = backend.capture(&w, T).expect("second frame");
    assert_eq!(again.sequence(), 2);
    assert!(again.captured_at() >= frame.captured_at());
    assert_eq!(Stats::get(&mock.stats.sessions_created), 1);
    assert_eq!(Stats::get(&mock.stats.pools_created), 1);
    assert_eq!(Stats::get(&mock.stats.buffers_created), 1);
    let timing = backend.last_timing().expect("timing");
    assert!(timing.request_to_ready < T);
}

#[test]
fn toplevel_only_never_requests_an_output_even_when_available() {
    let options = Options {
        source: SourcePreference::ToplevelOnly,
        ..Options::default()
    };
    let mock = start(Config::default());
    let mut capture = backend(&mock).with_options(options);
    let frame = capture
        .capture(&default_window(), T)
        .expect("toplevel frame");
    assert_eq!(frame.geometry().source(), SourceKind::Window);
    assert_pixels(&frame, full(&frame), toplevel_pixel);
    assert_eq!(Stats::get(&mock.stats.toplevel_sessions), 1);
    assert_eq!(Stats::get(&mock.stats.output_sources_created), 0);
    assert_eq!(Stats::get(&mock.stats.output_sessions), 0);

    let unresolved = window("unknown-toplevel", dp1().logical_rect, dp1());
    assert_eq!(
        capture.capture(&unresolved, T).unwrap_err(),
        CaptureError::SourceLost
    );
    assert!(mock.wait_for(T, |s| Stats::get(&s.sessions_destroyed) == 1));
    assert_eq!(Stats::get(&mock.stats.output_sources_created), 0);
    assert_eq!(Stats::get(&mock.stats.output_sessions), 0);
}

#[test]
fn toplevel_only_requires_both_toplevel_globals_despite_an_available_output() {
    for (change, missing) in [
        (
            |c: &mut Config| c.toplevel_list = false,
            "ext_foreign_toplevel_list_v1",
        ),
        (
            |c: &mut Config| c.toplevel_sources = false,
            "ext_foreign_toplevel_image_capture_source_manager_v1",
        ),
    ] as [(Change, &str); 2]
    {
        let mut config = Config::default();
        change(&mut config);
        let mock = start(config);
        let mut capture = backend(&mock).with_options(Options {
            source: SourcePreference::ToplevelOnly,
            ..Options::default()
        });
        assert!(matches!(capture.status(), CaptureStatus::Unavailable(_)));
        assert_eq!(
            capture
                .capture(&window(IDENTIFIER, dp1().logical_rect, dp1()), T)
                .unwrap_err(),
            CaptureError::Unsupported(missing)
        );
        assert_eq!(Stats::get(&mock.stats.output_sources_created), 0);
        assert_eq!(Stats::get(&mock.stats.output_sessions), 0);
        assert_eq!(Stats::get(&mock.stats.toplevel_sessions), 0);
    }
}

#[test]
fn retained_frame_bytes_survive_reuse_and_recycling() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    let window = default_window();
    let first = backend.capture(&window, T).expect("first frame");
    let bytes = first.data().to_vec();
    mock.reconfigure(|config| config.black_frames = true);
    let second = backend.capture(&window, T).expect("second frame");
    assert_ne!(first.data().as_ref(), second.data().as_ref());
    assert_eq!(first.data().as_ref(), bytes);
    let second_ptr = second.data().as_ptr();
    drop(second);
    let third = backend.capture(&window, T).expect("third frame");
    assert_eq!(third.data().as_ptr(), second_ptr);
    assert_eq!(first.data().as_ref(), bytes);
}

#[test]
fn every_offered_format_decodes_exactly() {
    for &code in FORMATS_8BIT.iter().chain(&FORMATS_10BIT) {
        let mock = start(Config {
            formats: vec![code],
            ..Config::default()
        });
        let mut backend = backend(&mock);
        let frame = backend
            .capture(&default_window(), T)
            .unwrap_or_else(|e| panic!("format {code:#x}: {e}"));
        assert_eq!(
            Some(frame.layout()),
            PixelLayout::from_wl_shm(code),
            "format {code:#x}"
        );
        assert_pixels(&frame, full(&frame), toplevel_pixel);
    }
}

#[test]
fn the_opaque_format_is_preferred() {
    let argb = 0;
    let xrgb = 1;
    let ar30 = FORMATS_10BIT[0];
    let xr30 = FORMATS_10BIT[1];
    let cases = [
        (vec![argb, xrgb], PixelLayout::Xrgb8888),
        (vec![xrgb, argb], PixelLayout::Xrgb8888),
        (vec![ar30, xr30], PixelLayout::Xrgb2101010),
        (vec![ar30, xrgb], PixelLayout::Xrgb8888),
        (vec![argb], PixelLayout::Argb8888),
        (vec![support::fourcc(b"RG16"), argb], PixelLayout::Argb8888),
    ];
    for (offered, expected) in cases {
        let mock = start(Config {
            formats: offered.clone(),
            ..Config::default()
        });
        let mut backend = backend(&mock);
        let frame = backend
            .capture(&default_window(), T)
            .unwrap_or_else(|e| panic!("{offered:#x?}: {e}"));
        assert_eq!(frame.layout(), expected, "{offered:#x?}");
    }
}

#[test]
fn a_fractional_scale_fills_the_geometry_exactly() {
    // 1580x844 logical at 1.6 is 2528x1350.4, which the compositor rounds to 2528x1350.
    let mock = start(Config {
        toplevel_size: (2528, 1350),
        ..Config::default()
    });
    let mut backend = backend(&mock);
    let output = support::output_info(
        "DP-1",
        LogicalRect::new(0, 0, 1600, 900),
        Scale120::from_f64(1.6).unwrap(),
    );
    assert_eq!(output.scale.get(), 192);
    let rect = LogicalRect::new(20, 30, 1580, 844);
    let w = window(IDENTIFIER, rect, output);
    let frame = backend.capture(&w, T).expect("frame");
    let g = frame.geometry();
    assert_eq!(g.buffer_px(), BufferSize::new(2528, 1350));
    assert_eq!(g.scale_120().get(), 192);
    // The whole buffer is the whole window, in both directions.
    assert_eq!(g.buffer_to_logical(g.buffer_rect()), rect);
    assert_eq!(g.logical_to_buffer(rect), Some(g.buffer_rect()));
    for corner in [
        BufferRect::new(0, 0, 4, 4),
        BufferRect::new(2524, 0, 4, 4),
        BufferRect::new(0, 1346, 4, 4),
        BufferRect::new(2524, 1346, 4, 4),
    ] {
        assert_pixels(&frame, corner, toplevel_pixel);
    }
}

#[test]
fn repeated_resizes_each_surface_once_then_succeed() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    let first = backend.capture(&default_window(), T).expect("first frame");
    assert_eq!(first.geometry().buffer_px(), BufferSize::new(64, 48));
    let mut pools = 1;

    for (w, h) in [(80, 60), (100, 75), (64, 48), (130, 90)] {
        mock.resize_toplevel(w, h);
        let window = window(IDENTIFIER, LogicalRect::new(10, 10, w, h), dp1());
        // The frame for the old buffer fails, the new constraints follow: `Resized`, once.
        assert_eq!(
            backend.capture(&window, T).unwrap_err(),
            CaptureError::Resized {
                buffer: BufferSize::new(w, h)
            },
            "resize to {w}x{h}"
        );
        pools += 1;
        let frame = backend.capture(&window, T).expect("frame after resize");
        assert_eq!(frame.geometry().buffer_px(), BufferSize::new(w, h));
        assert_pixels(&frame, full(&frame), toplevel_pixel);
    }
    // One session throughout, one new pool per reallocation, no extra memfd churn visible.
    assert_eq!(Stats::get(&mock.stats.sessions_created), 1);
    assert_eq!(Stats::get(&mock.stats.pools_created), pools);
}

#[test]
fn constraints_that_arrive_between_captures_resize_without_a_failed_frame() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    backend.capture(&default_window(), T).expect("frame");
    let requests = Stats::get(&mock.stats.capture_requests);

    mock.resize_toplevel(90, 70);
    mock.announce();
    let window = window(IDENTIFIER, LogicalRect::new(0, 0, 90, 70), dp1());
    assert_eq!(
        backend.capture(&window, T).unwrap_err(),
        CaptureError::Resized {
            buffer: BufferSize::new(90, 70)
        }
    );
    // No frame was spent on the stale buffer.
    assert_eq!(Stats::get(&mock.stats.capture_requests), requests);
    backend.capture(&window, T).expect("frame");
}

#[test]
fn a_resize_without_new_constraints_times_out() {
    let mock = start(Config {
        announce_on_fail: false,
        ..Config::default()
    });
    let mut backend = backend(&mock);
    backend.capture(&default_window(), T).expect("frame");
    mock.resize_toplevel(80, 60);
    let started = Instant::now();
    let err = backend
        .capture(
            &window(IDENTIFIER, LogicalRect::new(0, 0, 80, 60), dp1()),
            Duration::from_millis(300),
        )
        .unwrap_err();
    assert_eq!(err, CaptureError::Timeout);
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn a_session_stopped_between_frames_is_lost_and_the_next_capture_reopens() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    let w = default_window();
    backend.capture(&w, T).expect("frame");
    mock.stop_sessions();
    assert_eq!(
        backend.capture(&w, T).unwrap_err(),
        CaptureError::SourceLost
    );
    // The dead session was dropped, a fresh one opens.
    let frame = backend.capture(&w, T).expect("frame on a new session");
    assert_eq!(frame.sequence(), 2);
    assert_eq!(Stats::get(&mock.stats.sessions_created), 2);
    assert!(mock.wait_for(T, |s| Stats::get(&s.sessions_destroyed) >= 1));
}

#[test]
fn failed_frames_map_to_their_errors() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    let w = default_window();
    backend.capture(&w, T).expect("frame");

    // `stopped` as a failure reason: the session is gone.
    mock.script([FrameScript::FailStopped]);
    assert_eq!(
        backend.capture(&w, T).unwrap_err(),
        CaptureError::SourceLost
    );
    backend.capture(&w, T).expect("new session");
    assert_eq!(Stats::get(&mock.stats.sessions_created), 2);

    // `unknown`: a backend error, the session stays.
    mock.script([FrameScript::FailUnknown]);
    let err = backend.capture(&w, T).unwrap_err();
    assert!(
        matches!(&err, CaptureError::Backend(m) if m.contains("unknown")),
        "{err}"
    );
    backend.capture(&w, T).expect("same session");
    assert_eq!(Stats::get(&mock.stats.sessions_created), 2);

    // The compositor stops the session instead of answering the frame.
    mock.script([FrameScript::StopSession]);
    assert_eq!(
        backend.capture(&w, T).unwrap_err(),
        CaptureError::SourceLost
    );
    backend.capture(&w, T).expect("new session");
    assert_eq!(Stats::get(&mock.stats.sessions_created), 3);
}

#[test]
fn a_closed_toplevel_loses_the_source_then_falls_back_to_the_output() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    let w = default_window();
    backend.capture(&w, T).expect("frame");
    mock.close_toplevel(IDENTIFIER);
    assert_eq!(
        backend.capture(&w, T).unwrap_err(),
        CaptureError::SourceLost
    );
    // The toplevel can no longer be resolved: the monitor stands in, flagged as an output
    // source (the geometry check wants the window to cover the output).
    let monitor = window(IDENTIFIER, dp1().logical_rect, dp1());
    let frame = backend.capture(&monitor, T).expect("output frame");
    assert_eq!(frame.geometry().source(), SourceKind::Output);
}

#[test]
fn a_stalled_session_times_out_or_asks_for_permission() {
    let stalls: [(&str, Change); 2] = [
        ("constraints", |c| c.stall_constraints = true),
        ("frames", |c| c.stall_frames = true),
    ];
    for (what, stall) in stalls {
        let mut config = Config::default();
        stall(&mut config);
        let mock = start(config);
        let w = default_window();

        // Without permission enforcement a stall is a plain timeout.
        let mut plain = backend(&mock);
        let started = Instant::now();
        assert_eq!(
            plain.capture(&w, Duration::from_millis(200)).unwrap_err(),
            CaptureError::Timeout,
            "{what}"
        );
        assert!(started.elapsed() < Duration::from_secs(3), "{what}");
        assert!(
            matches!(plain.status(), CaptureStatus::Degraded(_)),
            "{what}"
        );

        // Under enforced permissions the same stall means a pending prompt, closes the
        // session, and does not trigger the failure cooldown.
        let before_destroyed = Stats::get(&mock.stats.sessions_destroyed);
        let mut asking = backend(&mock).with_permission_hint(|| true);
        let err = asking.capture(&w, Duration::from_millis(200)).unwrap_err();
        assert!(
            matches!(err, CaptureError::PermissionDenied(_)),
            "{what}: {err}"
        );
        assert_eq!(asking.status(), CaptureStatus::Available, "{what}");
        assert!(
            mock.wait_for(T, |s| Stats::get(&s.sessions_destroyed) > before_destroyed),
            "{what}: session should close on PermissionDenied"
        );

        // A hint that says no changes nothing.
        let mut calm = backend(&mock).with_permission_hint(|| false);
        assert_eq!(
            calm.capture(&w, Duration::from_millis(200)).unwrap_err(),
            CaptureError::Timeout,
            "{what}"
        );
    }
}

#[test]
fn a_session_stopped_before_its_first_constraints_is_a_denial_when_enforced() {
    let mock = start(Config {
        stop_sessions: true,
        ..Config::default()
    });
    let w = default_window();
    let mut plain = backend(&mock);
    assert_eq!(plain.capture(&w, T).unwrap_err(), CaptureError::SourceLost);
    let mut enforced = backend(&mock).with_permission_hint(|| true);
    assert!(matches!(
        enforced.capture(&w, T).unwrap_err(),
        CaptureError::PermissionDenied(_)
    ));
    assert_eq!(enforced.status(), CaptureStatus::Available);
}

#[test]
fn a_black_first_frame_is_captured_even_when_enforced() {
    let mock = start(Config {
        black_frames: true,
        ..Config::default()
    });
    let w = default_window();
    let mut plain = backend(&mock);
    let frame = plain.capture(&w, T).expect("black frames are frames");
    assert_pixels(&frame, BufferRect::new(0, 0, 4, 4), |_, _| [0, 0, 0, 255]);

    let mut enforced = backend(&mock).with_permission_hint(|| true);
    let frame = enforced
        .capture(&w, T)
        .expect("a black loading screen is still a valid frame");
    assert_pixels(&frame, BufferRect::new(0, 0, 4, 4), |_, _| [0, 0, 0, 255]);
}

#[test]
fn missing_globals_make_the_backend_unavailable_and_name_them() {
    let cases: [(&str, Change, &str); 5] = [
        (
            "no capture manager",
            |c| c.copy_capture = false,
            "ext_image_copy_capture_manager_v1",
        ),
        ("no shm", |c| c.shm = false, "wl_shm"),
        (
            "no sources at all",
            |c| {
                c.toplevel_sources = false;
                c.output_sources = false;
            },
            "ext_output_image_capture_source_manager_v1",
        ),
        (
            "no toplevel list and no output source",
            |c| {
                c.toplevel_list = false;
                c.output_sources = false;
            },
            "ext_foreign_toplevel_list_v1",
        ),
        (
            "nothing at all",
            |c| {
                c.copy_capture = false;
                c.shm = false;
            },
            "wl_shm",
        ),
    ];
    for (what, change, name) in cases {
        let mut config = Config::default();
        change(&mut config);
        let mock = start(config);
        let mut backend = backend(&mock);
        let CaptureStatus::Unavailable(message) = backend.status() else {
            panic!("{what}: {:?}", backend.status());
        };
        assert!(message.contains(name), "{what}: {message}");
        let err = backend.capture(&default_window(), T).unwrap_err();
        assert!(matches!(err, CaptureError::Unsupported(_)), "{what}: {err}");
        assert_eq!(Stats::get(&mock.stats.sessions_created), 0, "{what}");
    }
}

#[test]
fn without_toplevel_sources_the_output_stands_in() {
    let mock = start(Config {
        toplevel_sources: false,
        ..Config::default()
    });
    let mut backend = backend(&mock);
    // Capturing the monitor is possible but can show the overlay: degraded, not unavailable.
    assert!(matches!(backend.status(), CaptureStatus::Degraded(_)));
    let monitor = window(IDENTIFIER, dp1().logical_rect, dp1());
    let frame = backend.capture(&monitor, T).expect("output frame");
    let g = frame.geometry();
    assert_eq!(g.source(), SourceKind::Output);
    assert!(g.source().may_contain_overlay());
    assert_eq!(g.buffer_px(), BufferSize::new(320, 200));
    assert_eq!(g.window_logical_rect(), dp1().logical_rect);
    assert_pixels(&frame, full(&frame), output_pixel);
    assert_eq!(Stats::get(&mock.stats.output_sessions), 1);
    assert_eq!(Stats::get(&mock.stats.toplevel_sessions), 0);
}

#[test]
fn the_output_source_follows_the_windows_monitor() {
    let mock = start(Config::default());
    let mut backend = backend(&mock).with_options(Options {
        source: SourcePreference::OutputOnly,
        ..Options::default()
    });
    // DP-2 is 2x: a 480x300 buffer over 240x150 logical pixels.
    let monitor = window(IDENTIFIER, dp2().logical_rect, dp2());
    let frame = backend.capture(&monitor, T).expect("frame");
    let g = frame.geometry();
    assert_eq!(g.source(), SourceKind::Output);
    assert_eq!(g.buffer_px(), BufferSize::new(480, 300));
    assert_eq!(g.scale_120().get(), 240);
    assert_eq!(g.output().name, "DP-2");
    assert_pixels(&frame, full(&frame), output_pixel);

    // Switching to the other monitor replaces the session.
    let other = window(IDENTIFIER, dp1().logical_rect, dp1());
    let frame = backend.capture(&other, T).expect("frame");
    assert_eq!(frame.geometry().buffer_px(), BufferSize::new(320, 200));
    assert_eq!(Stats::get(&mock.stats.sessions_created), 2);
    assert!(mock.wait_for(T, |s| Stats::get(&s.sessions_destroyed) == 1));
    assert_eq!(Stats::get(&mock.stats.toplevel_sessions), 0);
}

#[test]
fn an_output_that_does_not_exist_cannot_be_captured() {
    let mock = start(Config {
        toplevel_sources: false,
        ..Config::default()
    });
    let mut backend = backend(&mock);
    let output = support::output_info("HDMI-A-9", dp1().logical_rect, Scale120::ONE);
    let err = backend
        .capture(&window(IDENTIFIER, dp1().logical_rect, output), T)
        .unwrap_err();
    assert!(matches!(err, CaptureError::Unsupported(_)), "{err}");
}

#[test]
fn release_destroys_the_session_and_the_next_capture_opens_another() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    let w = default_window();
    backend.capture(&w, T).expect("frame");
    assert_eq!(Stats::get(&mock.stats.sessions_destroyed), 0);

    backend.release();
    // `release` returns after a roundtrip, so the compositor has seen the destroy.
    assert_eq!(Stats::get(&mock.stats.sessions_destroyed), 1);
    backend.release();
    assert_eq!(Stats::get(&mock.stats.sessions_destroyed), 1, "idempotent");

    let frame = backend.capture(&w, T).expect("frame after release");
    assert_eq!(frame.sequence(), 2, "the sequence survives a release");
    assert_eq!(Stats::get(&mock.stats.sessions_created), 2);
    // The shm buffer belongs to the session: a new one is made.
    assert_eq!(Stats::get(&mock.stats.pools_created), 2);

    // Dropping releases too.
    drop(backend);
    assert_eq!(Stats::get(&mock.stats.sessions_destroyed), 2);
}

#[test]
fn the_backend_degrades_for_the_cooldown_after_a_failure() {
    let mock = start(Config {
        stall_frames: true,
        ..Config::default()
    });
    let mut backend = backend(&mock).with_options(Options {
        failure_cooldown: Duration::from_millis(250),
        ..Options::default()
    });
    assert_eq!(backend.status(), CaptureStatus::Available);
    assert_eq!(
        backend
            .capture(&default_window(), Duration::from_millis(100))
            .unwrap_err(),
        CaptureError::Timeout
    );
    assert!(matches!(backend.status(), CaptureStatus::Degraded(_)));
    let deadline = Instant::now() + T;
    while backend.status() != CaptureStatus::Available {
        assert!(
            Instant::now() < deadline,
            "backend stayed degraded past cooldown: {:?}",
            backend.status()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_resize_is_not_a_failure() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    backend.capture(&default_window(), T).expect("frame");
    mock.resize_toplevel(80, 60);
    let w = window(IDENTIFIER, LogicalRect::new(0, 0, 80, 60), dp1());
    assert!(matches!(
        backend.capture(&w, T).unwrap_err(),
        CaptureError::Resized { .. }
    ));
    assert_eq!(backend.status(), CaptureStatus::Available);
}

#[test]
fn foreign_handles_only() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    let mut w = default_window();
    w.handle = WindowHandle::X11 { window: 7 };
    assert!(matches!(
        backend.capture(&w, T).unwrap_err(),
        CaptureError::Unsupported(_)
    ));
}

#[test]
fn a_stale_placement_is_a_geometry_mismatch_and_the_session_survives_a_corrected_one() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    let good = default_window();
    backend.capture(&good, T).expect("first frame");

    // The window was resized after Hyprland was asked: a 64x48 buffer cannot be 640x480 at scale 1.
    let stale = window(IDENTIFIER, LogicalRect::new(0, 0, 640, 480), dp1());
    let err = backend.capture(&stale, T).unwrap_err();
    assert!(
        matches!(
            &err,
            CaptureError::GeometryMismatch(GeometryError::ScaleMismatch { .. })
        ),
        "{err}"
    );
    assert!(
        err.to_string()
            .starts_with("frame does not match the window: buffer is")
    );

    // Found again, the window fits: the same session serves the next frame.
    let frame = backend
        .capture(&good, T)
        .expect("frame after the correction");
    assert_eq!(frame.sequence(), 2);
    assert_eq!(Stats::get(&mock.stats.sessions_created), 1);
    assert_eq!(Stats::get(&mock.stats.sessions_destroyed), 0);
}

#[test]
fn a_changed_monitor_scale_is_a_geometry_mismatch() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    // The right rectangle on a monitor whose scale is 2: the buffer should be 128x96.
    let moved = window(IDENTIFIER, LogicalRect::new(0, 0, 64, 48), dp2());
    let err = backend.capture(&moved, T).unwrap_err();
    assert!(
        matches!(
            &err,
            CaptureError::GeometryMismatch(GeometryError::ScaleMismatch { .. })
        ),
        "{err}"
    );
    assert!(backend.capture(&default_window(), T).is_ok());
}

#[test]
fn geometry_mismatches_never_close_the_session_or_degrade_the_backend() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    let good = default_window();
    backend.capture(&good, T).expect("first frame");
    let stale = window(IDENTIFIER, LogicalRect::new(0, 0, 640, 480), dp1());

    // Two consecutive session failures would close the session; mismatches are not session
    // failures, however many come.
    for _ in 0..5 {
        let err = backend.capture(&stale, T).unwrap_err();
        assert!(matches!(err, CaptureError::GeometryMismatch(_)), "{err}");
        assert_eq!(backend.status(), CaptureStatus::Available);
    }
    assert_eq!(Stats::get(&mock.stats.sessions_created), 1);
    assert_eq!(Stats::get(&mock.stats.sessions_destroyed), 0);
    assert_eq!(backend.capture(&good, T).expect("frame").sequence(), 2);
}

#[test]
fn an_absurd_window_size_stays_a_backend_error() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    let huge = window(IDENTIFIER, LogicalRect::new(0, 0, 20_000, 480), dp1());
    let err = backend.capture(&huge, T).unwrap_err();
    assert!(
        matches!(&err, CaptureError::Backend(m) if m.contains("exceeds")),
        "{err}"
    );
}

#[test]
fn a_transformed_frame_is_refused_with_the_geometry_error() {
    let mock = start(Config {
        frame_transform: 1,
        ..Config::default()
    });
    let mut backend = backend(&mock);
    let err = backend.capture(&default_window(), T).unwrap_err();
    assert!(
        matches!(&err, CaptureError::Backend(m) if m.contains("transform")),
        "{err}"
    );
}

#[test]
fn a_dead_compositor_makes_the_backend_unavailable() {
    let mock = start(Config::default());
    let mut backend: ImageCopyCapture = backend(&mock);
    backend.capture(&default_window(), T).expect("frame");
    drop(mock);
    let err = backend
        .capture(&default_window(), Duration::from_millis(500))
        .unwrap_err();
    assert!(matches!(err, CaptureError::Backend(_)), "{err}");
    assert!(matches!(backend.status(), CaptureStatus::Unavailable(_)));
    // Releasing and dropping a dead connection must not panic.
    backend.release();
}

#[test]
fn the_smoke_test_client_speaks_xdg_shell_correctly() {
    // Not a backend test: it proves the client the Sway smoke test uses follows the protocol
    // (configure, ack, then a buffer of the configured size) before it meets a real compositor.
    let mock = start(Config::default());
    let client = wayland_test_support::xdg_client::SmokeClient::start(
        mock.stream(),
        "voidview.smoke",
        "Voidview Smoke",
    );
    assert!(client.wait_mapped(T), "the client never committed a buffer");
    assert!(mock.wait_for(T, |s| Stats::get(&s.xdg_buffers) >= 1));
    let size = mock
        .stats
        .xdg_buffer_size
        .load(std::sync::atomic::Ordering::SeqCst);
    // Fullscreen on DP-1: 320x200.
    assert_eq!((size >> 32, size & 0xffff_ffff), (320, 200));
    let sample = mock
        .stats
        .xdg_sample
        .load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(sample.to_be_bytes(), capture::fake::pattern_rgba(7, 5));
}

#[test]
fn compositor_disconnect_fails_capture_without_waiting_for_deadline() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    backend.capture(&default_window(), T).expect("first frame");
    drop(mock);
    let start = Instant::now();
    assert!(backend.capture(&default_window(), T).is_err());
    assert!(start.elapsed() < T);
    assert!(matches!(backend.status(), CaptureStatus::Unavailable(_)));
}

#[test]
fn a_silent_registry_times_out_within_budget() {
    let (_server_a, client_a) = UnixStream::pair().expect("pair");
    let started = Instant::now();
    let t1 = std::thread::spawn(move || {
        let conn = Connection::from_socket(client_a).expect("connection");
        ImageCopyCapture::from_connection(conn).err()
    });
    assert_eq!(t1.join().unwrap(), Some(CaptureError::Timeout));
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(4),
        "registry init took too long: {elapsed:?}"
    );
}

#[test]
fn too_many_session_formats_destroys_the_session_and_fails() {
    for (what, config) in [
        (
            "shm",
            Config {
                formats: vec![0; 65],
                ..Config::default()
            },
        ),
        (
            "dmabuf",
            Config {
                dmabuf_formats: vec![0x3432_5241; 65],
                ..Config::default()
            },
        ),
    ] {
        let mock = start(config);
        let mut backend = backend(&mock);
        let err = backend.capture(&default_window(), T).unwrap_err();
        assert!(matches!(err, CaptureError::Backend(_)), "{what}: {err}");
        assert!(
            mock.wait_for(T, |s| Stats::get(&s.sessions_destroyed) == 1),
            "{what}: session was not destroyed"
        );
    }
}

#[test]
fn resize_without_new_constraints_twice_reopens_the_session() {
    let mock = start(Config {
        announce_on_fail: false,
        ..Config::default()
    });
    let mut backend = backend(&mock);
    backend.capture(&default_window(), T).expect("first frame");
    assert_eq!(Stats::get(&mock.stats.sessions_created), 1);

    mock.resize_toplevel(80, 60);
    let w = window(IDENTIFIER, LogicalRect::new(0, 0, 80, 60), dp1());
    for attempt in 1..=2 {
        assert_eq!(
            backend.capture(&w, Duration::from_millis(150)).unwrap_err(),
            CaptureError::Timeout,
            "attempt {attempt}"
        );
    }
    assert!(mock.wait_for(T, |s| Stats::get(&s.sessions_destroyed) == 1));

    let frame = backend.capture(&w, T).expect("reopened session succeeds");
    assert_eq!(Stats::get(&mock.stats.sessions_created), 2);
    assert_eq!(frame.geometry().buffer_px(), BufferSize::new(80, 60));
}

#[test]
fn two_consecutive_unknown_failures_reopen_the_session() {
    let mock = start(Config::default());
    let mut backend = backend(&mock);
    let w = default_window();
    backend.capture(&w, T).expect("first frame");

    mock.script([FrameScript::FailUnknown, FrameScript::FailUnknown]);
    for _ in 0..2 {
        assert!(matches!(
            backend.capture(&w, T).unwrap_err(),
            CaptureError::Backend(_)
        ));
    }
    assert!(mock.wait_for(T, |s| Stats::get(&s.sessions_destroyed) == 1));
    backend.capture(&w, T).expect("reopened session");
    assert_eq!(Stats::get(&mock.stats.sessions_created), 2);
}

#[test]
fn missing_globals_while_session_open_closes_before_unsupported() {
    let mock = start(Config::default());
    let mut backend = backend(&mock).with_options(Options {
        source: SourcePreference::OutputOnly,
        ..Options::default()
    });
    let monitor = window(IDENTIFIER, dp1().logical_rect, dp1());
    backend.capture(&monitor, T).expect("output frame");
    assert_eq!(Stats::get(&mock.stats.sessions_created), 1);
    assert_eq!(Stats::get(&mock.stats.sessions_destroyed), 0);

    mock.remove_outputs();
    let err = backend.capture(&monitor, T).unwrap_err();
    assert_eq!(err, CaptureError::Unsupported("wl_output"));
    assert!(mock.wait_for(T, |s| Stats::get(&s.sessions_destroyed) == 1));
}
