//! The common screen-scan control dispatches from outside the Rivens page.
use i_slint_backend_testing::{ElementHandle, TestingBackend, TestingBackendOptions};
use runtime::access::{AccessMode, PersistedSetup, Preferences};
use runtime::fake::FakeBackend;
use runtime::overlay::{OverlayBackend, OverlayFeed, OverlayScanStatus};
use runtime::{BackendError, CancelToken, Observation, Runtime};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, PhysicalSize};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ui::shell::{Shell, ShellOptions};
use ui::view::Page;

struct Host;
impl OverlayBackend for Host {
    fn run(
        &self,
        feed: OverlayFeed,
        cancel: &CancelToken,
        ready: Box<dyn FnOnce(Result<(), BackendError>) + Send>,
    ) -> Result<(), BackendError> {
        ready(Ok(()));
        let mut seen = 0;
        while !cancel.is_cancelled() {
            let scan = feed.snapshot().slices.overlay_scan.clone();
            if scan.requested_at.is_some() && scan.sequence != seen {
                seen = scan.sequence;
                feed.overlay_scan_status(seen, OverlayScanStatus::Reward);
            }
            cancel.sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}

#[test]
fn accessible_button_dispatches_a_shared_scan_from_timers() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let fake = Arc::new(FakeBackend::new().with_setup(PersistedSetup {
        mode: AccessMode::Overlay,
        preferences: Preferences::default(),
    }));
    let runtime = Runtime::start_with_overlay(fake.backends(), Some(Arc::new(Host)), true).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Timers,
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.show().unwrap();
    let start = Instant::now();
    loop {
        shell.pump();
        if let Some(sink) = fake.monitor_sinks().last() {
            assert!(sink.send(Observation::GameProcess { running: true }));
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    loop {
        shell.pump();
        if ui.get_overlay_can_scan() {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    for scale in [1.0, 1.6] {
        ui.window().dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        ui.window().set_size(PhysicalSize::new(
            (900.0 * scale) as u32,
            (560.0 * scale) as u32,
        ));
        ui.window().dispatch_event(WindowEvent::Resized {
            size: LogicalSize::new(900.0, 560.0),
        });
        let image = ui.window().take_snapshot().unwrap();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-output/scan-control/{scale}.png"
        ));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
        let mut encoder = png::Encoder::new(file, image.width(), image.height());
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(image.as_bytes())
            .unwrap();
        let button = ElementHandle::find_by_accessible_label(ui, "Scan Screen")
            .next()
            .unwrap();
        let position = button.absolute_position();
        let size = button.size();
        assert!(position.x >= 0.0 && position.x + size.width <= 900.0);
        assert!(position.y > 0.0 && position.y + size.height < 40.0);
        assert!(size.width >= 100.0 && size.height >= 28.0);
    }
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    ui.window().take_snapshot().unwrap();
    let button = ElementHandle::find_by_accessible_label(ui, "Scan Screen")
        .next()
        .unwrap();
    let pos = button.absolute_position();
    let size = button.size();
    let position = LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    loop {
        shell.pump();
        if ui.get_overlay_scan_status().contains("Relic rewards") {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "scan did not dispatch: {}",
            ui.get_overlay_scan_status()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(shell.slices().overlay_scan.requested_at.is_some());
    let sequence = shell.slices().overlay_scan.sequence;
    for event in [
        WindowEvent::KeyPressed {
            text: Key::Return.into(),
        },
        WindowEvent::KeyReleased {
            text: Key::Return.into(),
        },
    ] {
        ui.window().dispatch_event(event);
    }
    loop {
        shell.pump();
        if shell.slices().overlay_scan.sequence > sequence {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "keyboard scan did not dispatch"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    ui.hide().unwrap();
    runtime.shutdown();
}
