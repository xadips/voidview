use std::rc::Rc;

use i_slint_backend_testing::ElementHandle;
use slint::platform::Key;
use slint::{ComponentHandle, ModelRc, VecModel};
use ui::view::Page;
use ui::{ItemAutocomplete, MainWindow};

use crate::harness;

#[test]
fn suggestions_keep_typing_focus_and_dismiss() {
    if !crate::in_subprocess("item_complete::suggestions_keep_typing_focus_and_dismiss") {
        return;
    }
    harness::set_headless_platform(false);
    let ui = MainWindow::new().unwrap();
    ui.set_pages(ModelRc::new(VecModel::from(ui::view::pages(
        &runtime::Slices::default(),
        &ui::view::ViewContext::default(),
    ))));
    ui.set_page(Page::Collection.index() as i32);
    ui.global::<ItemAutocomplete>().on_suggestions(|_, text| {
        let values = if text.is_empty() {
            vec![]
        } else {
            vec!["Braton Prime".into(), "Braton Vandal".into()]
        };
        ModelRc::from(Rc::new(VecModel::from(values)))
    });
    ui.show().unwrap();
    ui.window().set_size(slint::PhysicalSize::new(1280, 800));
    ui.window().take_snapshot().unwrap();
    harness::click(&ui, "Search collection");
    harness::press(&ui, "b");
    harness::press(&ui, "r");
    assert_eq!(ui.get_collection_search_text(), "br");
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "Choose Braton Prime")
            .next()
            .is_some()
    );
    harness::press(&ui, Key::DownArrow);
    harness::press(&ui, Key::Return);
    assert_eq!(ui.get_collection_search_text(), "Braton Vandal");
    harness::press(&ui, "x");
    assert_eq!(ui.get_collection_search_text(), "Braton Vandalx");
    harness::click(&ui, "Choose Braton Prime");
    assert_eq!(ui.get_collection_search_text(), "Braton Prime");
    harness::press(&ui, "z");
    harness::press(&ui, Key::Escape);
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "Choose Braton Prime")
            .next()
            .is_none()
    );
    harness::press(&ui, "q");
    assert!(ui.global::<ItemAutocomplete>().get_open());
    harness::press(&ui, Key::Tab);
    assert!(!ui.global::<ItemAutocomplete>().get_open());
    harness::click(&ui, "Search collection");
    harness::press(&ui, "q");
    assert!(ui.global::<ItemAutocomplete>().get_open());
    harness::click_at(&ui, slint::LogicalPosition::new(20.0, 100.0), true);
    assert!(!ui.global::<ItemAutocomplete>().get_open());
}
