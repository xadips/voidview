//! Live check of game-window placement and overlay alignment.
//!
//! Finds Warframe, captures one toplevel frame, maps the layer-shell overlay on the game's
//! tracked output, draws thin markers at kiosk chip anchor positions and window corners from
//! `FrameGeometry`, captures the composited output, measures each marker's offset in physical
//! pixels, and repeats after the user moves Warframe to the other monitor.
//!
//! The JSON result holds geometry numbers, output names, scale, and the game class only: no
//! window titles beyond `"Warframe"` and no personal data.

mod cli;
mod report;

use std::time::{Duration, Instant};

use capture::{CaptureBackend, CaptureError, Frame, GameWindow, GameWindowSource};
use capture_wayland::{
    HyprlandIpc, HyprlandPlacement, ImageCopyCapture, Options as BackendOptions, SourcePreference,
    WaylandWindowSource,
};
use overlay::{Damage, DrawList, OverlaySurface, SurfaceEvent, SurfaceTarget};
use overlay_wayland::LayerShellSurface;

use self::cli::parse_os;
pub use self::cli::{
    Command, HELP, Options, Prompter, Silent, Terminal, default_result_path, parse_args,
};
pub use self::report::{
    CHECK, MarkerMeasurement, Outcome, PlacementReport, RunReport, SCHEMA, print_summary,
    write_report_atomic,
};
use self::report::{judge, new_report, round3, sanitize_game_class};
use crate::coordinator::OverlayCoordinator;
use crate::hypr::{TrackTarget, TrackerEvent};
use crate::markers::{
    MarkerHit, MarkerKind, MarkerSpec, build_markers, draw_markers, measure_marker,
    summarize_offsets,
};
use crate::tracker::{HyprlandTracker, TrackerOptions};

const CONFIGURE_TIMEOUT: Duration = Duration::from_secs(3);
const FRAME_TIMEOUT: Duration = Duration::from_secs(2);
const MOVE_WAIT_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Env {
    pub source: WaylandWindowSource,
    pub backend: ImageCopyCapture,
    pub output_backend: ImageCopyCapture,
    pub surface: LayerShellSurface,
    pub ipc: Option<HyprlandIpc>,
    pub prompter: Box<dyn Prompter>,
}

pub fn live_env(opts: &Options) -> Result<Env, String> {
    let ipc = HyprlandIpc::from_env().map_err(|e| e.to_string())?;
    let enforced = ipc.permissions_enforced();
    let hint = move || enforced;
    let source = WaylandWindowSource::connect()
        .map_err(|e| e.to_string())?
        .with_criteria(opts.criteria.clone())
        .with_placement(Box::new(HyprlandPlacement::new(ipc.clone())));
    let backend = ImageCopyCapture::connect()
        .map_err(|e| e.to_string())?
        .with_permission_hint(hint);
    let output_backend = ImageCopyCapture::connect()
        .map_err(|e| e.to_string())?
        .with_permission_hint(hint)
        .with_options(BackendOptions {
            source: SourcePreference::OutputOnly,
            ..BackendOptions::default()
        });
    let surface = LayerShellSurface::connect().map_err(|e| e.to_string())?;
    let prompter: Box<dyn Prompter> = if opts.prompt {
        Box::new(Terminal)
    } else {
        Box::new(Silent)
    };
    Ok(Env {
        source,
        backend,
        output_backend,
        surface,
        ipc: Some(ipc),
        prompter,
    })
}

fn capture_with_retry(
    backend: &mut ImageCopyCapture,
    source: &mut WaylandWindowSource,
    window: &mut GameWindow,
    first_timeout: Duration,
    timeout: Duration,
) -> Result<Frame, String> {
    let mut attempts = 0;
    loop {
        attempts += 1;
        let budget = if attempts == 1 {
            first_timeout
        } else {
            timeout
        };
        match backend.capture(window, budget) {
            Ok(frame) => return Ok(frame),
            Err(CaptureError::Resized { .. }) if attempts < 4 => continue,
            Err(CaptureError::GeometryMismatch(_) | CaptureError::SourceLost) if attempts < 4 => {
                *window = source
                    .find()
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "game window went away during capture".to_string())?;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

fn await_surface_event<T>(
    surface: &mut LayerShellSurface,
    timeout: Duration,
    what: &str,
    mut pick: impl FnMut(SurfaceEvent) -> Option<T>,
) -> Result<T, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let events = surface
            .wait(Duration::from_millis(50))
            .map_err(|e| e.to_string())?;
        for ev in events {
            match ev {
                SurfaceEvent::Closed => return Err("compositor closed overlay surface".into()),
                SurfaceEvent::OutputGone => return Err("overlay output went away".into()),
                other => {
                    if let Some(value) = pick(other) {
                        return Ok(value);
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {what}"));
        }
    }
}

fn sync_tracker_to_coordinator(
    tracker: &HyprlandTracker,
    coord: &mut OverlayCoordinator,
    surface: &mut impl OverlaySurface,
) -> Result<(), String> {
    for ev in tracker.drain_events() {
        coord
            .apply_tracker(ev, surface)
            .map_err(|e| e.to_string())?;
    }
    if let Some(cur) = tracker.current()
        && coord.tracked() != Some(&cur)
    {
        coord
            .sync_from_current(Some(cur), surface)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn wait_for_initial_track(tracker: &HyprlandTracker, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while tracker.current().is_none() {
        if Instant::now() >= deadline {
            return Err(format!(
                "Hyprland tracker did not resolve the game window within {} ms",
                timeout.as_millis()
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn measure_run(
    run_index: u32,
    env: &mut Env,
    opts: &Options,
    window: &mut GameWindow,
    tracker: Option<&HyprlandTracker>,
    coord: &mut OverlayCoordinator,
) -> Result<RunReport, String> {
    // 1. Capture one toplevel frame first so placement derives strictly from FrameGeometry.
    let top_frame = capture_with_retry(
        &mut env.backend,
        &mut env.source,
        window,
        opts.first_frame_timeout,
        opts.timeout,
    )?;
    env.backend.release();
    let fg = top_frame.geometry().clone();

    // 2. Ensure the tracker agrees (or map directly on the frame's output when without Hyprland).
    let mut tracker_matched = false;
    if let Some(tracker) = tracker {
        sync_tracker_to_coordinator(tracker, coord, &mut env.surface)?;
        if let Some(t) = tracker.current() {
            tracker_matched = t.output.name == fg.output().name;
        }
        coord
            .set_idle(false, &mut env.surface)
            .map_err(|e| e.to_string())?;
    } else {
        env.surface
            .map(&SurfaceTarget {
                output: fg.output().name.clone(),
                logical: fg.output().logical_rect,
            })
            .map_err(|e| e.to_string())?;
    }

    let cfg = await_surface_event(
        &mut env.surface,
        CONFIGURE_TIMEOUT,
        "overlay configure",
        |ev| match ev {
            SurfaceEvent::Configured(cfg) => Some(cfg),
            _ => None,
        },
    )?;
    coord.handle_surface_events(&[SurfaceEvent::Configured(cfg.clone())], &mut env.surface);
    coord.set_frame_geometry(fg.clone());

    let placement = if tracker.is_some() {
        coord
            .placement()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "overlay placement unavailable".to_string())?
    } else {
        overlay::Placement::from_frame(cfg.logical, cfg.scale, &fg).map_err(|e| e.to_string())?
    };

    // 3. Draw thin markers at kiosk chip anchors + window corners and present.
    let markers: Vec<MarkerSpec> = build_markers(&placement);
    let mut list = DrawList::new(cfg.buffer_size());
    draw_markers(&mut list, &markers);
    env.surface
        .present(&list, Damage::Full)
        .map_err(|e| e.to_string())?;
    coord.mark_presented();
    await_surface_event(
        &mut env.surface,
        FRAME_TIMEOUT,
        "overlay frame callback",
        |ev| matches!(ev, SurfaceEvent::FrameReady).then_some(()),
    )?;
    if !opts.settle.is_zero() {
        std::thread::sleep(opts.settle);
    }

    // 4. Capture the OUTPUT (includes layer-shell overlay) and measure offsets.
    let out_frame = capture_with_retry(
        &mut env.output_backend,
        &mut env.source,
        window,
        opts.first_frame_timeout,
        opts.timeout,
    )?;
    env.output_backend.release();
    let out_geom = out_frame.geometry().clone();
    let out_buf = out_geom.buffer_px();
    let mut rgba = Vec::new();
    out_frame
        .rgba8(out_geom.buffer_rect(), &mut rgba)
        .map_err(|e| e.to_string())?;

    // Unmap while idle between runs.
    if tracker.is_some() {
        coord
            .set_idle(true, &mut env.surface)
            .map_err(|e| e.to_string())?;
    } else {
        env.surface.unmap();
    }

    let scale_x = f64::from(out_buf.width) / f64::from(cfg.buffer_size().width);
    let scale_y = f64::from(out_buf.height) / f64::from(cfg.buffer_size().height);

    let (measurements, all_offsets, kiosk_offsets, corner_offsets) = measure_markers(
        &markers,
        &rgba,
        (out_buf.width, out_buf.height),
        (scale_x, scale_y),
        opts.radius,
    );

    let markers_found = measurements.iter().filter(|m| m.measured.is_some()).count();
    let win_rect = fg.window_logical_rect();
    Ok(RunReport {
        run_index,
        output: cfg.output.clone(),
        output_logical: [
            i64::from(cfg.logical.x),
            i64::from(cfg.logical.y),
            i64::from(cfg.logical.width),
            i64::from(cfg.logical.height),
        ],
        window_logical: [
            i64::from(win_rect.x),
            i64::from(win_rect.y),
            i64::from(win_rect.width),
            i64::from(win_rect.height),
        ],
        window_buffer: [fg.buffer_px().width, fg.buffer_px().height],
        output_buffer: [out_buf.width, out_buf.height],
        scale_120: cfg.scale.get(),
        fullscreen: window.fullscreen,
        tracker_matched,
        offset_stats: summarize_offsets(&all_offsets),
        kiosk_offset_stats: summarize_offsets(&kiosk_offsets),
        corner_offset_stats: summarize_offsets(&corner_offsets),
        markers_expected: markers.len(),
        markers_found,
        markers: measurements,
    })
}

fn measure_markers(
    markers: &[MarkerSpec],
    rgba: &[u8],
    (width, height): (u32, u32),
    (scale_x, scale_y): (f64, f64),
    radius: i32,
) -> (Vec<MarkerMeasurement>, Vec<f64>, Vec<f64>, Vec<f64>) {
    let mut measurements = Vec::with_capacity(markers.len());
    let mut all_offsets = Vec::new();
    let mut kiosk_offsets = Vec::new();
    let mut corner_offsets = Vec::new();

    for m in markers {
        let expected_in_out = MarkerSpec {
            ideal_x: m.ideal_x * scale_x,
            ideal_y: m.ideal_y * scale_y,
            draw_x: (f64::from(m.draw_x) * scale_x).round() as i32,
            draw_y: (f64::from(m.draw_y) * scale_y).round() as i32,
            ..m.clone()
        };
        let hit: Option<MarkerHit> = measure_marker(rgba, width, height, &expected_in_out, radius);
        if let Some(h) = hit {
            all_offsets.push(h.offset_px);
            match m.kind {
                MarkerKind::WindowCorner { .. } => corner_offsets.push(h.offset_px),
                _ => kiosk_offsets.push(h.offset_px),
            }
        }
        measurements.push(MarkerMeasurement {
            kind: m.kind,
            name: m.name.clone(),
            expected: [
                round3(expected_in_out.ideal_x),
                round3(expected_in_out.ideal_y),
            ],
            drawn: [expected_in_out.draw_x, expected_in_out.draw_y],
            measured: hit.map(|h| [h.measured_x, h.measured_y]),
            offset_px: hit.map(|h| round3(h.offset_px)),
            dx_px: hit.map(|h| round3(h.dx_ideal)),
            dy_px: hit.map(|h| round3(h.dy_ideal)),
            dx_drawn_px: hit.map(|h| h.dx_drawn),
            dy_drawn_px: hit.map(|h| h.dy_drawn),
        });
    }

    (measurements, all_offsets, kiosk_offsets, corner_offsets)
}

fn wait_for_other_output(
    tracker: &HyprlandTracker,
    previous_output: &str,
    coord: &mut OverlayCoordinator,
    surface: &mut LayerShellSurface,
) -> Option<String> {
    let deadline = Instant::now() + MOVE_WAIT_TIMEOUT;
    loop {
        for ev in tracker.drain_events() {
            let _ = coord.apply_tracker(ev.clone(), surface);
            if let TrackerEvent::Tracked(win) = ev
                && win.output.name != previous_output
            {
                return Some(win.output.name);
            }
        }
        if let Some(cur) = tracker.current()
            && cur.output.name != previous_output
        {
            return Some(cur.output.name);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn run_check(mut env: Env, opts: &Options) -> PlacementReport {
    let mut report = new_report(opts);
    let result: Result<(), String> = (|| {
        let mut window = env
            .source
            .find()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| {
                "no Warframe window found (run Warframe with PROTON_ENABLE_WAYLAND=1, or pass --app-id/--title)".to_string()
            })?;
        report.game_class = Some(sanitize_game_class(&window, &opts.criteria));
        report.title_is_warframe = Some(window.title.trim() == "Warframe");

        let mut tracker = env
            .ipc
            .as_ref()
            .and_then(|ipc| {
                TrackTarget::from_game_window(&window).map(|target| {
                    HyprlandTracker::start(
                        ipc.clone(),
                        target,
                        TrackerOptions::default(),
                        Some(env.surface.waker()),
                    )
                })
            })
            .transpose()
            .map_err(|e| format!("failed to start placement tracker: {e}"))?;
        if let Some(t) = &tracker {
            wait_for_initial_track(t, Duration::from_secs(2))?;
        }

        let mut coord = OverlayCoordinator::new();
        let run1 = measure_run(0, &mut env, opts, &mut window, tracker.as_ref(), &mut coord)?;
        let first_output = run1.output.clone();
        report.runs.push(run1);

        if opts.prompt
            && let Some(t) = &tracker
        {
            let prompt = format!(
                "Run 1 complete on output {first_output}. Move Warframe to the other monitor and press Enter (or 's' to skip):"
            );
            if env.prompter.wait_continue(&prompt) {
                match wait_for_other_output(t, &first_output, &mut coord, &mut env.surface) {
                    Some(new_out) => {
                        env.prompter
                            .say(&format!("Tracker detected move to {new_out}; measuring..."));
                        window = env
                            .source
                            .find()
                            .map_err(|e| e.to_string())?
                            .ok_or_else(|| "game window disappeared after move".to_string())?;
                        let run2 = measure_run(
                            1,
                            &mut env,
                            opts,
                            &mut window,
                            tracker.as_ref(),
                            &mut coord,
                        )?;
                        let followed = run2.output != first_output;
                        report.followed_across_monitors = Some(followed);
                        report.runs.push(run2);
                    }
                    None => {
                        report.warnings.push(
                            "game stayed on the same monitor after prompt; second run skipped"
                                .into(),
                        );
                        report.followed_across_monitors = Some(false);
                    }
                }
            } else {
                report
                    .warnings
                    .push("second-monitor check skipped by user".into());
            }
        } else if !opts.prompt {
            report
                .warnings
                .push("single-monitor scripted run (--no-prompt)".into());
        }

        if let Some(mut t) = tracker.take() {
            t.stop();
        }
        Ok(())
    })();

    env.surface.unmap();
    env.backend.release();
    env.output_backend.release();

    match result {
        Err(e) => {
            report.outcome = Outcome::Failed;
            report.error = Some(e);
        }
        Ok(()) => judge(&mut report),
    }
    report
}

pub fn run_live(opts: &Options) -> PlacementReport {
    match live_env(opts) {
        Ok(env) => run_check(env, opts),
        Err(e) => {
            let mut report = new_report(opts);
            report.outcome = Outcome::Failed;
            report.error = Some(format!(
                "cannot start ({e}). Run in a terminal on Hyprland with Warframe running"
            ));
            report
        }
    }
}

pub fn main_entry() -> std::process::ExitCode {
    match parse_os(std::env::args_os().skip(1)) {
        Ok(Command::Help) => {
            print!("{HELP}");
            std::process::ExitCode::SUCCESS
        }
        Ok(Command::Run { options, result }) => {
            let report = run_live(&options);
            print_summary(&report);
            let path = match result {
                Some(path) => path,
                None => match platform::paths::Paths::resolve() {
                    Ok(paths) => {
                        default_result_path(&paths, options.label.as_deref(), report.unix_time)
                    }
                    Err(error) => {
                        eprintln!("placement-check: cannot resolve paths: {error}");
                        return std::process::ExitCode::FAILURE;
                    }
                },
            };
            if let Err(e) = write_report_atomic(&report, &path) {
                eprintln!("placement-check: {e}");
                return std::process::ExitCode::FAILURE;
            }
            println!("result: {}", path.display());
            if report.outcome == Outcome::Failed {
                std::process::ExitCode::FAILURE
            } else {
                std::process::ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!("placement-check: {e}");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_for_initial_track_errors_when_tracker_never_resolves() {
        let ipc = HyprlandIpc::at("/nonexistent/voidview-missing-hypr.sock");
        let mut tracker = HyprlandTracker::start(
            ipc,
            TrackTarget::Toplevel {
                identifier: "abc".into(),
                hyprland_address: Some(1),
            },
            TrackerOptions {
                poll_interval: Duration::from_millis(20),
                reconnect_initial: Duration::from_millis(20),
                reconnect_max: Duration::from_millis(20),
                ipc_timeout: Duration::from_millis(30),
                read_timeout: Duration::from_millis(20),
            },
            None,
        )
        .unwrap();
        let err = wait_for_initial_track(&tracker, Duration::from_millis(60)).unwrap_err();
        assert!(err.contains("did not resolve"), "{err}");
        tracker.stop();
    }

    #[test]
    fn sync_tracker_to_coordinator_seeds_when_events_were_already_drained() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = std::env::temp_dir().join(format!("voidview-seed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join(".socket.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = AtomicBool::new(false);
        let clients = r#"[{"address":"0x10","mapped":true,"hidden":false,"at":[0,0],"size":[1920,1080],"monitor":0,"class":"warframe.x64.exe","title":"Warframe","pid":42,"fullscreen":2,"stableId":"1800000c","workspace":{"id":1,"name":"1"}}]"#;
        let monitors = r#"[{"id":0,"name":"DP-1","width":1920,"height":1080,"x":0,"y":0,"scale":1.0,"transform":0,"disabled":false,"activeWorkspace":{"id":1,"name":"1"},"specialWorkspace":{"id":0,"name":""}}]"#;

        std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(Ordering::SeqCst) {
                    if let Ok((mut stream, _)) = listener.accept() {
                        let _ = stream.set_nonblocking(false);
                        let mut buf = [0u8; 64];
                        if let Ok(n) = stream.read(&mut buf) {
                            let cmd = String::from_utf8_lossy(&buf[..n]);
                            let reply = if cmd.contains("clients") {
                                clients
                            } else {
                                monitors
                            };
                            let _ = stream.write_all(reply.as_bytes());
                        }
                    } else {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
            });

            let mut tracker = HyprlandTracker::start(
                HyprlandIpc::at(&sock),
                TrackTarget::Toplevel {
                    identifier: "1800000c".into(),
                    hyprland_address: Some(0x10),
                },
                TrackerOptions {
                    poll_interval: Duration::from_secs(10),
                    ..TrackerOptions::default()
                },
                None,
            )
            .unwrap();
            wait_for_initial_track(&tracker, Duration::from_secs(2)).unwrap();
            // Simulate another consumer having drained the channel before measure_run.
            let _ = tracker.drain_events();
            let mut surface = overlay::FakeSurface::new("DP-1", capture::Scale120::ONE);
            let mut coord = OverlayCoordinator::new();
            assert!(coord.tracked().is_none());
            sync_tracker_to_coordinator(&tracker, &mut coord, &mut surface).unwrap();
            assert!(coord.tracked().is_some());
            coord.set_idle(false, &mut surface).unwrap();
            assert_eq!(coord.mapped_output(), Some("DP-1"));
            tracker.stop();
            stop.store(true, Ordering::SeqCst);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}
