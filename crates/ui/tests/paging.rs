//! Pager sizing, pointer tolerance and keyboard paging through actual window layouts.
use i_slint_backend_testing::{ElementHandle, TestingBackend, TestingBackendOptions};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, PhysicalSize};
use ui::view::{Page, ViewContext, pages};

fn find(ui: &ui::MainWindow, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(ui, label)
        .next()
        .unwrap_or_else(|| panic!("missing {label}"))
}

fn action(ui: &ui::MainWindow, key: impl Into<slint::SharedString> + Copy) {
    for event in [
        WindowEvent::KeyPressed { text: key.into() },
        WindowEvent::KeyPressRepeated { text: key.into() },
        WindowEvent::KeyReleased { text: key.into() },
    ] {
        ui.window().dispatch_event(event);
    }
}

fn luminance(pixel: slint::Rgba8Pixel) -> f64 {
    let linear = |component: u8| {
        let srgb = f64::from(component) / 255.0;
        if srgb <= 0.04045 {
            srgb / 12.92
        } else {
            ((srgb + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(pixel.r) + 0.7152 * linear(pixel.g) + 0.0722 * linear(pixel.b)
}

fn selling_page(ui: &ui::MainWindow, page: u8) {
    ui.set_selling_can_previous(page > 1);
    ui.set_selling_can_next(page < 3);
    ui.set_selling_page_label(
        match page {
            1 => "1–20 of 47 · Page 1 of 3",
            2 => "21–40 of 47 · Page 2 of 3",
            _ => "41–47 of 47 · Page 3 of 3",
        }
        .into(),
    );
}

#[test]
fn visible_pagers_fit_the_viewport_and_support_boundary_focus() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let ui = ui::MainWindow::new().unwrap();
    ui.set_pages(slint::ModelRc::new(slint::VecModel::from(pages(
        &runtime::Slices::default(),
        &ViewContext::default(),
    ))));
    ui.set_collection_page_label("25 matches".into());
    ui.set_collection_can_next(true);
    ui.set_collection_can_previous(true);
    ui.set_mastery_helper_page_label("25 suggestions".into());
    ui.set_mastery_helper_can_next(true);
    ui.set_mastery_helper_can_previous(true);
    ui.set_relic_browse_page_label("25 relics".into());
    ui.set_relic_browse_can_next(true);
    ui.set_relic_browse_can_previous(true);
    ui.set_relic_page_label("25 relics".into());
    ui.set_relic_can_next(true);
    ui.set_relic_can_previous(true);
    ui.set_riven_page_label("25 rolls".into());
    ui.set_riven_can_next(true);
    ui.set_riven_can_previous(true);
    ui.set_selling_page_label("25 items".into());
    ui.set_selling_can_next(true);
    ui.set_selling_can_previous(true);
    ui.show().unwrap();

    for (width, height, scale) in [(1280.0, 800.0, 1.0), (900.0, 560.0, 1.6)] {
        ui.window().dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        ui.window().set_size(PhysicalSize::new(
            (width * scale) as u32,
            (height * scale) as u32,
        ));
        ui.window().dispatch_event(WindowEvent::Resized {
            size: LogicalSize::new(width, height),
        });

        for (page, context) in [
            (Page::Collection, "Collection"),
            (Page::Foundry, "Foundry"),
            (Page::Collection, "Mastery Helper"),
            (Page::Relics, "Relic Browse"),
            (Page::Relics, "Relic Planner"),
            (Page::Rivens, "Rivens"),
            (Page::Market, "Selling"),
        ] {
            ui.set_mastery_helper_open(context == "Mastery Helper");
            ui.set_relic_view(i32::from(context == "Relic Planner"));
            ui.set_page(page.index() as i32);
            let _ = ui.window().take_snapshot().unwrap();
            let pager = find(&ui, &format!("{context} pagination"));
            let previous = find(&ui, &format!("Previous {context} page"));
            let next = find(&ui, &format!("Next {context} page"));
            let p = pager.absolute_position();
            let previous_p = previous.absolute_position();
            let next_p = next.absolute_position();
            assert!(previous_p.x + previous.size().width <= next_p.x);
            for control in [previous, next] {
                let size = control.size();
                let pos = control.absolute_position();
                assert!(size.width >= 36.0 && size.height >= 36.0);
                assert!(pos.y > height - 72.0 && pos.y + size.height <= height);
                assert!(pos.x >= p.x && pos.x + size.width <= width - 12.0);
                assert_eq!(control.accessible_enabled(), Some(true));
            }
            eprintln!(
                "{context} @ {scale}x: 36×36 logical targets, pager y={}",
                p.y
            );
        }
    }

    let weak = ui.as_weak();
    ui.on_selling_next(move || {
        let ui = weak.unwrap();
        let page = if ui.get_selling_can_previous() { 3 } else { 2 };
        selling_page(&ui, page);
    });
    let weak = ui.as_weak();
    ui.on_selling_previous(move || {
        let ui = weak.unwrap();
        let page = if ui.get_selling_can_next() { 1 } else { 2 };
        selling_page(&ui, page);
    });
    selling_page(&ui, 1);
    let _ = ui.window().take_snapshot().unwrap();
    let previous = find(&ui, "Previous Selling page");
    let next = find(&ui, "Next Selling page");
    assert_eq!(previous.accessible_enabled(), Some(false));
    let p = next.absolute_position();
    // The pointer well beyond the glyph, near the top-left edge, is still inside the target.
    let position = LogicalPosition::new(p.x + 2.0, p.y + 2.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    assert_eq!(ui.get_selling_page_label(), "21–40 of 47 · Page 2 of 3");
    action(&ui, Key::Return);
    assert_eq!(ui.get_selling_page_label(), "41–47 of 47 · Page 3 of 3");
    assert_eq!(next.accessible_enabled(), Some(false));
    let image = ui.window().take_snapshot().unwrap();
    let p = previous.absolute_position();
    let y = ((p.y + 18.0) * 1.6) as usize;
    let pixel = |x: f32| image.as_slice()[y * image.width() as usize + (x * 1.6) as usize];
    let border = luminance(pixel(p.x + 1.0));
    let background = luminance(pixel(p.x - 2.0));
    let contrast = (border.max(background) + 0.05) / (border.min(background) + 0.05);
    assert!(
        contrast >= 3.0,
        "focused pager border has {contrast:.2}:1 contrast in grayscale"
    );
    eprintln!("compact focused pager border: {contrast:.2}:1 contrast in grayscale");

    action(&ui, " ");
    assert_eq!(ui.get_selling_page_label(), "21–40 of 47 · Page 2 of 3");

    ui.set_selling_can_previous(false);
    ui.set_selling_can_next(false);
    ui.set_selling_page_label("4 items".into());
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "Previous Selling page")
            .next()
            .is_none()
    );
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "Next Selling page")
            .next()
            .is_none()
    );
    find(&ui, "4 items");
}
