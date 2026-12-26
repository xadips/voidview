//! The import preview remains usable at the application's minimum window size.

use crate::harness;
use slint::{ComponentHandle, Model, ModelRc, PhysicalSize, VecModel};
use ui::view::{Page, ViewContext, pages};
use ui::{DataImportRow, DataModel};

#[test]
fn import_preview_buttons_fit_at_minimum_size() {
    harness::set_headless_platform(false);
    let ui = ui::MainWindow::new().unwrap();
    let slices = runtime::Slices::default();
    ui.set_pages(ModelRc::new(VecModel::from(pages(
        &slices,
        &ViewContext::default(),
    ))));
    ui.set_page(Page::Data.index() as i32);
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::Resized {
            size: slint::LogicalSize::new(900.0, 560.0),
        });
    ui.show().unwrap();
    let model = ui.global::<DataModel>();
    model.set_full(true);
    ui.window().take_snapshot().unwrap();
    harness::click(&ui, "Trade history");
    model.set_transfer_preview_rows(ModelRc::new(VecModel::from(
        ["Trades", "Relics", "Balances"]
            .into_iter()
            .map(|name| DataImportRow {
                name: name.into(),
                added: "10000".into(),
                updated: "10000".into(),
                present: "10000".into(),
                not_kept: "10000".into(),
                evicted: "10000".into(),
            })
            .collect::<Vec<_>>(),
    )));
    let rows = model.get_transfer_preview_rows();
    assert_eq!(rows.row_count(), 3);
    assert_eq!(rows.row_data(0).unwrap().name, "Trades");
    assert_eq!(rows.row_data(2).unwrap().not_kept, "10000");
    assert_eq!(rows.row_data(2).unwrap().evicted, "10000");
    model.set_transfer_has_preview(true);
    let image = ui.window().take_snapshot().unwrap();
    for label in ["Confirm merge", "Cancel"] {
        let element = harness::element(&ui, label);
        let position = element.absolute_position();
        let size = element.size();
        assert!(
            position.x >= 0.0 && position.x + size.width <= 900.0,
            "{label} is outside the window horizontally"
        );
        assert!(
            position.y >= 0.0 && position.y + size.height <= 560.0,
            "{label} is outside the window vertically"
        );
    }
    if harness::screenshots_enabled() {
        harness::write_png(
            &image,
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/test-output/history-transfer/preview-900.png"),
        );
    }
}
