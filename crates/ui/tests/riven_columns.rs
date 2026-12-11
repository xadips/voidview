//! Owned Riven layout, settings, and scroll behavior through the shell.
use crate::harness;
use crate::harness::press;
use std::sync::Arc;

use i_slint_backend_testing::ElementHandle;
use platform::paths::Paths;
use runtime::Runtime;
use runtime::fake::FakeBackend;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, PhysicalSize, VecModel,
};
use ui::shell::{Shell, ShellOptions};
use ui::view::{Page, ViewContext, pages};

fn card(name: &str, long: bool) -> ui::RivenCard {
    let text = if long {
        "+100% Additional Combo Count Chance against enemies with exceptionally long descriptive names and repeated qualifying phrases describing conditional heavy attacks and companion weapon interactions"
    } else {
        "+100% Critical Chance"
    };
    let stat = ui::RivenStat {
        text: text.into(),
        grade: "A".into(),
        curse: false,
        quality: 0.5,
        accessible_detail: format!("{name} stat").into(),
    };
    ui::RivenCard {
        weapon: name.into(),
        title_affix: "".into(),
        polarity_mark: "".into(),
        grade_summary: "".into(),
        summary: "Rank 8".into(),
        details: "Fixture".into(),
        lines: 1,
        stats: ModelRc::new(VecModel::from(vec![stat])),
    }
}

fn item(ui: &ui::MainWindow, name: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(ui, &format!("{name}; Rank 8; Fixture"))
        .next()
        .unwrap_or_else(|| {
            panic!(
                "missing card {name}; page {}, public {}, rows {}",
                ui.get_page(),
                ui.get_riven_public(),
                ui.get_riven_rows().row_count()
            )
        })
}

fn resize(ui: &ui::MainWindow, width: u32, height: u32, scale: f32) {
    let window = ui.window();
    window.dispatch_event(WindowEvent::ScaleFactorChanged {
        scale_factor: scale,
    });
    window.set_size(PhysicalSize::new(
        (width as f32 * scale) as u32,
        (height as f32 * scale) as u32,
    ));
    window.dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(width as f32, height as f32),
    });
    window.take_snapshot().unwrap();
}

fn click(ui: &ui::MainWindow, label: &str) {
    harness::click_at(ui, harness::center(&harness::element(ui, label)), false);
}

// Scroll until the actual pointer target is visible, regardless of preceding Settings controls.
fn reveal(ui: &ui::MainWindow, label: &str, height: f32) {
    for _ in 0..40 {
        let target = ElementHandle::find_by_accessible_label(ui, label).next();
        let delta = if let Some(target) = target {
            let y = target.absolute_position().y;
            if y >= 40.0 && y + target.size().height <= height - 26.0 {
                return;
            }
            if y < 40.0 { 120.0 } else { -120.0 }
        } else {
            -120.0
        };
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(500.0, height / 2.0),
            delta_x: 0.0,
            delta_y: delta,
        });
        ui.window().take_snapshot().unwrap();
    }
    panic!("could not reveal {label}");
}

// SetupButton draws a platinum border for keyboard focus; unfocused density controls use
// gold when selected and gray otherwise. Inspect the rendered border while traversing Tab stops.
fn tab_to_density(ui: &ui::MainWindow, label: &str, height: f32) {
    for _ in 0..80 {
        press(ui, Key::Tab);
        let image = ui.window().take_snapshot().unwrap();
        if let Some(target) = ElementHandle::find_by_accessible_label(ui, label).next() {
            let p = target.absolute_position();
            let size = target.size();
            if p.y >= 40.0 && p.y + size.height <= height - 26.0 {
                let x = (p.x + size.width / 2.0).round() as usize;
                let y = p.y.round() as usize;
                let pixel = image.as_slice()[y * image.width() as usize + x];
                if [pixel.r, pixel.g, pixel.b] == [0xe8, 0xeb, 0xef] {
                    return;
                }
            }
        }
    }
    panic!("Tab did not focus {label}");
}

fn capture(ui: &ui::MainWindow, name: &str) {
    let Some(directory) = std::env::var_os("VOIDVIEW_DENSITY_CAPTURE_DIR") else {
        return;
    };
    let image = ui.window().take_snapshot().unwrap();
    harness::write_png(&image, &std::path::Path::new(&directory).join(name));
}

#[test]
fn owned_columns_reflow_and_restore_the_saved_setting() {
    harness::set_headless_platform(false);
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    std::fs::create_dir_all(&paths.config).unwrap();
    std::fs::write(paths.config.join("timer-columns"), "3\n").unwrap();
    let ui = ui::MainWindow::new().unwrap();
    ui.set_pages(ModelRc::new(VecModel::from(pages(
        &runtime::Slices::default(),
        &ViewContext::default(),
    ))));
    ui.set_page(Page::Rivens.index() as i32);
    let weak = ui.as_weak();
    ui.on_density_selected(move |value| {
        if let Some(ui) = weak.upgrade() {
            ui.set_density_preference(value);
        }
    });
    ui.set_riven_public(false);
    ui.set_riven_can_inventory(true);
    ui.set_riven_rows(ModelRc::new(VecModel::from(vec![
        card("Alpha", true),
        card("Beta", false),
        card("Gamma", false),
        card("Delta", false),
        card("Epsilon", false),
        card("Zeta", false),
        card("Eta", false),
    ])));
    ui.show().unwrap();
    assert_eq!(ui.get_density_preference(), 0);

    for scale in [1.0, 1.6] {
        for width in [900, 1600] {
            resize(&ui, width, 900, scale);
            let first = item(&ui, "Alpha");
            let second = item(&ui, "Beta");
            let third = item(&ui, "Gamma");
            if width == 900 {
                assert!((first.absolute_position().x - second.absolute_position().x).abs() < 1.0);
                assert!(
                    second.absolute_position().y
                        >= first.absolute_position().y + first.size().height
                );
            } else {
                assert!(first.size().width >= 440.0);
                assert!((first.size().width - second.size().width).abs() < 1.0);
                assert!((first.absolute_position().y - second.absolute_position().y).abs() < 1.0);
                assert!(second.absolute_position().x > first.absolute_position().x);
                assert!(
                    third.absolute_position().y
                        >= first.absolute_position().y + first.size().height
                );
                let stat = ElementHandle::find_by_accessible_label(&ui, "Alpha stat")
                    .next()
                    .unwrap();
                let label = stat
                    .query_descendants()
                    .match_id("RivenStatRow::stat-label")
                    .find_all();
                let label = label.first().expect("stat label");
                let text = label.query_descendants().match_id("Label::t").find_all();
                let text = text.first().expect("stat text");
                assert!(text.size().height > 20.0);
                assert!(stat.size().height >= text.size().height + 10.0);
                assert!(first.size().height >= stat.size().height);
            }
        }
    }

    for scale in [1.0, 1.6] {
        resize(&ui, 900, 560, scale);
        assert!(item(&ui, "Beta").absolute_position().y > item(&ui, "Alpha").absolute_position().y);
        resize(&ui, 1000, 900, scale);
        assert!(item(&ui, "Beta").absolute_position().y > item(&ui, "Alpha").absolute_position().y);
        resize(&ui, 1030, 900, scale);
        let first = item(&ui, "Alpha");
        let second = item(&ui, "Beta");
        assert!((first.absolute_position().y - second.absolute_position().y).abs() < 1.0);
        assert!(first.size().width >= 440.0 && second.size().width >= 440.0);
        assert!((item(&ui, "Gamma").size().width - first.size().width).abs() < 1.0);
    }
    ui.set_riven_public(true);
    resize(&ui, 1600, 900, 1.0);
    assert!(item(&ui, "Beta").absolute_position().y > item(&ui, "Alpha").absolute_position().y);
    ui.set_riven_public(false);

    ui.invoke_density_selected(1);
    resize(&ui, 1030, 900, 1.0);
    assert!(item(&ui, "Beta").absolute_position().y > item(&ui, "Alpha").absolute_position().y);
    ui.invoke_density_selected(2);
    resize(&ui, 900, 560, 1.0);
    assert_eq!(ui.get_density_preference(), 2);
    assert!(item(&ui, "Beta").absolute_position().y > item(&ui, "Alpha").absolute_position().y);

    // The same focused list remains usable after content height changes on resize.
    click(&ui, "REFRESH INVENTORY");
    for _ in 0..4 {
        press(&ui, Key::Tab);
    }
    let first = item(&ui, "Alpha");
    let original_y = first.absolute_position().y;
    press(&ui, Key::End);
    ui.window().take_snapshot().unwrap();
    assert!(first.absolute_position().y < original_y);
    resize(&ui, 1600, 560, 1.0);
    let list = ElementHandle::find_by_accessible_label(
        &ui,
        "Owned Rivens. Use arrow keys, Page Up, Page Down, Home and End to scroll",
    )
    .next()
    .unwrap();
    let last = item(&ui, "Eta");
    assert!(
        last.absolute_position().y + last.size().height
            <= list.absolute_position().y + list.size().height + 1.0
    );
    press(&ui, Key::Home);
    ui.window().take_snapshot().unwrap();
    assert!((item(&ui, "Alpha").absolute_position().y - list.absolute_position().y).abs() < 2.0);
    press(&ui, Key::End);
    resize(&ui, 900, 560, 1.0);
    press(&ui, Key::Home);
    ui.window().take_snapshot().unwrap();
    assert!((item(&ui, "Alpha").absolute_position().y - original_y).abs() < 2.0);

    ui.set_page(Page::Setup.index() as i32);
    resize(&ui, 1600, 900, 1.0);
    capture(&ui, "settings-wide.png");
    reveal(&ui, "Spacious density", 900.0);
    let two = ElementHandle::find_by_accessible_label(&ui, "Compact density")
        .next()
        .unwrap();
    assert_eq!(two.accessible_checked(), Some(true));
    two.invoke_accessible_default_action();
    assert_eq!(ui.get_density_preference(), 2);
    let auto = ElementHandle::find_by_accessible_label(&ui, "Automatic density")
        .next()
        .unwrap();
    auto.invoke_accessible_default_action();
    assert_eq!(ui.get_density_preference(), 0);
    let one = ElementHandle::find_by_accessible_label(&ui, "Spacious density")
        .next()
        .unwrap();
    one.invoke_accessible_default_action();
    assert_eq!(ui.get_density_preference(), 1);
    two.invoke_accessible_default_action();
    assert_eq!(ui.get_density_preference(), 2);

    click(&ui, "Spacious density");
    assert_eq!(ui.get_density_preference(), 1);
    press(&ui, Key::RightArrow);
    assert_eq!(ui.get_density_preference(), 2);
    press(&ui, Key::Home);
    assert_eq!(ui.get_density_preference(), 0);
    press(&ui, Key::End);
    assert_eq!(ui.get_density_preference(), 2);
    for scale in [1.0, 1.6] {
        resize(&ui, 900, 900, scale);
        if scale == 1.6 {
            capture(&ui, "settings-fractional.png");
        }
        for label in ["Automatic density", "Spacious density", "Compact density"] {
            let control = ElementHandle::find_by_accessible_label(&ui, label)
                .next()
                .unwrap();
            let position = control.absolute_position();
            let size = control.size();
            assert!(size.width > 0.0 && position.x >= 0.0 && position.x + size.width <= 900.0);
        }
    }
    ui.set_setup_configured(true);
    ui.set_setup_can_confirm(true);
    ui.set_page(Page::Rivens.index() as i32);
    ui.window().take_snapshot().unwrap();
    ui.set_page(Page::Setup.index() as i32);
    resize(&ui, 900, 560, 1.0);
    capture(&ui, "settings-minimum.png");
    let access = ElementHandle::find_by_accessible_label(&ui, "FULL")
        .next()
        .unwrap();
    let original = access.absolute_position().y;
    let thumb = ElementHandle::find_by_element_id(&ui, "VerticalScrollBar::thumb")
        .next()
        .expect("Settings shows a draggable scrollbar");
    let point = thumb.absolute_position();
    let size = thumb.size();
    let start = LogicalPosition::new(point.x + size.width / 2.0, point.y + size.height / 2.0);
    let end = LogicalPosition::new(start.x, start.y + 90.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: start,
        button: PointerEventButton::Left,
    });
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position: end });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: end,
        button: PointerEventButton::Left,
    });
    ui.window().take_snapshot().unwrap();
    assert!(
        access.absolute_position().y < original,
        "drag scrolls Settings"
    );
    ui.set_page(Page::Rivens.index() as i32);
    ui.window().take_snapshot().unwrap();
    ui.set_page(Page::Setup.index() as i32);
    ui.window().take_snapshot().unwrap();
    click(&ui, "FULL");
    tab_to_density(&ui, "Automatic density", 560.0);
    press(&ui, Key::Home);
    assert_eq!(ui.get_density_preference(), 0);
    press(&ui, Key::RightArrow);
    assert_eq!(ui.get_density_preference(), 1);
    let selected = ElementHandle::find_by_accessible_label(&ui, "Spacious density")
        .next()
        .unwrap();
    assert!(selected.absolute_position().y >= 0.0);
    assert!(selected.absolute_position().y + selected.size().height <= 560.0);

    ui.hide().unwrap();
    drop(ui);

    let fake = Arc::new(FakeBackend::new());
    let runtime = Runtime::start(fake.backends()).unwrap();
    let options = ShellOptions {
        page: Page::Rivens,
        paths: Some(paths.clone()),
        ..Default::default()
    };
    let shell = Shell::new(runtime.clone(), options.clone()).unwrap();
    assert_eq!(shell.window().get_density_preference(), 0);
    shell.window().invoke_density_selected(2);
    shell.window().invoke_rounded_corners_selected(true);
    drop(shell);
    let reopened = Shell::new(runtime.clone(), options).unwrap();
    assert_eq!(reopened.window().get_density_preference(), 2);
    assert!(reopened.window().get_rounded_corners());
    drop(reopened);
    runtime.shutdown();
}
