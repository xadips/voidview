//! The artwork slot stays fixed when a thumbnail arrives.
use i_slint_backend_testing::{ElementHandle, TestingBackend, TestingBackendOptions};
use slint::{
    ComponentHandle, Model, ModelRc, PhysicalSize, Rgba8Pixel, SharedPixelBuffer, VecModel,
};
use std::rc::Rc;
use ui::view::{Page, ViewContext, pages};

fn snapshot(ui: &ui::MainWindow, name: &str) {
    let image = ui.window().take_snapshot().unwrap();
    if let Some(dir) = std::env::var_os("VOIDVIEW_COLLECTION_SNAPSHOT_DIR") {
        let path = std::path::PathBuf::from(dir).join(format!("{name}.png"));
        let mut encoder = png::Encoder::new(
            std::fs::File::create(path).unwrap(),
            image.width(),
            image.height(),
        );
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(image.as_bytes())
            .unwrap();
    }
}

#[test]
fn thumbnail_arrival_preserves_art_slot_and_card_details() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let ui = ui::MainWindow::new().unwrap();
    ui.set_pages(ModelRc::new(VecModel::from(pages(
        &runtime::Slices::default(),
        &ViewContext::default(),
    ))));
    ui.set_setup_configured(true);
    ui.set_page(Page::Collection.index() as i32);
    ui.set_collection_category_labels(ModelRc::new(VecModel::from(vec![
        "All".into(),
        "Warframes".into(),
    ])));
    let cards = Rc::new(VecModel::from(vec![ui::CollectionCard {
        name: "Fixture Warframe".into(),
        category: 1,
        detail: "Rank 3/30 · 1 held".into(),
        accessible_detail: "Rank 3 of 30, 1 held".into(),
        ..Default::default()
    }]));
    ui.set_collection_cards(ModelRc::from(cards.clone()));
    ui.show().unwrap();
    for (name, width, height, scale) in [("desktop", 1280, 800, 1.0), ("compact", 1440, 896, 1.6)] {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
        ui.window().set_size(PhysicalSize::new(width, height));
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::Resized {
                size: slint::LogicalSize::new(width as f32 / scale, height as f32 / scale),
            });
        let mut card = cards.row_data(0).unwrap();
        card.has_image = false;
        card.image = Default::default();
        cards.set_row_data(0, card.clone());
        snapshot(&ui, &format!("transition-{name}-missing"));
        let art = ElementHandle::find_by_accessible_label(&ui, "Artwork: Fixture Warframe")
            .next()
            .unwrap();
        let before = (art.absolute_position(), art.size());
        assert!(before.1.width > 0.0 && before.1.height > 0.0);
        let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(2, 2);
        pixels
            .make_mut_slice()
            .fill(Rgba8Pixel::new(90, 130, 160, 255));
        card.image = slint::Image::from_rgba8(pixels);
        card.has_image = true;
        cards.set_row_data(0, card);
        snapshot(&ui, &format!("transition-{name}-loaded"));
        let art = ElementHandle::find_by_accessible_label(&ui, "Artwork: Fixture Warframe")
            .next()
            .unwrap();
        assert_eq!(before, (art.absolute_position(), art.size()));
        assert!(
            ElementHandle::find_by_accessible_label(&ui, "Fixture Warframe, Rank 3 of 30, 1 held")
                .next()
                .is_some()
        );
    }
    ui.hide().unwrap();
}
