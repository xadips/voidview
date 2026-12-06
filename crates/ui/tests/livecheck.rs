#![cfg(feature = "live-checks")]

//! The live-check page and its result file on the headless testing backend: the checklist, the
//! REFLOW paragraph's readings at scale 1.0 and 1.6, and the file written. No display server is
//! touched. One test per process because the platform can only be set once.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use i_slint_backend_testing::{TestingBackend, TestingBackendOptions, mock_elapsed_time};
use runtime::Runtime;
use runtime::fake::FakeBackend;
use slint::platform::WindowEvent;
use slint::{ComponentHandle, Model};
use ui::livecheck::{CHECKS, CheckKind};
use ui::renderer::{Renderer, Selection};
use ui::shell::{LiveCheckOptions, Shell, ShellOptions};

fn out_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-tests")
}

fn save_png(buffer: &slint::SharedPixelBuffer<slint::Rgba8Pixel>, name: &str) {
    if std::env::var_os("VOIDVIEW_TEST_SCREENSHOTS").is_none() {
        return;
    }
    std::fs::create_dir_all(out_dir()).unwrap();
    let file = std::io::BufWriter::new(std::fs::File::create(out_dir().join(name)).unwrap());
    let mut encoder = png::Encoder::new(file, buffer.width(), buffer.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(buffer.as_bytes())
        .unwrap();
}

fn settle(shell: &Shell, snapshot: Option<&str>) {
    mock_elapsed_time(Duration::from_millis(10));
    let image = shell.window().window().take_snapshot().unwrap();
    mock_elapsed_time(Duration::from_millis(10));
    if let Some(name) = snapshot {
        save_png(&image, name);
    }
}

fn set_scale(shell: &Shell, scale: f32) {
    let window = shell.window().window();
    window.dispatch_event(WindowEvent::ScaleFactorChanged {
        scale_factor: scale,
    });
    // The testing window converts sizes at scale 1: record the physical size, then announce
    // the logical one, as a real backend does.
    window.set_size(slint::PhysicalSize::new(
        (1180.0 * scale).round() as u32,
        (760.0 * scale).round() as u32,
    ));
    window.dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(1180.0, 760.0),
    });
}

#[test]
fn the_live_check_records_answers_readings_and_scales() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();

    let directory = tempfile::tempdir().unwrap();
    let result_path = directory.path().join("target").join("shell-1.json");
    let runtime = Runtime::start(Arc::new(FakeBackend::new()).backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            selection: Some(Selection {
                requested: None,
                selected: Renderer::Software,
                fallback: Some("femtovg-wgpu: no GPU-backed adapter".into()),
            }),
            live_check: Some(LiveCheckOptions {
                kind: CheckKind::Shell,
                result_path: result_path.clone(),
                fake_session: true,
            }),
            ..ShellOptions::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.show().unwrap();

    // The live-check page is the one after the eight destinations, and open at start.
    assert_eq!(ui.get_page(), ui::view::Page::ALL.len() as i32);
    assert!(ui.get_live_check());
    assert_eq!(ui.get_checks().row_count(), CHECKS.len());
    assert!(ui.get_live_environment().contains("SOFTWARE RENDERER"));
    assert!(ui.get_live_environment().contains("SCALE 1.00"));
    let diagnostics = shell.page_data(ui::view::Page::Diagnostics).unwrap();
    assert!(
        diagnostics
            .sections
            .iter()
            .flat_map(|s| s.rows.iter().collect::<Vec<_>>())
            .any(|row| row.label == "RENDERER"
                && row
                    .value
                    .contains("fallback: femtovg-wgpu: no GPU-backed adapter"))
    );
    settle(&shell, Some("live-check-1.0.png"));

    // Checklist answers go to the recorder and the page.
    ui.invoke_check_status(1, 1);
    ui.invoke_check_status(2, 2);
    ui.invoke_check_notes(2, "title bar smeared".into());
    ui.invoke_check_status(40, 1);
    assert_eq!(ui.get_checks().row_data(1).unwrap().status, 1);
    assert_eq!(ui.get_checks().row_data(2).unwrap().status, 2);
    assert_eq!(ui.get_checks().row_data(0).unwrap().status, 0);

    // REFLOW at scale 1.0: the paragraph grows, the gap to the bar stays 4 px.
    ui.invoke_toggle_reflow();
    assert!(ui.get_reflow_long());
    settle(&shell, Some("live-check-1.0-long.png"));
    assert!(
        ui.get_live_reflow().contains("LONG TEXT"),
        "{}",
        ui.get_live_reflow()
    );
    ui.invoke_toggle_reflow();
    settle(&shell, None);
    assert!(
        ui.get_live_reflow().contains("SHORT TEXT"),
        "{}",
        ui.get_live_reflow()
    );

    // The same at scale 1.6, without recreating the window.
    set_scale(&shell, 1.6);
    settle(&shell, Some("live-check-1.6.png"));
    assert!(
        ui.get_live_environment().contains("SCALE 1.60"),
        "{}",
        ui.get_live_environment()
    );
    ui.invoke_toggle_reflow();
    settle(&shell, Some("live-check-1.6-long.png"));
    ui.invoke_toggle_reflow();
    settle(&shell, None);

    let result = shell.live_result().expect("this is a live check");
    assert_eq!(result.reflow_toggles, 4);
    assert_eq!(result.display.scale_factors_seen, [1.0, 1.6]);
    let readings = &result.reflow_readings;
    for scale in [1.0f32, 1.6] {
        let short = readings
            .iter()
            .find(|r| !r.long_text && (r.scale - scale).abs() < 1e-3)
            .unwrap_or_else(|| panic!("no short reading at {scale}: {readings:?}"));
        let long = readings
            .iter()
            .rfind(|r| r.long_text && (r.scale - scale).abs() < 1e-3)
            .unwrap_or_else(|| panic!("no long reading at {scale}: {readings:?}"));
        assert!(long.height >= short.height * 2.0, "{long:?} vs {short:?}");
        for reading in readings.iter().filter(|r| (r.scale - scale).abs() < 1e-3) {
            assert!(
                (reading.gap - 4.0).abs() < 1e-2,
                "stale layout: {reading:?}"
            );
        }
    }

    // The file.
    let written = shell.save_live_result().expect("a live check").unwrap();
    assert_eq!(written, result_path);
    let text = std::fs::read_to_string(&result_path).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["check"], "shell");
    assert_eq!(json["fake_session"], true);
    assert_eq!(json["renderer"]["selected"], "software");
    assert_eq!(
        json["renderer"]["fallback"],
        "femtovg-wgpu: no GPU-backed adapter"
    );
    assert_eq!(json["renderer"]["rendering_notifier"], "unsupported");
    assert_eq!(json["checklist"][1]["status"], "pass");
    assert_eq!(json["checklist"][2]["status"], "fail");
    assert_eq!(json["checklist"][2]["notes"], "title bar smeared");
    assert_eq!(json["checklist"][0]["status"], "untested");
    assert_eq!(
        json["display"]["scale_factors_seen"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    if let Ok(home) = std::env::var("HOME") {
        assert!(!text.contains(&home), "no home path in the result file");
    }
    runtime.shutdown();
}
