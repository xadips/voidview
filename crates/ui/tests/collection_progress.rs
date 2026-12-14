//! Progress view keyboard navigation with saved, unverified fixture rows.
use crate::harness;
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use runtime::{
    Runtime,
    collection::{Category, CollectionRow},
    fake::FakeBackend,
};
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model,
    platform::{Key, PointerEventButton, WindowEvent},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use ui::{
    shell::{Shell, ShellOptions},
    view::Page,
};

#[test]
fn progress_scrolls_by_keyboard_at_the_minimum_size() {
    harness::set_headless_platform(false);
    let categories = [
        Category::Frame,
        Category::Weapon,
        Category::Companion,
        Category::PrimePart,
        Category::Relic,
        Category::Resource,
        Category::Blueprint,
        Category::Vehicle,
        Category::Mod,
        Category::Arcane,
    ];
    let mut saved = runtime::collection::fake_session::inventory();
    saved.rows = categories
        .into_iter()
        .enumerate()
        .map(|(i, category)| CollectionRow {
            id: format!("fixture-{i}"),
            name: format!("Fixture {i}"),
            category: Some(category),
            ..Default::default()
        })
        .collect();
    saved.rows.push(CollectionRow {
        id: "unclassified".into(),
        name: "Unclassified fixture".into(),
        category: None,
        ..Default::default()
    });
    let runtime =
        Runtime::start(Arc::new(FakeBackend::new().with_saved_read(saved)).backends()).unwrap();
    let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
    let ui = shell.window();
    ui.window().set_size(LogicalSize::new(900.0, 560.0));
    ui.show().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while ui.get_collection_progress_rows().row_count() != 11 {
        shell.pump();
        mock_elapsed_time(Duration::from_millis(120));
        ui.window().take_snapshot().unwrap();
        assert!(Instant::now() < deadline, "progress fixture did not load");
        std::thread::sleep(Duration::from_millis(3));
    }
    ElementHandle::find_by_accessible_label(ui, "PROGRESS")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    shell.pump();
    ui.window().take_snapshot().unwrap();
    let rows = ui.get_collection_progress_rows();
    assert_eq!(
        rows.row_data(rows.row_count() - 1).unwrap().category,
        "Unclassified"
    );
    let first = rows.row_data(0).unwrap();
    let label = format!(
        "{}; owned {}; {}; mastered {}; {}",
        first.category,
        first.ownership,
        first.ownership_detail,
        first.mastery,
        first.mastery_detail
    );
    let row = ElementHandle::find_by_accessible_label(ui, &label)
        .next()
        .unwrap();
    let list = ElementHandle::find_by_accessible_label(
        ui,
        "Collection progress. Use arrow keys, Page Up, Page Down, Home and End to scroll",
    )
    .next()
    .unwrap();
    assert_eq!(
        list.accessible_role(),
        Some(i_slint_backend_testing::AccessibleRole::List)
    );
    let headings: Vec<_> = [
        "CATEGORY",
        "OWNED / ENTRIES",
        "MASTERED / POSSIBLY ELIGIBLE",
    ]
    .into_iter()
    .map(|label| {
        ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap()
    })
    .collect();
    let header_positions: Vec<_> = headings.iter().map(|h| h.absolute_position()).collect();
    let row_labels: Vec<_> = (0..rows.row_count())
        .map(|i| {
            let row = rows.row_data(i).unwrap();
            format!(
                "{}; owned {}; {}; mastered {}; {}",
                row.category, row.ownership, row.ownership_detail, row.mastery, row.mastery_detail
            )
        })
        .collect();
    let window = ui.window();
    let position = LogicalPosition::new(
        ui.invoke_rail_centre_x(),
        ui.invoke_rail_centre_y(Page::Collection.index() as i32),
    );
    window.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    let press = |key: Key| {
        window.dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        window.dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        window.take_snapshot().unwrap();
    };
    // From the rail, Tab passes Catalogue and Mastery Helper before the list.
    for _ in 0..3 {
        press(Key::Tab);
    }
    let top = row.absolute_position().y;
    let list_top = list.absolute_position().y;
    let list_bottom = list_top + list.size().height;
    let complete_rows = || {
        row_labels
            .iter()
            .filter_map(|label| ElementHandle::find_by_accessible_label(ui, label).next())
            .filter(|r| {
                let y = r.absolute_position().y;
                y >= list_top && y + r.size().height <= list_bottom + 0.1
            })
            .count()
    };
    assert!(
        complete_rows() >= 5,
        "five complete compact rows fit at Home"
    );
    press(Key::PageDown);
    assert!(
        row.absolute_position().y < top,
        "Page Down scrolls progress"
    );
    assert!(
        complete_rows() >= 5,
        "five complete compact rows fit at Page Down"
    );
    for (heading, initial) in headings.iter().zip(&header_positions) {
        assert_eq!(heading.absolute_position(), *initial, "heading stays fixed");
    }
    press(Key::End);
    assert!(row.absolute_position().y < top, "End scrolls progress");
    assert!(
        complete_rows() >= 5,
        "five complete compact rows fit at End"
    );
    let last = ElementHandle::find_by_accessible_label(ui, row_labels.last().unwrap())
        .next()
        .expect("End exposes the final row");
    assert!(last.absolute_position().y >= list_top);
    assert!(
        last.absolute_position().y + last.size().height <= list_bottom + 0.1,
        "End exposes the entire final row"
    );
    for (heading, initial) in headings.iter().zip(&header_positions) {
        assert_eq!(
            heading.absolute_position(),
            *initial,
            "heading stays fixed at End"
        );
    }
    press(Key::Home);
    assert!(
        (row.absolute_position().y - top).abs() < 1.0,
        "Home restores progress"
    );
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.6 });
    window.set_size(slint::PhysicalSize::new(1440, 896));
    window.dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    window.take_snapshot().unwrap();
    let pos = list.absolute_position();
    let size = list.size();
    assert!(
        size.width > 0.0
            && size.height > 0.0
            && pos.x + size.width <= 900.0
            && pos.y + size.height <= 560.0
    );
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    window.set_size(LogicalSize::new(1280.0, 800.0));
    window.dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(1280.0, 800.0),
    });
    window.take_snapshot().unwrap();
    let pos = list.absolute_position();
    let size = list.size();
    assert!(
        size.width > 0.0
            && size.height > 0.0
            && pos.x + size.width <= 1280.0
            && pos.y + size.height <= 800.0
    );
    // Shift-Tab passes Mastery Helper to reach Catalogue.
    press(Key::Backtab);
    press(Key::Backtab);
    press(Key::Return);
    assert_eq!(
        ElementHandle::find_by_accessible_label(ui, "Catalogue")
            .next()
            .unwrap()
            .accessible_checked(),
        Some(true),
        "Catalogue returns to the collection catalogue"
    );
    ui.hide().unwrap();
    runtime.shutdown();
}
