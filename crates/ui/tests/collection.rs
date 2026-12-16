//! Real shell and thumbnail loader with a preseeded cache: no public network or game access.
use crate::harness;
use i_slint_backend_testing::mock_elapsed_time;
use platform::paths::Paths;
use runtime::{Runtime, collection::CollectionRow, fake::FakeBackend};
use slint::{ComponentHandle, Model};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use ui::shell::{Shell, ShellOptions};

pub(super) fn seed_cached_art(paths: &Paths) {
    std::fs::create_dir_all(paths.thumbnails_dir()).unwrap();
    // Cache format and digests for a 2x2 RGBA image at canonical URL .../cached.png.
    let file = paths
        .thumbnails_dir()
        .join("v1-6234aacbcea9bb435ee178b3fe6379356a54067a78fc67eae45296d16c716767.rgba");
    let mut bytes = b"VVTHMB01".to_vec();
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&[
        0x01, 0x72, 0x9d, 0x6e, 0x24, 0xe5, 0x0d, 0x2d, 0x03, 0x8f, 0xce, 0x43, 0x24, 0xa1, 0x37,
        0x7e, 0x51, 0xe2, 0x1a, 0x12, 0xb2, 0x39, 0x86, 0x96, 0xd2, 0xbd, 0xd4, 0x22, 0x86, 0x9a,
        0xad, 0xdd,
    ]);
    for _ in 0..4 {
        bytes.extend_from_slice(&[100, 150, 200, 255]);
    }
    std::fs::write(file, bytes).unwrap();
}

#[test]
fn cached_art_reopens_through_the_real_loader() {
    // The child inherits an explicit loopback-only proxy even if the fixture breaks. A bound,
    // unserved listener ensures an unexpected cache miss cannot reach the public network.
    if std::env::var_os("VOIDVIEW_COLLECTION_CACHE_CHILD").is_none() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "collection::cached_art_reopens_through_the_real_loader",
                "--nocapture",
            ])
            .env("VOIDVIEW_COLLECTION_CACHE_CHILD", "1")
            .env("HTTPS_PROXY", &proxy)
            .env("https_proxy", &proxy)
            .env("HTTP_PROXY", &proxy)
            .env("http_proxy", &proxy)
            .env("ALL_PROXY", &proxy)
            .env("all_proxy", &proxy)
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "child failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "cache test unexpectedly attempted a network request"
        );
        return;
    }
    harness::set_headless_platform(false);
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    seed_cached_art(&paths);
    let mut saved = runtime::collection::fake_session::inventory();
    saved.rows = vec![
        CollectionRow {
            id: "cached".into(),
            name: "Cached".into(),
            image_name: Some("cached.png".into()),
            ..Default::default()
        },
        CollectionRow {
            id: "invalid".into(),
            name: "Missing".into(),
            image_name: Some("invalid/name".into()),
            ..Default::default()
        },
    ];
    let runtime =
        Runtime::start(Arc::new(FakeBackend::new().with_saved_read(saved)).backends()).unwrap();
    for _ in 0..2 {
        let shell = Shell::new(
            runtime.clone(),
            ShellOptions {
                artwork: true,
                paths: Some(paths.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        let ui = shell.window();
        ui.show().unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            shell.pump();
            mock_elapsed_time(Duration::from_millis(120));
            ui.window().take_snapshot().unwrap();
            let cards = ui.get_collection_cards();
            if cards.row_count() == 2 && cards.row_data(0).unwrap().has_image {
                assert!(!cards.row_data(1).unwrap().has_image);
                break;
            }
            assert!(Instant::now() < deadline, "cached artwork did not load");
            std::thread::sleep(Duration::from_millis(5));
        }
        ui.hide().unwrap();
        drop(shell);
    }
    runtime.shutdown();
}

#[test]
fn filters_and_mastery_states_follow_fixture_runtime() {
    use i_slint_backend_testing::ElementHandle;
    use runtime::{
        BackendError,
        access::{AccessIntent, AccessMode, PersistedSetup, Preferences},
        collection::{CatalogRead, Category, InventoryRead, RefreshState},
    };
    use slint::{
        LogicalPosition, LogicalSize,
        platform::{Key, PointerEventButton, WindowEvent},
    };
    use warframe_acquisition::{CatalogIndex, CatalogLoadSource};

    harness::set_headless_platform(false);
    let rows = vec![
        CollectionRow {
            id: "/Lotus/Weapons/Tenno/Rifle/Fixture".into(),
            name: "Fixture weapon".into(),
            quantity: 2,
            category: Some(Category::Weapon),
            ..Default::default()
        },
        CollectionRow {
            id: "/Lotus/Powersuits/Fixture/Sold".into(),
            name: "Sold frame".into(),
            quantity: 0,
            mastered: true,
            category: Some(Category::Frame),
            ..Default::default()
        },
    ];
    let mut saved = runtime::collection::fake_session::inventory();
    saved.rows = rows.clone();
    let saved_meta = saved.meta.clone();
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Overlay,
                preferences: Preferences::default(),
            })
            .with_saved_read(saved)
            .with_game_rows(rows.clone())
            .with_item_data(),
    );
    fake.hold_fetches(true);
    let runtime = Runtime::start(fake.backends()).unwrap();
    let cache_dir = tempfile::tempdir().unwrap();
    let cache_paths = Paths::under(cache_dir.path());
    seed_cached_art(&cache_paths);
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            artwork: true,
            paths: Some(cache_paths),
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.window().set_size(LogicalSize::new(900.0, 560.0));
    ui.show().unwrap();
    let settle = || {
        shell.pump();
        mock_elapsed_time(Duration::from_millis(120));
        ui.window().take_snapshot().unwrap();
    };
    let until = |condition: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !condition() {
            settle();
            assert!(
                Instant::now() < deadline,
                "timed out: {}; rows={:?}; cards={:?}",
                ui.get_collection_status(),
                shell
                    .slices()
                    .collection
                    .rows
                    .iter()
                    .map(|r| (&r.name, &r.image_name))
                    .collect::<Vec<_>>(),
                ui.get_collection_cards()
                    .iter()
                    .map(|c| (c.name.to_string(), c.has_image))
                    .collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(3));
        }
        settle();
    };
    until(&|| {
        shell.slices().collection.total_entries == 2
            && shell.slices().collection.item_catalog_loading
            && ui.get_collection_cards().row_count() == 2
    });
    assert!(
        ui.get_collection_cards().iter().all(|card| !card.mastered
            && !card.unowned
            && !card.detail.contains("Ownership unknown"))
    );
    assert!(!ui.get_collection_verified());
    assert_eq!(
        ui.get_collection_summary(),
        "All Items: 2 · No ownership data · Mastered unknown"
    );
    assert_eq!(ui.get_collection_catalogue_age(), "Catalogue: age unknown");
    assert!(
        ui.get_collection_inventory_age()
            .starts_with("Inventory (saved): ")
    );
    assert!(ui.get_collection_status().contains("Confirm Full access"));
    assert_eq!(ui.get_collection_mastery_action(), ui::MasteryAction::Setup);
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Full));
    until(&|| shell.slices().collection.ownership_verified);
    assert!(!ui.get_collection_verified());
    assert!(
        ui.get_collection_status()
            .contains("Data freshness → Refresh inventory")
    );
    fake.fail_inventory(Some(BackendError::Unavailable(
        "secret fixture detail".into(),
    )));
    fake.hold_inventory(true);
    ui.invoke_collection_refresh();
    until(&|| shell.slices().collection.inventory == RefreshState::Running);
    assert!(ui.get_collection_status().contains("Reading inventory"));
    fake.hold_inventory(false);
    until(&|| shell.slices().collection.inventory == RefreshState::Failed);
    assert!(ui.get_collection_status().contains("Inventory read failed"));
    assert!(!ui.get_collection_status().contains("secret fixture detail"));
    fake.fail_inventory(None);
    ui.invoke_collection_refresh();
    until(&|| shell.slices().collection.live_read);
    assert!(
        ui.get_collection_inventory_age()
            .starts_with("Inventory (saved): ")
    );
    until(&|| shell.slices().collection.item_catalog_loading);
    assert!(ui.get_collection_status().contains("Loading item data"));
    fake.hold_fetches(false);
    until(&|| !shell.slices().collection.item_catalog_loading);
    assert!(
        ui.get_collection_status()
            .contains("Item data is unavailable")
    );
    assert_eq!(
        ui.get_collection_mastery_action(),
        ui::MasteryAction::RefreshData
    );
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    until(&|| !shell.slices().collection.ownership_verified);
    assert!(
        ui.get_collection_status()
            .contains("Item data is unavailable")
    );
    assert!(ui.get_collection_status().contains("Confirm Full access"));
    assert_eq!(
        ui.get_collection_mastery_action(),
        ui::MasteryAction::RefreshData
    );
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Full));
    until(&|| shell.slices().collection.ownership_verified);
    assert!(
        ui.get_collection_status()
            .contains("Item data is unavailable")
    );
    assert!(
        ui.get_collection_status()
            .contains("then Refresh inventory")
    );
    assert_eq!(
        ui.get_collection_mastery_action(),
        ui::MasteryAction::RefreshData
    );
    let catalogue = Arc::new(CatalogIndex::from_wfcd_json(br#"[
        {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Fixture","name":"Fixture weapon","type":"Rifle","category":"Primary","masterable":true},
        {"uniqueName":"/Lotus/Powersuits/Fixture/Sold","name":"Sold frame","type":"Warframe","category":"Warframes","masterable":true,"imageName":"cached.png"},
        {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Missing","name":"Missing weapon","type":"Rifle","category":"Primary","masterable":true},
        {"uniqueName":"/Lotus/Upgrades/Mods/Rifle/Test","name":"Test mod","type":"Rifle Mod","category":"Mods"},
        {"uniqueName":"/Lotus/Powersuits/Archwing/Odonata","name":"Odonata","type":"Archwing","category":"Archwing","masterable":true},
        {"uniqueName":"/Lotus/Weapons/Tenno/Archwing/Primary/Agun","name":"Arbucep","type":"Arch-Gun","category":"Arch-Gun","masterable":true},
        {"uniqueName":"/Lotus/Weapons/Tenno/Archwing/Melee/Asword","name":"Agkuza","type":"Arch-Melee","category":"Arch-Melee","masterable":true}
    ]"#).unwrap());
    let (_, facts) = warframe_acquisition::InventoryJsonDecoder::default()
        .decode_with_facts(
            br#"{
        "LastInventorySync":1, "Suits":[],
        "LongGuns":[{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Fixture"}],
        "RawUpgrades":[], "Upgrades":[],
        "XPInfo":[{"ItemType":"/Lotus/Powersuits/Fixture/Sold","XP":900000}]
    }"#,
        )
        .unwrap();
    fake.set_game_read(InventoryRead {
        rows: rows.clone(),
        facts: Some(facts),
        meta: saved_meta,
        catalog: Some(CatalogRead {
            index: Some(catalogue),
            source: CatalogLoadSource::Network,
            fetched_unix: 1,
            coverage: None,
        }),
        ..Default::default()
    });
    ui.invoke_collection_refresh();
    until(&|| ui.get_collection_verified() && ui.get_collection_cards().row_count() == 7);
    assert_eq!(
        ui.get_collection_summary(),
        "All Items: 7 · Owned: 1 · Unowned: 3 · No ownership data: 3 · Mastered: 1"
    );
    assert_eq!(shell.slices().collection.item_catalog_fetched_unix, Some(1));
    assert!(ui.get_collection_catalogue_age().starts_with("Catalogue: "));
    assert!(ui.get_collection_catalogue_age().ends_with(" ago"));
    assert!(
        ui.get_collection_inventory_age()
            .starts_with("Inventory (live): ")
    );
    assert_ne!(
        ui.get_collection_catalogue_age()
            .split_once(": ")
            .unwrap()
            .1,
        ui.get_collection_inventory_age()
            .split_once(": ")
            .unwrap()
            .1
    );
    // Exercise viewport changes before waiting for the asynchronous cache loader.
    ui.window().set_size(LogicalSize::new(901.0, 560.0));
    settle();
    ui.window().set_size(LogicalSize::new(900.0, 560.0));
    settle();
    until(&|| {
        ui.get_collection_cards()
            .iter()
            .any(|card| card.name == "Sold frame" && card.has_image)
    });
    assert!(ui.get_collection_compact());
    // Wider cards keep enough rows to exercise scrolling with the compact layout.
    ui.set_density_preference(1);
    settle();
    let first_art = ElementHandle::find_by_accessible_label(ui, "Artwork: Fixture weapon")
        .next()
        .unwrap();
    let plain_width = first_art.size().width;
    let first_y = first_art.absolute_position().y;
    let grid_point = LogicalPosition::new(200.0, 350.0);
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: grid_point,
        delta_x: 0.0,
        delta_y: -120.0,
    });
    settle();
    assert!(
        first_art.absolute_position().y < first_y,
        "wheel scrolls Collection"
    );
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: grid_point,
        delta_x: 0.0,
        delta_y: 10000.0,
    });
    settle();
    let thumb = ElementHandle::find_by_element_id(ui, "VerticalScrollBar::thumb")
        .next()
        .expect("overflow shows a Collection scrollbar");
    let thumb_position = thumb.absolute_position();
    let thumb_size = thumb.size();
    let start = LogicalPosition::new(
        thumb_position.x + thumb_size.width / 2.0,
        thumb_position.y + thumb_size.height / 2.0,
    );
    let end = LogicalPosition::new(start.x, start.y + 70.0);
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
    settle();
    assert!(
        first_art.absolute_position().y < first_y,
        "drag scrolls Collection"
    );
    // At minimum height the saved frame is on the second row of the virtualized grid.
    let grid_position = LogicalPosition::new(200.0, 350.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: grid_position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: grid_position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::End.into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::End.into(),
    });
    settle();
    let art = ElementHandle::find_by_accessible_label(ui, "Artwork: Sold frame")
        .next()
        .unwrap();
    let badge = ElementHandle::find_by_accessible_label(ui, "Mastered badge: Sold frame")
        .next()
        .unwrap();
    assert!(
        art.absolute_position().x + art.size().width <= badge.absolute_position().x,
        "cached artwork and Mastered badge have separate regions: art {:?} {:?}, badge {:?} {:?}",
        art.absolute_position(),
        art.size(),
        badge.absolute_position(),
        badge.size()
    );
    assert!(art.size().width > 0.0 && badge.size().width > 0.0);
    assert_eq!(
        art.size().width,
        plain_width,
        "mastery badge does not move or resize artwork"
    );
    ui.set_density_preference(0);
    settle();
    let cards = ui.get_collection_cards();
    let sold = cards.iter().find(|card| card.name == "Sold frame").unwrap();
    assert!(sold.unowned && sold.mastered && sold.accessible_detail.contains("Mastered"));
    assert_eq!(
        sold.category, 1,
        "the fallback follows the card group even under All"
    );
    assert_eq!(
        cards
            .iter()
            .find(|card| card.name == "Fixture weapon")
            .unwrap()
            .category,
        2
    );
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Sold frame, Unowned, Mastered")
            .next()
            .is_some()
    );
    assert!(ui.get_collection_mastered_art_available());
    assert!(!sold.detail.to_lowercase().contains("mastered"));
    assert!(
        cards
            .iter()
            .any(|card| card.name == "Missing weapon" && card.unowned),
        "a valid LongGuns section establishes the weapon is unowned"
    );
    assert!(
        cards
            .iter()
            .any(|card| card.name == "Test mod" && card.unowned)
    );
    let find = |label: &str| {
        ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap_or_else(|| panic!("missing control {label}"))
    };
    for control in [
        find("Category: All"),
        find("Ownership: Any"),
        find("Mastery: Unmastered"),
        find("PROGRESS"),
        find("MASTERY HELPER"),
        find("Search collection"),
        find(ui.get_collection_page_label().as_str()),
        find(ui.get_collection_catalogue_age().as_str()),
        find(ui.get_collection_inventory_age().as_str()),
    ] {
        let pos = control.absolute_position();
        let size = control.size();
        assert!(
            size.width > 0.0
                && size.height > 0.0
                && pos.x >= 0.0
                && pos.x + size.width <= 900.0
                && pos.y + size.height <= 560.0,
            "control fits narrow layout"
        );
    }
    assert_eq!(find("Catalogue").accessible_checked(), Some(true));
    assert_eq!(find("Ownership: Any").accessible_checked(), Some(true));
    assert_eq!(find("Mastery: Any").accessible_checked(), Some(true));
    let click = |p: LogicalPosition| {
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position: p,
            button: PointerEventButton::Left,
        });
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position: p,
            button: PointerEventButton::Left,
        });
    };
    let click_control = |label: &str| {
        let control = find(label);
        let pos = control.absolute_position();
        let size = control.size();
        click(LogicalPosition::new(
            pos.x + size.width / 2.0,
            pos.y + size.height / 2.0,
        ));
    };
    let press = |key: Key| {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    };
    // Open the progress view through its accessible control at the minimum window size.
    let before_progress = ui.get_collection_progress_rows().iter().collect::<Vec<_>>();
    let tab_positions = || {
        ["Catalogue", "PROGRESS", "MASTERY HELPER"].map(|name| {
            let tab = find(name);
            (tab.absolute_position().x, tab.size().width)
        })
    };
    let positions = tab_positions();
    find("PROGRESS").invoke_accessible_default_action();
    settle();
    assert!(ui.get_collection_progress_open());
    assert_eq!(find("PROGRESS").accessible_checked(), Some(true));
    assert_eq!(tab_positions(), positions);
    find("MASTERY HELPER").invoke_accessible_default_action();
    settle();
    assert!(ui.get_mastery_helper_open());
    assert!(!ui.get_collection_progress_open());
    assert_eq!(find("MASTERY HELPER").accessible_checked(), Some(true));
    assert_eq!(tab_positions(), positions);
    find("PROGRESS").invoke_accessible_default_action();
    settle();
    assert!(ui.get_collection_progress_open());
    assert!(!ui.get_mastery_helper_open());
    find("Catalogue").invoke_accessible_default_action();
    settle();
    assert!(!ui.get_collection_progress_open());
    assert_eq!(find("Catalogue").accessible_checked(), Some(true));
    find("PROGRESS").invoke_accessible_default_action();
    settle();
    assert!(
        ui.get_collection_progress_status()
            .contains("Live inventory")
    );
    let frame = ui
        .get_collection_progress_rows()
        .iter()
        .find(|row| row.category == "Warframes")
        .unwrap();
    assert_eq!(frame.ownership, "0 / 1");
    assert_eq!(frame.ownership_detail, "1 unowned");
    assert_eq!(frame.mastery, "1 / 1");
    assert_eq!(frame.mastery_detail, "");
    let weapons = ui
        .get_collection_progress_rows()
        .iter()
        .find(|row| row.category == "Primary")
        .unwrap();
    assert_eq!(weapons.ownership, "1 / 2");
    assert_eq!(weapons.ownership_detail, "1 unowned");
    assert_eq!(weapons.mastery, "0 / 2");
    assert_eq!(weapons.mastery_detail, "2 unmastered");
    let archwings = ui
        .get_collection_progress_rows()
        .iter()
        .find(|row| row.category == "Archwings")
        .unwrap();
    assert_eq!(archwings.ownership, "0 / 3");
    assert_eq!(archwings.ownership_detail, "3 without ownership data");
    assert_eq!(archwings.mastery, "0 / 3");
    assert_eq!(archwings.mastery_detail, "3 unmastered");
    let mods = ui
        .get_collection_progress_rows()
        .iter()
        .find(|row| row.category == "Mods")
        .unwrap();
    assert_eq!(mods.ownership, "0 / 1");
    assert_eq!(mods.ownership_detail, "1 unowned");
    assert_eq!(mods.mastery, "Not applicable (1)");
    assert_eq!(mods.mastery_detail, "");
    let progress =
        find("Collection progress. Use arrow keys, Page Up, Page Down, Home and End to scroll");
    let pos = progress.absolute_position();
    let size = progress.size();
    assert!(
        size.width > 0.0
            && size.height > 0.0
            && pos.x + size.width <= 900.0
            && pos.y + size.height <= 560.0
    );
    ui.invoke_collection_search("Missing".into());
    until(&|| shell.slices().collection.query.search == "Missing");
    let after_progress = ui.get_collection_progress_rows().iter().collect::<Vec<_>>();
    assert_eq!(before_progress, after_progress);
    ui.invoke_collection_search("".into());
    until(&|| shell.slices().collection.query.search.is_empty());
    fake.fail_inventory(Some(BackendError::Unavailable("fixture failure".into())));
    ui.invoke_collection_refresh();
    until(&|| shell.slices().collection.inventory == RefreshState::Failed);
    assert!(
        ui.get_collection_progress_status()
            .contains("Saved inventory")
    );
    assert!(
        ui.get_collection_progress_status()
            .contains("refresh failed")
    );
    assert_eq!(
        ui.get_collection_progress_rows().iter().collect::<Vec<_>>(),
        before_progress
    );
    fake.fail_inventory(None);
    ui.invoke_collection_progress_toggle();
    settle();
    assert!(!ui.get_collection_progress_open());
    ui.invoke_collection_category(5);
    until(&|| {
        shell.slices().collection.query.checklist_group
            == Some(runtime::collection::ChecklistGroup::Archwing)
    });
    assert_eq!(ui.get_collection_cards().row_count(), 3);
    ui.invoke_collection_search("no matching item".into());
    until(&|| shell.slices().collection.query.search == "no matching item");
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(ui, "No collection items match these choices.")
            .next()
            .is_some()
    );
    ElementHandle::find_by_accessible_label(ui, "CLEAR FILTERS")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    until(&|| shell.slices().collection.query.checklist_group.is_none());
    assert_eq!(shell.slices().collection.query.search, "no matching item");
    ElementHandle::find_by_accessible_label(ui, "CLEAR SEARCH")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    until(&|| shell.slices().collection.query.search.is_empty());
    ui.invoke_collection_category(5);
    until(&|| {
        shell.slices().collection.query.checklist_group
            == Some(runtime::collection::ChecklistGroup::Archwing)
    });
    for name in ["Odonata", "Arbucep", "Agkuza"] {
        assert!(
            ui.get_collection_cards()
                .iter()
                .any(|card| card.name == name)
        );
    }
    ui.window().set_size(LogicalSize::new(900.0, 900.0));
    settle();
    assert_eq!(
        ElementHandle::find_by_element_id(ui, "VerticalScrollBar::thumb").count(),
        0
    );
    ui.window().set_size(LogicalSize::new(900.0, 560.0));
    settle();
    click_control("Category: Archwings");
    settle();
    find("Category: Primary").invoke_accessible_default_action();
    until(&|| {
        shell.slices().collection.query.checklist_group
            == Some(runtime::collection::ChecklistGroup::Primary)
    });
    assert_eq!(ui.get_collection_page_label(), "2 matches");
    assert!(find("2 matches").size().width > 0.0);
    ui.invoke_collection_search("Missing".into());
    until(&|| shell.slices().collection.query.search == "Missing");
    assert_eq!(shell.slices().collection.matching, 1);
    assert_eq!(ui.get_collection_page_label(), "1 match · 2 in category");
    let filtered_count = find("1 match · 2 in category");
    assert!(
        filtered_count.size().width >= 300.0
            && filtered_count.absolute_position().x + filtered_count.size().width <= 900.0
    );
    ui.invoke_collection_search("".into());
    ui.window().set_size(LogicalSize::new(1280.0, 800.0));
    settle();
    click_control("Category: Primary");
    press(Key::End);
    until(&|| {
        shell.slices().collection.query.checklist_group
            == Some(runtime::collection::ChecklistGroup::Arcanes)
    });
    let last_tab = find("Category: Arcanes");
    assert!(last_tab.absolute_position().x + last_tab.size().width <= 1280.0);
    press(Key::Home);
    press(Key::Return);
    until(&|| {
        shell.slices().collection.query.search.is_empty()
            && shell.slices().collection.query.checklist_group.is_none()
    });

    ui.window().set_size(LogicalSize::new(900.0, 560.0));
    settle();

    // The two always-visible groups operate independently by pointer and keyboard.
    click_control("Ownership: Unowned");
    assert_eq!(find("Ownership: Unowned").accessible_checked(), Some(true));
    assert_eq!(find("Ownership: Any").accessible_checked(), Some(false));
    press(Key::Tab);
    press(Key::Tab);
    press(Key::Return);
    use runtime::collection::{MasteryFilter, Ownership};
    until(&|| {
        shell.slices().collection.query.ownership == Ownership::Missing
            && shell.slices().collection.query.mastery == MasteryFilter::Mastered
    });
    assert_eq!(find("Mastery: Mastered").accessible_checked(), Some(true));
    assert_eq!(find("Ownership: Unowned").accessible_checked(), Some(true));
    assert_eq!(ui.get_collection_page_label(), "1 match · 7 in collection");
    assert!(find("1 match · 7 in collection").size().width > 0.0);
    assert_eq!(ui.get_collection_cards().row_count(), 1);
    assert_eq!(
        ui.get_collection_cards().row_data(0).unwrap().name,
        "Sold frame"
    );
    click_control("Ownership: Any");
    until(&|| {
        shell.slices().collection.query.ownership == Ownership::All
            && shell.slices().collection.query.mastery == MasteryFilter::Mastered
    });
    click_control("Ownership: Owned");
    click_control("Mastery: Unmastered");
    until(&|| {
        shell.slices().collection.query.ownership == Ownership::Owned
            && shell.slices().collection.query.mastery == MasteryFilter::Unmastered
    });
    assert_eq!(ui.get_collection_cards().row_count(), 1);
    assert_eq!(
        ui.get_collection_cards().row_data(0).unwrap().name,
        "Fixture weapon"
    );
    assert_eq!(
        ui.get_collection_summary(),
        "All Items: 7 · Owned: 1 · Unowned: 3 · No ownership data: 3 · Mastered: 1"
    );
    // Rapid edits compose before the runtime processes either request.
    ui.invoke_collection_ownership(ui::OwnershipFilter::Missing);
    ui.invoke_collection_mastery_filter(ui::MasterySelection::Mastered);
    until(&|| {
        shell.slices().collection.query.ownership == Ownership::Missing
            && shell.slices().collection.query.mastery == MasteryFilter::Mastered
    });
    click_control("Mastery: Any");
    until(&|| {
        shell.slices().collection.query.mastery == MasteryFilter::All
            && shell.slices().collection.query.ownership == Ownership::Missing
    });
    click_control("Ownership: Any");
    until(&|| shell.slices().collection.query.ownership == Ownership::All);
    assert_eq!(ui.get_collection_cards().row_count(), 7);
    let (_, invalid_facts) = warframe_acquisition::InventoryJsonDecoder::default()
        .decode_with_facts(
            br#"{
        "LastInventorySync":1, "Suits":null,
        "LongGuns":[{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Fixture"}],
        "XPInfo":[{"ItemType":null,"XP":900000}]
    }"#,
        )
        .unwrap();
    fake.set_game_read(InventoryRead {
        rows,
        facts: Some(invalid_facts),
        ..Default::default()
    });
    ui.invoke_collection_refresh();
    until(&|| ui.get_collection_summary().contains("Mastered: unknown"));
    assert!(!ui.get_collection_summary().contains("Mastered: 0"));
    let sold = ui
        .get_collection_cards()
        .iter()
        .find(|card| card.name == "Sold frame")
        .unwrap();
    assert!(!sold.unowned && !sold.mastered && !sold.detail.contains("Ownership unknown"));
    ui.invoke_collection_ownership(ui::OwnershipFilter::Owned);
    ui.invoke_collection_mastery_filter(ui::MasterySelection::Unmastered);
    until(&|| {
        shell.slices().collection.query.ownership == Ownership::Owned
            && shell.slices().collection.query.mastery == MasteryFilter::Unmastered
    });
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    until(&|| !ui.get_collection_verified() && ui.get_collection_cards().row_count() == 7);
    assert_eq!(shell.slices().collection.query.mastery, MasteryFilter::All);
    assert_eq!(
        shell.slices().collection.query.ownership,
        runtime::collection::Ownership::All
    );
    assert!(
        ui.get_collection_cards().iter().all(|card| !card.unowned
            && !card.mastered
            && !card.detail.contains("Ownership unknown"))
    );
    assert!(!shell.slices().mastery.available);
    for label in [
        "Ownership: Any",
        "Ownership: Owned",
        "Ownership: Unowned",
        "Mastery: Any",
        "Mastery: Mastered",
        "Mastery: Unmastered",
    ] {
        assert_eq!(
            find(label).accessible_enabled(),
            Some(false),
            "{label} disabled without live inventory"
        );
    }
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.6 });
    ui.window().set_size(slint::PhysicalSize::new(1440, 896));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    settle();
    let assert_toolbar_fits = |width: f32, height: f32| {
        for row in [
            &["Catalogue", "PROGRESS", "MASTERY HELPER"][..],
            &[
                "Search collection",
                "Ownership: Any",
                "Ownership: Owned",
                "Ownership: Unowned",
                "Mastery: Any",
                "Mastery: Mastered",
                "Mastery: Unmastered",
            ][..],
        ] {
            let mut right = 0.0;
            for label in row {
                let element = find(label);
                let pos = element.absolute_position();
                let size = element.size();
                assert!(
                    size.width > 0.0
                        && size.height > 0.0
                        && pos.x >= right
                        && pos.x + size.width <= width
                        && pos.y + size.height <= height,
                    "{label} fits without overlapping at {width} × {height}: {pos:?} {size:?}"
                );
                right = pos.x + size.width;
            }
        }
        let helper = find("MASTERY HELPER");
        let catalogue = find(ui.get_collection_catalogue_age().as_str());
        let inventory = find(ui.get_collection_inventory_age().as_str());
        assert!(
            helper.absolute_position().x + helper.size().width <= catalogue.absolute_position().x
        );
        assert!(
            catalogue.absolute_position().x + catalogue.size().width
                <= inventory.absolute_position().x
        );
        assert!(inventory.absolute_position().x + inventory.size().width <= width);
        if !ui.get_collection_source_qualifier().is_empty() {
            let qualifier = find(ui.get_collection_source_qualifier().as_str());
            assert!(
                inventory.absolute_position().x + inventory.size().width
                    <= qualifier.absolute_position().x
            );
            assert!(qualifier.absolute_position().x + qualifier.size().width <= width);
        }
    };
    assert_toolbar_fits(900.0, 560.0);
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    ui.window().set_size(LogicalSize::new(1280.0, 800.0));
    settle();
    assert_toolbar_fits(1280.0, 800.0);
    ui.invoke_collection_progress_toggle();
    settle();
    assert!(
        ui.get_collection_progress_status()
            .contains("Saved inventory")
    );
    let frame = ui
        .get_collection_progress_rows()
        .iter()
        .find(|row| row.category == "Warframes")
        .unwrap();
    assert_eq!(frame.ownership, "0 / 1");
    assert_eq!(frame.ownership_detail, "1 without ownership data");
    assert_eq!(frame.mastery, "0 / 1");
    assert_eq!(frame.mastery_detail, "1 unknown");
    assert!(
        ui.get_collection_inventory_age()
            .starts_with("Inventory (saved): ")
    );
    assert_eq!(
        ui.get_collection_summary(),
        "All Items: 7 · No ownership data · Mastered unknown"
    );
    ui.hide().unwrap();
    drop(shell);
    runtime.shutdown();
}
