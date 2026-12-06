//! The relic planner on the headless Slint backend with cached fixture data.
use super::snapshot;
use i_slint_backend_testing::{
    ElementHandle, TestingBackend, TestingBackendOptions, mock_elapsed_time,
};
use runtime::Runtime;
use runtime::fake::FakeBackend;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model, PhysicalSize};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ui::shell::{Shell, ShellOptions};
use ui::view::Page;
use warframe_acquisition::{PriceTable, RelicRewardIndex};

fn save_snapshot(buffer: &slint::SharedPixelBuffer<slint::Rgba8Pixel>, scale: f32) {
    if std::env::var_os("VOIDVIEW_TEST_SCREENSHOTS").is_none() {
        return;
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/test-output/screenshots/relics-ready-{scale:.1}.png"
    ));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut encoder = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(path).unwrap()),
        buffer.width(),
        buffer.height(),
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(buffer.as_bytes())
        .unwrap();
}

#[test]
fn filters_results_and_keyboard_controls_work_headlessly() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let index = RelicRewardIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","vaulted":false,"rewards":[{"chance":100,"item":{"name":"Part A"}}]},
      {"uniqueName":"/Lotus/Types/Game/Projections/A1Platinum","name":"Lith A1 Radiant","vaulted":false,"rewards":[{"chance":100,"item":{"name":"Part A"}}]},
      {"uniqueName":"/Lotus/Types/Game/Projections/B1Bronze","name":"Axi B1 Intact","vaulted":true,"rewards":[{"chance":100,"item":{"name":"Part A"}}]},
      {"uniqueName":"/Lotus/Types/Game/Projections/B1Platinum","name":"Axi B1 Radiant","vaulted":true,"rewards":[{"chance":100,"item":{"name":"Part A"}}]}
    ]"#).unwrap();
    let prices = PriceTable::from_dump_json(
        br#"{"Part A":[{"order_type":"sell","median":20,"volume":4}]}"#,
        "2026-07-27",
    )
    .unwrap();
    let fake = Arc::new(
        FakeBackend::new()
            .with_cached_relic_catalog(index, 10)
            .with_cached_prices(prices),
    );
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Relics,
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.show().unwrap();
    ui.invoke_relic_set_view(1);
    assert_eq!(ui.get_relic_owned(), 1);
    assert_eq!(ui.get_relic_rows().row_count(), 0);
    ui.invoke_relic_set_owned(0);
    let started = Instant::now();
    while ui.get_relic_rows().row_count() != 2 {
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
        shell.pump();
    }
    assert_eq!(ui.get_relic_rows().row_data(0).unwrap().name, "Axi B1");
    ui.invoke_relic_set_era(1);
    assert_eq!(ui.get_relic_rows().row_count(), 1);
    assert_eq!(ui.get_relic_rows().row_data(0).unwrap().name, "Lith A1");
    ui.invoke_relic_set_players(3);
    assert_eq!(ui.get_relic_players(), 3);
    let squad_note = "Each column: your refinement · Mean value of best squad drop (Solo: one drop) · Gain vs your Intact, same squad and currency · Other players: same relic, Radiant";
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(ui, squad_note)
            .next()
            .is_some()
    );
    ui.invoke_relic_set_players(0);
    ui.invoke_relic_set_currency(1);
    let solo_note = "Each column: your refinement · Mean value of best squad drop (Solo: one drop) · Gain vs your Intact, same squad and currency";
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(ui, solo_note)
            .next()
            .is_some()
    );
    ui.invoke_relic_set_currency(0);
    ui.invoke_relic_set_players(3);
    ui.invoke_relic_set_vault(2);
    assert_eq!(ui.get_relic_rows().row_count(), 0);
    ui.invoke_relic_set_vault(0);
    ui.invoke_relic_set_owned(1);
    assert_eq!(ui.get_relic_rows().row_count(), 0);
    assert!(ui.get_relic_status().contains("Ownership unavailable"));
    assert!(ui.get_relic_status().contains("Full access"));
    ui.invoke_relic_set_owned(0);
    for label in ["Previous Relic Planner page", "Next Relic Planner page"] {
        assert!(
            ElementHandle::find_by_accessible_label(ui, label)
                .next()
                .is_none()
        );
    }
    mock_elapsed_time(Duration::from_millis(10));
    for scale in [1.0, 1.6] {
        let window = ui.window();
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        window.set_size(PhysicalSize::new(
            (900.0 * scale) as u32,
            (560.0 * scale) as u32,
        ));
        window.dispatch_event(WindowEvent::Resized {
            size: slint::LogicalSize::new(900.0, 560.0),
        });
        mock_elapsed_time(Duration::from_millis(10));
        window.take_snapshot().unwrap();
        let image = window.take_snapshot().unwrap();
        let row = ui.get_relic_rows().row_data(0).unwrap();
        let item = ElementHandle::find_by_accessible_label(ui, row.detail.as_str())
            .next()
            .unwrap();
        assert_eq!(
            item.accessible_role(),
            Some(i_slint_backend_testing::AccessibleRole::ListItem)
        );
        assert_eq!(row.name, "Lith A1");
        assert!(row.status.contains("Owned unknown"));
        assert_eq!(row.intact, "20.00");
        assert_eq!(row.radiant, "20.00");
        for (index, description) in [
            (0, "Lith A1"),
            (1, "ownership"),
            (2, "Intact value"),
            (11, "Radiant value"),
        ] {
            snapshot::assert_text_ink(&image, &item, index, scale, description, false);
        }
        assert!(item.absolute_position().y >= 0.0 && item.absolute_position().y < 560.0);
        assert_eq!(
            (image.width(), image.height()),
            ((900.0 * scale) as u32, (560.0 * scale) as u32)
        );
        save_snapshot(&image, scale);
    }
    // Long values and gains should fit in all four columns even when the scrollbar is visible.
    let original = ui.get_relic_rows().row_data(0).unwrap();
    let rows: Vec<_> = (0..20)
        .map(|i| {
            let mut row = original.clone();
            row.detail = format!("wide fixture {i}").into();
            row.intact = "4294967295.00".into();
            row.exceptional = "4294967295.00".into();
            row.flawless = "4294967295.00".into();
            row.radiant = "4294967295.00".into();
            row.intact_gain = "(+4294967295.00)".into();
            row.exceptional_gain = "(+4294967295.00)".into();
            row.flawless_gain = "(+4294967295.00)".into();
            row.radiant_gain = "(+4294967295.00)".into();
            row.intact_owned = "≥4294967295 owned".into();
            row.exceptional_owned = "0 owned".into();
            row.flawless_owned = "? owned".into();
            row.radiant_owned = "2 owned".into();
            row
        })
        .collect();
    for (width, height, scale) in [
        (900.0, 560.0, 1.0),
        (900.0, 560.0, 1.6),
        (1280.0, 800.0, 1.6),
    ] {
        let window = ui.window();
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        window.set_size(PhysicalSize::new(
            (width * scale) as u32,
            (height * scale) as u32,
        ));
        window.dispatch_event(WindowEvent::Resized {
            size: slint::LogicalSize::new(width, height),
        });
        mock_elapsed_time(Duration::from_millis(10));
        ui.set_relic_rows(std::rc::Rc::new(slint::VecModel::from(rows.clone())).into());
        window.take_snapshot().unwrap();
        let image = window.take_snapshot().unwrap();
        let item = ElementHandle::find_by_accessible_label(ui, "wide fixture 0")
            .next()
            .unwrap();
        let list = ElementHandle::find_by_accessible_label(
            ui,
            "Relics. Use arrow keys, Page Up, Page Down, Home and End to scroll",
        )
        .next()
        .unwrap();
        save_snapshot(&image, scale);
        let labels = item.query_descendants().match_id("Label::t").find_all();
        for (column, title) in ["Intact", "Exceptional", "Flawless", "Radiant"]
            .into_iter()
            .enumerate()
        {
            let header = ElementHandle::find_by_accessible_label(ui, title)
                .next()
                .unwrap();
            let column_width = header.size().width;
            assert!(column_width >= 125.0, "{title} column too narrow");
            if column == 0 {
                let name_width = header.absolute_position().x - list.absolute_position().x - 8.0;
                assert!(
                    name_width >= 180.0,
                    "relic names need room at {width}px: {name_width}px"
                );
                if width == 1280.0 {
                    assert!(
                        column_width >= 185.0,
                        "desktop columns should use the available width: {column_width}px"
                    );
                } else {
                    assert!(
                        column_width < 160.0,
                        "compact columns should leave space for relic names: {column_width}px"
                    );
                }
            }
            for index in [2 + column * 3, 3 + column * 3, 4 + column * 3] {
                snapshot::assert_text_ink(&image, &item, index, scale, title, false);
                let label = &labels[index];
                let right = label.absolute_position().x + label.size().width;
                let header_right = header.absolute_position().x + header.size().width;
                assert!(
                    (right - header_right).abs() <= 1.0 / scale + 0.1,
                    "{title} index {index}, right {right}, header {header_right} must align"
                );
                assert!(
                    label.size().width < column_width - 1.0,
                    "{title} is clipped within its column"
                );
                assert!(
                    right <= list.absolute_position().x + list.size().width - 12.0,
                    "{title} overlaps the scrollbar"
                );
            }
        }
    }
    ui.set_relic_rows(std::rc::Rc::new(slint::VecModel::from(vec![original])).into());
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(900.0, 560.0),
    });
    ui.window().take_snapshot().unwrap();
    for label in [
        "Relic era",
        "Relic ownership",
        "Relic availability",
        "Reward currency",
        "Squad size",
        "Sort relics",
        "REFRESH DATA",
        "REFRESH INVENTORY",
    ] {
        let item = ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap_or_else(|| panic!("missing {label}"));
        let pos = item.absolute_position();
        let size = item.size();
        assert!(
            size.width > 0.0
                && size.height > 0.0
                && pos.x >= 0.0
                && pos.x + size.width <= 900.0
                && pos.y >= 0.0
                && pos.y + size.height <= 560.0,
            "{label}: {pos:?} {size:?}"
        );
    }
    let activations = std::rc::Rc::new(std::cell::Cell::new(0));
    let observed = activations.clone();
    ui.on_relic_refresh_inventory(move || observed.set(observed.get() + 1));
    let item = ElementHandle::find_by_accessible_label(ui, "REFRESH DATA")
        .next()
        .unwrap();
    let pos = item.absolute_position();
    let size = item.size();
    let position = LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Tab.into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Tab.into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Return.into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Return.into(),
    });
    assert_eq!(
        activations.get(),
        1,
        "Tab then Enter activates Refresh Inventory"
    );
    let template = ui.get_relic_rows().row_data(0).unwrap();
    let rows: Vec<_> = (0..20)
        .map(|i| {
            let mut row = template.clone();
            row.detail = format!("fixture relic {i}").into();
            row
        })
        .collect();
    ui.set_relic_rows(std::rc::Rc::new(slint::VecModel::from(rows)).into());
    ui.window().take_snapshot().unwrap();
    let list = ElementHandle::find_by_accessible_label(
        ui,
        "Relics. Use arrow keys, Page Up, Page Down, Home and End to scroll",
    )
    .next()
    .unwrap();
    assert_eq!(
        list.accessible_role(),
        Some(i_slint_backend_testing::AccessibleRole::List)
    );
    let first = ElementHandle::find_by_accessible_label(ui, "fixture relic 0")
        .next()
        .unwrap();
    let top = first.absolute_position().y;
    let note = ElementHandle::find_by_accessible_label(ui, squad_note)
        .next()
        .unwrap();
    let note_top = note.absolute_position().y;
    for key in [Key::Tab, Key::End, Key::Home] {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        ui.window().take_snapshot().unwrap();
        if key == Key::End {
            assert!(first.absolute_position().y < top, "End scrolls relics");
            assert_eq!(
                note.absolute_position().y,
                note_top,
                "assumptions stay pinned"
            );
        }
        if key == Key::Home {
            assert!(
                (first.absolute_position().y - top).abs() < 1.0,
                "Home restores relics"
            );
        }
    }
    for key in [Key::Backtab, Key::Return] {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    }
    assert_eq!(
        activations.get(),
        2,
        "Shift+Tab returns to Refresh Inventory"
    );
    runtime.shutdown();
}
