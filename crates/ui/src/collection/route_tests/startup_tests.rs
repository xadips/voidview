use super::{FakeWork, Held, finish_request, settle, until};
use crate::{
    MainWindow,
    collection::CollectionView,
    shell::{Shell, ShellOptions},
};
use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
use runtime::{Runtime, collection::CollectionRow, fake::FakeBackend};
use slint::{ComponentHandle, Model};
use std::{rc::Rc, sync::Arc};
use thumbnails::Error;

#[test]
fn shell_publishes_placeholders_without_waiting_for_loader() {
    use warframe_acquisition::CatalogIndex;

    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let items = include_str!("../../../tests/fixtures/real_warframes.tsv")
        .lines()
        .map(|line| {
            let mut fields = line.split('\t');
            serde_json::json!({
                "uniqueName": fields.next().unwrap(),
                "name": fields.next().unwrap(),
                "imageName": fields.next().unwrap(),
                "type": "Warframe", "category": "Warframes", "masterable": true
            })
        })
        .collect::<Vec<_>>();
    {
        let ui = MainWindow::new().unwrap();
        let work = Rc::new(FakeWork::default());
        let mut view = CollectionView::new(None);
        view.set_test_loader(Box::new(Held(work.clone())));
        view.rows = items
            .iter()
            .take(48)
            .map(|item| CollectionRow {
                id: item["uniqueName"].as_str().unwrap().to_owned(),
                name: item["name"].as_str().unwrap().to_owned(),
                image_name: Some(item["imageName"].as_str().unwrap().to_owned()),
                ..CollectionRow::default()
            })
            .collect();
        view.tick(&ui);
        assert!(ui.get_collection_cards().iter().all(|card| !card.has_image));
        assert!(!work.requests.borrow().is_empty());
    }
    let mut startup_items = items.clone();
    startup_items.push(serde_json::json!({
        "uniqueName": "/Lotus/Weapons/Tenno/StartupTest",
        "name": "Zzz Startup Test Weapon",
        "type": "Rifle",
        "category": "Primary",
        "masterable": true,
        "imageName": "startup-test-unbundled.png",
    }));
    let catalog = Arc::new(
        CatalogIndex::from_wfcd_json(&serde_json::to_vec(&startup_items).unwrap()).unwrap(),
    );
    let fake = Arc::new(
        FakeBackend::new()
            .with_clock(100)
            .with_cached_catalog(catalog, 100),
    );
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Rc::new(Shell::new(runtime.clone(), ShellOptions::default()).unwrap());
    let work = Rc::new(FakeWork::default());
    shell.set_test_loader(Box::new(Held(work.clone())));
    let ui = shell.window();
    ui.show().unwrap();
    let _startup = crate::startup::start(&shell);
    until(&shell, || !ui.get_startup_loading());
    assert_eq!(ui.get_collection_cards().row_count(), 48);
    let assert_page = |expected: usize| {
        let cards = ui.get_collection_cards();
        assert_eq!(cards.row_count(), expected);
        assert!(cards.iter().all(|card| !card.has_image));
    };
    assert_page(48);
    ui.invoke_collection_next();
    until(&shell, || shell.slices().collection.query.page == 2);
    assert_page(48);
    ui.invoke_collection_search("Ash".into());
    until(&shell, || shell.slices().collection.query.search == "Ash");
    assert_page(
        items
            .iter()
            .filter(|item| {
                item["name"]
                    .as_str()
                    .unwrap()
                    .to_lowercase()
                    .contains("ash")
            })
            .count(),
    );
    ui.invoke_collection_search("Zzz Startup Test Weapon".into());
    until(&shell, || {
        ui.get_collection_cards()
            .row_data(0)
            .is_some_and(|card| card.name == "Zzz Startup Test Weapon")
    });
    assert_eq!(ui.get_collection_cards().row_count(), 1);
    let url = format!("{}startup-test-unbundled.png", thumbnails::ARTWORK_BASE_URL);
    finish_request(&work, &url, Err(Error::Network));
    settle(&shell);
    assert!(!ui.get_collection_cards().row_data(0).unwrap().has_image);
    ui.hide().unwrap();
    runtime.shutdown();
}
