use super::*;

#[test]
fn pending_query_keeps_completed_page_until_latest_result_and_withdraws_evidence() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let ui = MainWindow::new().unwrap();
    ui.set_page(Page::Collection.index() as i32);
    let mut view = CollectionView::new(None);
    let mut slice = CollectionSlice {
        rows: vec![test_row(1)].into(),
        matching: 144,
        total_entries: 186,
        page_count: 3,
        checklist_verified: true,
        ownership_verified: true,
        live_read: true,
        item_catalog_available: true,
        ..Default::default()
    };
    view.update(&ui, &slice, &slice.query, false, false, 0);
    view.tick(&ui);
    let original = ui.get_collection_cards();
    let original_name = original.row_data(0).unwrap().name;
    assert!(ui.get_collection_status().is_empty());
    assert!(
        ui.get_collection_page_label()
            .contains("144 matches · 186 in collection")
    );

    let desired = CollectionQuery {
        page: 3,
        ..slice.query.clone()
    };
    slice.query.page = 2;
    slice.total_entries = 254;
    slice.matching = 1;
    slice.rows = vec![test_row(2)].into();
    view.update(&ui, &slice, &desired, true, false, 0);
    view.tick(&ui);
    assert!(original == ui.get_collection_cards());
    assert_eq!(
        ui.get_collection_cards().row_data(0).unwrap().name,
        original_name
    );
    assert!(
        ui.get_collection_page_label()
            .starts_with("Updating… · 1–48 of 144 matches")
    );
    assert!(
        ui.get_collection_page_label()
            .contains("144 matches · 186 in collection")
    );
    assert!(!ui.get_collection_page_label().contains("254 in collection"));
    assert!(ui.get_collection_status().is_empty());
    assert!(ui.get_collection_can_previous());
    assert!(!ui.get_collection_can_next());

    let desired_middle = CollectionQuery {
        page: 2,
        ..desired.clone()
    };
    view.update(&ui, &slice, &desired_middle, true, false, 0);
    assert!(ui.get_collection_can_previous() && ui.get_collection_can_next());
    let desired_filter = CollectionQuery {
        search: "different".into(),
        ..desired_middle
    };
    view.update(&ui, &slice, &desired_filter, true, false, 0);
    assert!(!ui.get_collection_can_previous() && !ui.get_collection_can_next());

    slice.query.page = 3;
    slice.matching = 100;
    slice.rows = vec![test_row(3)].into();
    view.update(&ui, &slice, &desired, false, false, 0);
    view.tick(&ui);
    assert_eq!(
        ui.get_collection_cards().row_data(0).unwrap().name,
        test_row(3).name
    );
    assert!(ui.get_collection_page_label().contains("Page 3 of 3"));
    assert!(
        ui.get_collection_page_label()
            .contains("100 matches · 254 in collection")
    );

    slice.checklist_verified = false;
    slice.ownership_verified = false;
    slice.rows = vec![test_row(4)].into();
    view.update(&ui, &slice, &desired, true, false, 0);
    view.tick(&ui);
    let card = ui.get_collection_cards().row_data(0).unwrap();
    assert_eq!(card.name, test_row(4).name);
    assert!(!card.mastered && !card.unowned && card.detail.contains("Ownership unknown"));
}

#[test]
fn pending_collection_entry_does_not_reuse_foundry_rows() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let ui = MainWindow::new().unwrap();
    let mut view = CollectionView::new(None);
    let mut slice = CollectionSlice {
        rows: vec![test_row(1)].into(),
        matching: 1,
        total_entries: 8,
        ..Default::default()
    };
    ui.set_page(Page::Foundry.index() as i32);
    view.update(&ui, &slice, &slice.query, false, false, 0);
    view.tick(&ui);
    assert!(!ui.get_collection_page_label().contains("in collection"));
    assert!(!ui.get_collection_page_label().contains("in category"));
    slice.rows = vec![test_row(2)].into();
    ui.set_page(Page::Collection.index() as i32);
    view.update(&ui, &slice, &slice.query, true, false, 0);
    view.tick(&ui);
    assert_eq!(
        ui.get_collection_cards().row_data(0).unwrap().name,
        test_row(2).name
    );
}

#[test]
fn pending_catalogue_never_publishes_raw_inventory_rows() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let ui = MainWindow::new().unwrap();
    ui.set_page(Page::Collection.index() as i32);
    let mut view = CollectionView::new(None);
    let desired = CollectionQuery {
        catalogue: true,
        ..Default::default()
    };
    let mut slice = CollectionSlice {
        rows: vec![test_row(1)].into(),
        checklist_verified: true,
        ..Default::default()
    };
    view.update(&ui, &slice, &desired, true, false, 0);
    view.tick(&ui);
    assert_eq!(ui.get_collection_cards().row_count(), 0);

    slice.query.catalogue = true;
    slice.rows = vec![test_row(2)].into();
    view.update(&ui, &slice, &desired, false, false, 0);
    view.tick(&ui);
    assert_eq!(
        ui.get_collection_cards().row_data(0).unwrap().name,
        test_row(2).name
    );

    slice.query.catalogue = false;
    slice.rows = vec![test_row(3)].into();
    view.update(&ui, &slice, &desired, true, false, 0);
    view.tick(&ui);
    assert_eq!(
        ui.get_collection_cards().row_data(0).unwrap().name,
        test_row(2).name
    );
    slice.checklist_verified = false;
    view.update(&ui, &slice, &desired, true, false, 0);
    view.tick(&ui);
    assert_eq!(ui.get_collection_cards().row_count(), 0);
}

#[test]
fn missing_or_inconsistent_category_total_is_not_shown_as_a_denominator() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let ui = MainWindow::new().unwrap();
    ui.set_page(Page::Collection.index() as i32);
    let mut view = CollectionView::new(None);
    let mut slice = CollectionSlice {
        query: CollectionQuery {
            checklist_group: Some(ChecklistGroup::Primary),
            ..Default::default()
        },
        matching: 48,
        page_count: 1,
        ..Default::default()
    };
    view.update(&ui, &slice, &slice.query, false, false, 0);
    assert_eq!(ui.get_collection_page_label(), "48 matches");

    slice.checklist_group_progress = Arc::new(BTreeMap::from([(
        ChecklistGroup::Primary,
        ChecklistCounts {
            owned: 4,
            ..Default::default()
        },
    )]));
    view.update(&ui, &slice, &slice.query, false, false, 0);
    assert_eq!(ui.get_collection_page_label(), "48 matches");

    slice.checklist_group_progress = Arc::new(BTreeMap::from([(
        ChecklistGroup::Primary,
        ChecklistCounts {
            owned: 60,
            ..Default::default()
        },
    )]));
    view.update(&ui, &slice, &slice.query, false, false, 0);
    assert_eq!(
        ui.get_collection_page_label(),
        "48 matches · 60 in category"
    );
}
