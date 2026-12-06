//! A user-run check of Wayland capture and the production layer-shell surface.

use std::path::PathBuf;

use backends::Monitor;
use platform::paths::Paths;
use runtime::Capability;
use serde::Serialize;

use crate::check::{default_result_path, write_check_report};
use crate::commands::with_session;

pub const HELP: &str = "voidview-cli check wayland [--result PATH]\n\n\
Set Overlay or Full mode, start native Wayland Warframe, and open an interactive game screen.\n\
The check waits 10 seconds for you to focus the game, then displays a magenta cross at its\n\
centre. Click through the cross while it is visible and observe whether the game responds.\n\
Keep the game focused until the cross disappears, then return to the terminal. Run once at each scale\n\
and in windowed and fullscreen modes. The result is written under target/live-checks/.\n\
Captured pixels and window identifiers stay in memory.\n";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Evidence {
    Pass,
    Fail,
    #[default]
    Unverified,
}

#[derive(Default, Serialize)]
struct Report {
    check: &'static str,
    schema: u32,
    unix: u64,
    outcome: &'static str,
    reason: Option<&'static str>,
    capture: Evidence,
    geometry: Evidence,
    visible_marker: Evidence,
    exclusion: Evidence,
    focus: Evidence,
    click_through: Evidence,
    scale_120: Option<u32>,
    logical_size: Option<[u32; 2]>,
    buffer_size: Option<[u32; 2]>,
}

impl Report {
    fn finish(&mut self) {
        let states = [
            self.capture,
            self.geometry,
            self.visible_marker,
            self.exclusion,
            self.focus,
            self.click_through,
        ];
        let unverified_reason = matches!(
            self.reason,
            Some(
                "baseline_ambiguous"
                    | "game_not_focused"
                    | "window_identity"
                    | "focus_probe"
                    | "image_unreadable"
            )
        );
        self.outcome =
            if states.contains(&Evidence::Fail) || (self.reason.is_some() && !unverified_reason) {
                "failed"
            } else if self.reason.is_none() && states.iter().all(|state| *state == Evidence::Pass) {
                "ok"
            } else {
                "unverified"
            };
    }
}

pub fn run(paths: &Paths, result: Option<PathBuf>) -> Result<(), String> {
    let unix = platform::unix_now().unwrap_or(0);
    let path = result.unwrap_or_else(|| default_result_path(paths, "wayland", unix));
    let mut report = Report {
        check: "wayland",
        schema: 1,
        unix,
        ..Report::default()
    };
    let measured = with_session(paths, true, Monitor::Idle, |session| {
        let policy = session.slices().setup.mode.policy();
        if !policy.allows(Capability::Capture) || !policy.allows(Capability::Overlay) {
            return Ok(Err("access_mode"));
        }
        Ok(platform_check::measure(&mut report))
    });
    report.reason = match measured {
        Ok(Ok(())) => None,
        Ok(Err(reason)) => Some(reason),
        Err(_) => Some("runtime"),
    };
    report.finish();
    write_check_report(&path, &report)?;
    println!("wayland: {}; wrote {}", report.outcome, path.display());
    if report.outcome == "ok" {
        Ok(())
    } else {
        Err("wayland check did not pass; see the result file".into())
    }
}

#[cfg(not(target_os = "linux"))]
mod platform_check {
    use super::Report;

    pub fn measure(_: &mut Report) -> Result<(), &'static str> {
        Err("unsupported")
    }
}

#[cfg(target_os = "linux")]
mod platform_check {
    use std::io::{self, IsTerminal, Write};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use capture::{CaptureBackend, Frame, GameWindow, GameWindowSource, SourceKind, WindowHandle};
    use capture_wayland::{HyprClient, HyprlandIpc};
    use overlay::{
        Damage, DrawList, OverlaySurface, Placement, SurfaceConfig, SurfaceEvent, SurfaceTarget,
    };
    use placement::{MarkerKind, MarkerSpec, draw_markers, measure_marker};

    use super::{Evidence, Report};

    const FRAME_TIMEOUT: Duration = Duration::from_secs(10);
    const SURFACE_TIMEOUT: Duration = Duration::from_secs(3);
    const CLICK_TIME: Duration = Duration::from_secs(10);

    fn active(ipc: &HyprlandIpc, address: u64) -> Option<bool> {
        let reply = ipc.query("j/activewindow").ok()?;
        let client: HyprClient = serde_json::from_slice(&reply).ok()?;
        let actual = client.address_value()?;
        Some(actual == address)
    }

    fn wait_config(surface: &mut impl OverlaySurface) -> Result<SurfaceConfig, &'static str> {
        let deadline = Instant::now() + SURFACE_TIMEOUT;
        while Instant::now() < deadline {
            for event in surface
                .wait(Duration::from_millis(50))
                .map_err(|_| "surface")?
            {
                match event {
                    SurfaceEvent::Configured(config) => return Ok(config),
                    SurfaceEvent::Closed | SurfaceEvent::OutputGone => return Err("surface"),
                    SurfaceEvent::FrameReady => {}
                }
            }
        }
        Err("configure_timeout")
    }

    fn wait_frame(surface: &mut impl OverlaySurface) -> Result<(), &'static str> {
        let deadline = Instant::now() + SURFACE_TIMEOUT;
        while Instant::now() < deadline {
            if let Some(event) = surface
                .wait(Duration::from_millis(50))
                .map_err(|_| "surface")?
                .into_iter()
                .next()
            {
                match event {
                    SurfaceEvent::FrameReady => return Ok(()),
                    SurfaceEvent::Closed
                    | SurfaceEvent::OutputGone
                    | SurfaceEvent::Configured(_) => {
                        return Err("surface_changed");
                    }
                }
            }
        }
        Err("frame_timeout")
    }

    fn capture(
        backend: &mut impl CaptureBackend,
        window: &GameWindow,
    ) -> Result<Frame, &'static str> {
        backend
            .capture(window, FRAME_TIMEOUT)
            .map_err(|_| "capture")
    }

    fn marker_for_frame(
        marker: &MarkerSpec,
        config: &SurfaceConfig,
        frame: &Frame,
    ) -> Option<MarkerSpec> {
        let geometry = frame.geometry();
        let logical = geometry.window_logical_rect();
        let size = geometry.buffer_px();
        let surface_size = config.buffer_size();
        let global_x = f64::from(config.logical.x)
            + f64::from(marker.draw_x) * f64::from(config.logical.width)
                / f64::from(surface_size.width);
        let global_y = f64::from(config.logical.y)
            + f64::from(marker.draw_y) * f64::from(config.logical.height)
                / f64::from(surface_size.height);
        let x =
            (global_x - f64::from(logical.x)) * f64::from(size.width) / f64::from(logical.width);
        let y =
            (global_y - f64::from(logical.y)) * f64::from(size.height) / f64::from(logical.height);
        let ratio_x = f64::from(size.width)
            / f64::from(logical.width)
            / (f64::from(surface_size.width) / f64::from(config.logical.width));
        let ratio_y = f64::from(size.height)
            / f64::from(logical.height)
            / (f64::from(surface_size.height) / f64::from(config.logical.height));
        if (ratio_x - 1.0).abs() > 0.02 || (ratio_y - 1.0).abs() > 0.02 {
            return None;
        }
        Some(MarkerSpec {
            ideal_x: x,
            ideal_y: y,
            draw_x: x.round() as i32,
            draw_y: y.round() as i32,
            ..marker.clone()
        })
    }

    // Include the detector's entire displacement range, including partial shifted crosses.
    fn magenta_arm_pixels(
        rgba: &[u8],
        width: u32,
        height: u32,
        marker: &MarkerSpec,
    ) -> Option<u32> {
        let mut count = 0;
        for dy in -10i32..=10 {
            for dx in -10i32..=10 {
                if dx.abs() > 3 && dy.abs() > 3 {
                    continue;
                }
                let x = marker.draw_x + dx;
                let y = marker.draw_y + dy;
                if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
                    return None;
                }
                let at = ((y as usize * width as usize) + x as usize) * 4;
                let pixel = rgba.get(at..at + 3)?;
                if pixel[0] >= 195 && pixel[1] <= 60 && pixel[2] >= 195 {
                    count += 1;
                }
            }
        }
        Some(count)
    }

    fn inspect(frame: &Frame, marker: &MarkerSpec, config: &SurfaceConfig) -> Option<(bool, u32)> {
        let marker = marker_for_frame(marker, config, frame)?;
        let geometry = frame.geometry();
        let size = geometry.buffer_px();
        let mut rgba = Vec::new();
        frame.rgba8(geometry.buffer_rect(), &mut rgba).ok()?;
        let found = measure_marker(&rgba, size.width, size.height, &marker, 3).is_some();
        let magenta = magenta_arm_pixels(&rgba, size.width, size.height, &marker)?;
        Some((found, magenta))
    }

    fn exclusion(visible: bool, first: (bool, u32), last: (bool, u32)) -> Evidence {
        if first.0 || last.0 {
            Evidence::Fail
        } else if visible && first.1 <= 2 && last.1 <= 2 {
            Evidence::Pass
        } else {
            Evidence::Unverified
        }
    }

    fn focus_evidence(
        changed: bool,
        missing: bool,
        samples: usize,
        last: Option<bool>,
    ) -> Evidence {
        if changed || last == Some(false) {
            Evidence::Fail
        } else if missing || samples == 0 || last.is_none() {
            Evidence::Unverified
        } else {
            Evidence::Pass
        }
    }

    fn nonblank(frame: &Frame) -> bool {
        let geometry = frame.geometry();
        let mut rgba = Vec::new();
        if frame.rgba8(geometry.buffer_rect(), &mut rgba).is_err() {
            return false;
        }
        let step = (geometry.buffer_px().width.max(geometry.buffer_px().height) / 256).max(1);
        let mut total = 0;
        let mut light = 0;
        for y in (0..geometry.buffer_px().height).step_by(step as usize) {
            for x in (0..geometry.buffer_px().width).step_by(step as usize) {
                let at = (y as usize * geometry.buffer_px().width as usize + x as usize) * 4;
                total += 1;
                light += usize::from(rgba[at..at + 3].iter().any(|&v| v > 8));
            }
        }
        light * 50 >= total && total > 0
    }

    // A readable picture elsewhere does not prove the marker location was captured.
    fn readable_region(frame: &Frame, marker: &MarkerSpec, config: &SurfaceConfig) -> bool {
        let Some(marker) = marker_for_frame(marker, config, frame) else {
            return false;
        };
        let geometry = frame.geometry();
        let size = geometry.buffer_px();
        let mut rgba = Vec::new();
        if frame.rgba8(geometry.buffer_rect(), &mut rgba).is_err() {
            return false;
        }
        let mut light = 0;
        let mut total = 0;
        for dy in (-32..=32).step_by(4) {
            for dx in (-32..=32).step_by(4) {
                let x = marker.draw_x + dx;
                let y = marker.draw_y + dy;
                if x < 0 || y < 0 || x >= size.width as i32 || y >= size.height as i32 {
                    return false;
                }
                let at = ((y as usize * size.width as usize) + x as usize) * 4;
                total += 1;
                light += usize::from(rgba[at..at + 3].iter().any(|&v| v > 8));
            }
        }
        light * 10 >= total
    }

    fn same_window(source: &mut impl GameWindowSource, window: &GameWindow) -> bool {
        source.find().ok().flatten().is_some_and(|current| {
            current.handle == window.handle
                && current.logical_rect == window.logical_rect
                && current.output == window.output
        })
    }

    fn ask_click() -> Option<bool> {
        if !io::stdin().is_terminal() {
            return None;
        }
        print!("Did clicks through the cross reach the game? [y/n, Enter = unverified] ");
        let _ = io::stdout().flush();
        let mut answer = String::new();
        if io::stdin().read_line(&mut answer).ok()? == 0 {
            return None;
        }
        match answer.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => Some(true),
            "n" | "no" => Some(false),
            _ => None,
        }
    }

    fn observe(
        env: &mut placement::check::Env,
        window: &GameWindow,
        geometry: &capture::FrameGeometry,
        initial: &Frame,
        report: &mut Report,
    ) -> Result<(), &'static str> {
        env.surface
            .map(&SurfaceTarget {
                output: window.output.name.clone(),
                logical: window.output.logical_rect,
            })
            .map_err(|_| "surface")?;
        let config = wait_config(&mut env.surface)?;
        if config.logical != window.output.logical_rect || config.scale != geometry.scale_120() {
            report.geometry = Evidence::Fail;
            return Err("geometry");
        }
        let placement = Placement::from_frame(config.logical, config.scale, geometry)
            .map_err(|_| "geometry")?;
        let rect = placement.game_rect_px();
        let x = (rect.x + rect.width / 2.0).round() as i32;
        let y = (rect.y + rect.height / 2.0).round() as i32;
        let marker = MarkerSpec {
            kind: MarkerKind::KioskTotal,
            name: "centre".into(),
            ideal_x: f64::from(x),
            ideal_y: f64::from(y),
            draw_x: x,
            draw_y: y,
        };
        let baseline = inspect(initial, &marker, &config).ok_or("marker_geometry")?;
        if !readable_region(initial, &marker, &config) {
            report.capture = Evidence::Unverified;
            return Err("image_unreadable");
        }
        if baseline.0 || baseline.1 > 2 {
            return Err("baseline_ambiguous");
        }
        let mut list = DrawList::new(config.buffer_size());
        draw_markers(&mut list, std::slice::from_ref(&marker));
        env.surface
            .present(&list, Damage::Full)
            .map_err(|_| "surface")?;
        wait_frame(&mut env.surface)?;
        println!("Click through the magenta cross while it is visible.");
        std::thread::sleep(Duration::from_millis(400));

        let top = capture(&mut env.backend, window)?;
        let output = capture(&mut env.output_backend, window)?;
        let top_after = capture(&mut env.backend, window)?;
        if !same_window(&mut env.source, window)
            || top.geometry() != geometry
            || top_after.geometry() != geometry
            || output.geometry().source() != SourceKind::Output
            || output.geometry().output() != geometry.output()
            || output.geometry().scale_120() != geometry.scale_120()
        {
            report.geometry = Evidence::Fail;
            return Err("geometry_changed");
        }
        report.geometry = Evidence::Pass;
        if !nonblank(&top)
            || !nonblank(&top_after)
            || !readable_region(&top, &marker, &config)
            || !readable_region(&top_after, &marker, &config)
        {
            report.capture = Evidence::Unverified;
            return Err("image_unreadable");
        }
        let (visible, _) = inspect(&output, &marker, &config).ok_or("marker_geometry")?;
        report.visible_marker = if visible {
            Evidence::Pass
        } else {
            Evidence::Unverified
        };
        let first = inspect(&top, &marker, &config).ok_or("marker_geometry")?;
        let last = inspect(&top_after, &marker, &config).ok_or("marker_geometry")?;
        report.exclusion = exclusion(visible, first, last);
        let deadline = Instant::now() + CLICK_TIME;
        while Instant::now() < deadline {
            for event in env
                .surface
                .wait(Duration::from_millis(100))
                .map_err(|_| "surface")?
            {
                if matches!(
                    event,
                    SurfaceEvent::Closed | SurfaceEvent::OutputGone | SurfaceEvent::Configured(_)
                ) {
                    return Err("surface_changed");
                }
            }
        }
        Ok(())
    }

    pub fn measure(report: &mut Report) -> Result<(), &'static str> {
        let opts = placement::check::Options::default();
        let mut env = placement::check::live_env(&opts).map_err(|_| "environment")?;
        println!("Focus Warframe now. The check starts in 10 seconds.");
        std::thread::sleep(Duration::from_secs(10));
        let window = env.source.find().map_err(|_| "window")?.ok_or("window")?;
        let address = match &window.handle {
            WindowHandle::ForeignToplevel {
                hyprland_address: Some(address),
                ..
            } => *address,
            _ => return Err("window_identity"),
        };
        let ipc = env.ipc.as_ref().ok_or("focus_probe")?.clone();
        if active(&ipc, address) != Some(true) {
            return Err("game_not_focused");
        }
        let initial = capture(&mut env.backend, &window)?;
        let geometry = initial.geometry().clone();
        if geometry.source() != SourceKind::Window {
            report.capture = Evidence::Fail;
            return Err("toplevel_capture");
        }
        if !nonblank(&initial) {
            return Err("image_unreadable");
        }
        report.capture = Evidence::Pass;
        report.scale_120 = Some(geometry.scale_120().get());
        report.logical_size = Some([window.logical_rect.width, window.logical_rect.height]);
        report.buffer_size = Some([geometry.buffer_px().width, geometry.buffer_px().height]);

        let running = Arc::new(AtomicBool::new(true));
        let observed_change = Arc::new(AtomicBool::new(false));
        let missing = Arc::new(AtomicBool::new(false));
        let samples = Arc::new(AtomicUsize::new(0));
        let probe = {
            let (running, changed, missing, samples) = (
                Arc::clone(&running),
                Arc::clone(&observed_change),
                Arc::clone(&missing),
                Arc::clone(&samples),
            );
            let ipc = ipc.clone();
            std::thread::spawn(move || {
                while running.load(Ordering::Relaxed) {
                    samples.fetch_add(1, Ordering::Relaxed);
                    match active(&ipc, address) {
                        Some(true) => {}
                        Some(false) => changed.store(true, Ordering::Relaxed),
                        None => missing.store(true, Ordering::Relaxed),
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            })
        };

        let result = observe(&mut env, &window, &geometry, &initial, report);
        let final_focus = active(&ipc, address);
        running.store(false, Ordering::Relaxed);
        if probe.join().is_err() {
            missing.store(true, Ordering::Relaxed);
        }
        env.surface.unmap();
        env.backend.release();
        env.output_backend.release();
        report.focus = focus_evidence(
            observed_change.load(Ordering::Relaxed),
            missing.load(Ordering::Relaxed),
            samples.load(Ordering::Relaxed),
            final_focus,
        );
        result?;
        println!("Measuring is complete. Return to the terminal to answer the question.");
        report.click_through = match ask_click() {
            Some(true) => Evidence::Pass,
            Some(false) => Evidence::Fail,
            None => Evidence::Unverified,
        };
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use capture::{BufferSize, FrameGeometry, LogicalRect, OutputInfo, Scale120, Transform};

        fn geom(source: SourceKind, rect: LogicalRect) -> FrameGeometry {
            let output = LogicalRect::new(-100, 0, 1000, 800);
            FrameGeometry::new(
                BufferSize::new(rect.width * 8 / 5, rect.height * 8 / 5),
                rect,
                OutputInfo {
                    name: "mock".into(),
                    logical_rect: output,
                    scale: Scale120::new(192).unwrap(),
                },
                Scale120::new(192).unwrap(),
                Transform::Normal,
                source,
            )
            .unwrap()
        }

        fn frame(source: SourceKind, rect: LogicalRect, rgba: Vec<u8>) -> Frame {
            let geometry = geom(source, rect);
            let stride = geometry.buffer_px().width * 4;
            Frame::new(
                geometry,
                capture::PixelLayout::Abgr8888,
                stride,
                rgba.into(),
                1,
                std::time::Instant::now(),
                capture::BackendKind::ExtImageCopyCapture,
            )
            .unwrap()
        }

        fn sample_marker() -> MarkerSpec {
            MarkerSpec {
                kind: MarkerKind::KioskTotal,
                name: "centre".into(),
                ideal_x: 720.0,
                ideal_y: 480.0,
                draw_x: 720,
                draw_y: 480,
            }
        }

        fn config() -> SurfaceConfig {
            SurfaceConfig {
                output: "mock".into(),
                logical: LogicalRect::new(-100, 0, 1000, 800),
                scale: Scale120::new(192).unwrap(),
            }
        }

        fn render_on_gray(size: BufferSize, marker: &MarkerSpec) -> Vec<u8> {
            let mut list = DrawList::new(size);
            draw_markers(&mut list, std::slice::from_ref(marker));
            let mut renderer = overlay::Renderer::new();
            renderer.render_full(&list).unwrap();
            let mut rgba = vec![80; size.width as usize * size.height as usize * 4];
            for (dst, src) in rgba
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(renderer.rgba().unwrap().as_chunks::<4>().0)
            {
                if src[3] != 0 {
                    dst.copy_from_slice(src);
                } else {
                    dst[3] = 255;
                }
            }
            rgba
        }

        #[test]
        fn marker_mapping_handles_fractional_scale_and_window_offset() {
            let config = SurfaceConfig {
                output: "mock".into(),
                logical: LogicalRect::new(-100, 0, 1000, 800),
                scale: Scale120::new(192).unwrap(),
            };
            let window = LogicalRect::new(100, 100, 500, 400);
            let geometry = geom(SourceKind::Window, window);
            let frame = Frame::new(
                geometry,
                capture::PixelLayout::Xrgb8888,
                800 * 4,
                vec![0; 800 * 640 * 4].into(),
                1,
                std::time::Instant::now(),
                capture::BackendKind::ExtImageCopyCapture,
            )
            .unwrap();
            let marker = MarkerSpec {
                kind: MarkerKind::KioskTotal,
                name: "centre".into(),
                ideal_x: 720.0,
                ideal_y: 480.0,
                draw_x: 720,
                draw_y: 480,
            };
            let mapped = marker_for_frame(&marker, &config, &frame).unwrap();
            assert_eq!((mapped.draw_x, mapped.draw_y), (400, 320));
        }

        #[test]
        fn exclusion_requires_positive_control_and_unambiguous_absence() {
            assert_eq!(exclusion(true, (false, 0), (false, 2)), Evidence::Pass);
            assert_eq!(
                exclusion(false, (false, 0), (false, 0)),
                Evidence::Unverified
            );
            assert_eq!(
                exclusion(true, (false, 3), (false, 0)),
                Evidence::Unverified
            );
            assert_eq!(exclusion(true, (true, 29), (false, 0)), Evidence::Fail);
        }

        #[test]
        fn absence_requires_few_magenta_pixels_and_complete_area() {
            let marker = MarkerSpec {
                kind: MarkerKind::KioskTotal,
                name: "centre".into(),
                ideal_x: 12.0,
                ideal_y: 12.0,
                draw_x: 12,
                draw_y: 12,
            };
            let mut rgba = vec![0; 25 * 25 * 4];
            assert_eq!(magenta_arm_pixels(&rgba, 25, 25, &marker), Some(0));
            // A partial marker shifted off both exact axes must remain ambiguous.
            for x in 9..12 {
                let i = (14 * 25 + x) * 4;
                rgba[i..i + 3].copy_from_slice(&[255, 0, 255]);
            }
            assert_eq!(magenta_arm_pixels(&rgba, 25, 25, &marker), Some(3));
            assert_eq!(
                exclusion(true, (false, 3), (false, 0)),
                Evidence::Unverified
            );
            assert_eq!(magenta_arm_pixels(&rgba, 5, 5, &marker), None);
        }

        #[test]
        fn rendered_overlay_positive_control_and_toplevel_leak() {
            let output_rect = config().logical;
            let window_rect = LogicalRect::new(100, 100, 500, 400);
            let marker = sample_marker();
            let output = frame(
                SourceKind::Output,
                output_rect,
                render_on_gray(BufferSize::new(1600, 1280), &marker),
            );
            let clean = frame(SourceKind::Window, window_rect, vec![80; 800 * 640 * 4]);
            let mapped = marker_for_frame(&marker, &config(), &clean).unwrap();
            let leaked = frame(
                SourceKind::Window,
                window_rect,
                render_on_gray(BufferSize::new(800, 640), &mapped),
            );
            assert!(inspect(&output, &marker, &config()).unwrap().0);
            let clean_result = inspect(&clean, &marker, &config()).unwrap();
            let leak_result = inspect(&leaked, &marker, &config()).unwrap();
            assert!(nonblank(&clean));
            assert!(readable_region(&clean, &marker, &config()));
            assert_eq!(exclusion(true, clean_result, clean_result), Evidence::Pass);
            assert_eq!(exclusion(true, clean_result, leak_result), Evidence::Fail);
        }

        #[test]
        fn blank_or_locally_blacked_out_capture_cannot_prove_absence() {
            let rect = LogicalRect::new(100, 100, 500, 400);
            let mut pixels = vec![0; 800 * 640 * 4];
            pixels[0..4].copy_from_slice(&[255, 255, 255, 255]);
            let one_bright_pixel = frame(SourceKind::Window, rect, pixels);
            assert!(!nonblank(&one_bright_pixel));
            let mut pixels = vec![80; 800 * 640 * 4];
            for y in 288..=352 {
                for x in 368..=432 {
                    let i = (y * 800 + x) * 4;
                    pixels[i..i + 4].copy_from_slice(&[0, 0, 0, 255]);
                }
            }
            let blacked_out = frame(SourceKind::Window, rect, pixels);
            assert!(nonblank(&blacked_out));
            assert!(!readable_region(&blacked_out, &sample_marker(), &config()));
        }

        #[test]
        fn focus_requires_samples_and_a_valid_final_observation() {
            assert_eq!(focus_evidence(false, false, 1, Some(true)), Evidence::Pass);
            assert_eq!(focus_evidence(false, false, 1, Some(false)), Evidence::Fail);
            assert_eq!(focus_evidence(true, false, 1, Some(true)), Evidence::Fail);
            assert_eq!(
                focus_evidence(false, false, 0, Some(true)),
                Evidence::Unverified
            );
            assert_eq!(
                focus_evidence(false, true, 1, Some(true)),
                Evidence::Unverified
            );
            assert_eq!(focus_evidence(false, false, 1, None), Evidence::Unverified);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_failed_evidence_cannot_pass() {
        let mut report = Report {
            capture: Evidence::Pass,
            geometry: Evidence::Pass,
            visible_marker: Evidence::Pass,
            exclusion: Evidence::Pass,
            focus: Evidence::Pass,
            click_through: Evidence::Pass,
            ..Report::default()
        };
        report.finish();
        assert_eq!(report.outcome, "ok");
        report.reason = Some("focus_probe");
        report.finish();
        assert_eq!(report.outcome, "unverified");
        report.reason = Some("runtime");
        report.finish();
        assert_eq!(report.outcome, "failed");
        report.reason = None;
        report.click_through = Evidence::Unverified;
        report.finish();
        assert_eq!(report.outcome, "unverified");
        report.exclusion = Evidence::Fail;
        report.finish();
        assert_eq!(report.outcome, "failed");
    }
}
