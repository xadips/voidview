//! Fixture-backed helper navigation, uncertainty and access withdrawal.
use super::snapshot;
use crate::harness;
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use runtime::{
    Runtime,
    access::{AccessIntent, AccessMode, PersistedSetup, Preferences},
    collection::{CollectionRow, CraftCatalogRead, InventoryRead},
    fake::FakeBackend,
};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Model, PhysicalSize};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use ui::shell::{Shell, ShellOptions};
use ui::view::Page;
use warframe_acquisition::{
    CatalogIndex, CraftCatalog, InventoryJsonDecoder, PriceTable, RelicRewardIndex,
};

fn save_snapshot(buffer: &slint::SharedPixelBuffer<slint::Rgba8Pixel>, scale: f32) {
    if std::env::var_os("VOIDVIEW_TEST_SCREENSHOTS").is_none() {
        return;
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/test-output/screenshots/mastery-relic-routes-{scale:.1}.png"
    ));
    harness::write_png(buffer, &path);
}

#[test]
fn helper_shows_live_fixtures_and_withdraws_on_downgrade() {
    harness::set_headless_platform(false);
    let mut items: serde_json::Value = serde_json::from_slice(br#"[
      {"uniqueName":"/Lotus/Powersuits/Fixture/TestPrime","name":"Fixture Prime","type":"Warframe","category":"Warframes","masterable":true,"components":[
        {"uniqueName":"/Lotus/Types/Recipes/FixturePrimeBlueprint","name":"Blueprint","tradable":true,"ducats":45},
        {"uniqueName":"/Lotus/Types/Recipes/FixturePrimeChassisComponent","name":"Chassis","tradable":true,"ducats":15}]},
      {"uniqueName":"/Lotus/Weapons/Paracesis","name":"Paracesis","type":"Melee","category":"Melee","masterable":true},
      {"uniqueName":"/Lotus/Powersuits/EntratiMech/NechroTech","name":"Voidrig","type":"Necramech","category":"Warframes","masterable":true},
      {"uniqueName":"/Lotus/Powersuits/Archwing/FixtureWing","name":"Fixture Archwing","type":"Archwing","category":"Archwing","masterable":true},
      {"uniqueName":"/Lotus/Weapons/FixtureArchGun","name":"Fixture Archgun","type":"Arch-gun","category":"Arch-gun","masterable":true},
      {"uniqueName":"/Lotus/Powersuits/Fixture/Craftable","name":"Craftable Frame","type":"Warframe","category":"Warframes","masterable":true},
      {"uniqueName":"/Lotus/Weapons/FixturePending","name":"Pending Rifle","type":"Rifle","category":"Primary","masterable":true}
    ]"#).unwrap();
    items.as_array_mut().unwrap().push(serde_json::json!({
        "uniqueName": "/Lotus/Weapons/Tenno/Rifle/VandalSniperRifle",
        "name": "Snipetron Vandal", "type": "Sniper", "category": "Primary", "masterable": true,
        "components": [
            {"uniqueName":"/Lotus/Types/Recipes/Weapons/SnipetronVandalBlueprint", "name":"Blueprint", "tradable":true},
            {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/SnipetronVandalBarrel", "name":"Barrel", "tradable":true},
            {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/SnipetronVandalReceiver", "name":"Receiver", "tradable":true},
            {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/SnipetronVandalStock", "name":"Stock", "tradable":true}
        ]
    }));
    // This refinement exists only in the moving item catalogue; Browse must still focus it.
    items.as_array_mut().unwrap().push(serde_json::json!({
        "uniqueName":"/Lotus/Types/Game/Projections/A1Bronze", "name":"Lith A1 Intact",
        "type":"Relic", "category":"Relics", "rewards":[
            {"chance":100,"item":{"name":"Fixture Prime Blueprint"}}]
    }));
    for i in 0..30 {
        items.as_array_mut().unwrap().push(serde_json::json!({
            "uniqueName":format!("/Lotus/Weapons/Fixture{i}"), "name":format!("Zzz fixture {i}"),
            "type":"Rifle", "category":"Primary", "masterable":true
        }));
    }
    let catalog = Arc::new(CatalogIndex::from_wfcd_json(items.to_string().as_bytes()).unwrap());
    let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&catalog)
        .decode_with_facts(
            br#"{
      "LastInventorySync":1,"Suits":[],"LongGuns":[],"Melee":[{"ItemType":"/Lotus/Weapons/Paracesis","Polarized":3}],
      "MiscItems":[{"ItemType":"/Lotus/Types/Game/Projections/A1Bronze","ItemCount":3},{"ItemType":"/Lotus/Types/Game/Projections/B1Bronze","ItemCount":2},{"ItemType":"/Lotus/Types/Game/Projections/C1Bronze","ItemCount":3},{"ItemType":"/Lotus/Items/FixtureResource","ItemCount":4}],
      "Recipes":[{"ItemType":"/Lotus/Recipes/FixtureFrameBlueprint","ItemCount":1},{"ItemType":"/Lotus/Recipes/PendingRifleAlternate","ItemCount":1},{"ItemType":"/Lotus/Types/Recipes/FixturePrimeChassisBlueprint","ItemCount":1}],
      "PendingRecipes":[{"ItemType":"/Lotus/Recipes/PendingRifleAlternate","ItemCount":1}],
      "XPInfo":[{"ItemType":"/Lotus/Weapons/Paracesis","XP":612500}]
    }"#,
        )
        .unwrap();
    let rows = snapshot.entries().iter().map(CollectionRow::from).collect();
    let relics = RelicRewardIndex::from_wfcd_json(br#"[
        {"uniqueName":"/Lotus/Types/Game/Projections/B1Bronze","name":"Lith B1 Intact","vaulted":false,"rewards":[{"chance":100,"item":{"name":"Fixture Prime Chassis Blueprint"}}]},
        {"uniqueName":"/Lotus/Types/Game/Projections/C1Bronze","name":"Lith C1 Intact","vaulted":false,"rewards":[{"chance":100,"item":{"name":"Forma Blueprint"}}]}
    ]"#).unwrap();
    let recipes = CraftCatalog::from_export(br#"{"ExportRecipes":[
      {"uniqueName":"/Lotus/Types/Recipes/FixturePrimeBlueprint","resultType":"/Lotus/Powersuits/Fixture/TestPrime","num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[]},
      {"uniqueName":"/Lotus/Recipes/FixtureFrameBlueprint","resultType":"/Lotus/Powersuits/Fixture/Craftable","num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[{"ItemType":"/Lotus/Items/FixtureResource","ItemCount":3,"ProductCategory":"MiscItems"}]},
      {"uniqueName":"/Lotus/Recipes/PendingRifleAlternate","resultType":"/Lotus/Weapons/FixturePending","num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[]},
      {"uniqueName":"/Lotus/Types/Recipes/Weapons/SnipetronVandalBlueprint","resultType":"/Lotus/Weapons/Tenno/Rifle/VandalSniperRifle","num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[]}
    ]}"#).unwrap();
    let prices = PriceTable::from_dump_json(
        br#"{
      "Fixture Prime Blueprint":[{"order_type":"sell","median":50}],
      "Snipetron Vandal Set":[{"order_type":"sell","median":50}],
      "Snipetron Vandal Blueprint":[{"order_type":"sell","median":8}],
      "Snipetron Vandal Barrel":[{"order_type":"sell","median":18}],
      "Snipetron Vandal Receiver":[{"order_type":"sell","median":10}],
      "Snipetron Vandal Stock":[{"order_type":"sell","median":19}]
    }"#,
        "2026-11-25",
    )
    .unwrap();
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_catalog(Arc::clone(&catalog))
            .with_cached_prices(prices)
            .with_cached_relic_catalog(relics, 10)
            .with_cached_recipes(CraftCatalogRead {
                index: Arc::new(recipes),
                fetched_unix: 10,
                modified_unix: None,
                manifest: "fixture".into(),
            }),
    );
    let mut read: InventoryRead = runtime::collection::fake_session::inventory();
    read.rows = rows;
    read.facts = Some(facts);
    fake.set_game_read(read.clone());
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
    let ui = shell.window();
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.show().unwrap();
    let settle = || {
        shell.pump();
        mock_elapsed_time(Duration::from_millis(30));
        ui.window().take_snapshot().unwrap();
    };
    let until = |predicate: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !predicate() {
            settle();
            assert!(start.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(5));
        }
        settle();
    };
    until(&|| {
        shell.slices().collection.ownership_verified
            && shell.slices().collection.craft_catalog.is_some()
    });
    ui.invoke_collection_refresh();
    until(&|| shell.slices().collection.mastery_helper_holdings.is_some());
    until(&|| shell.slices().collection.overlay_data.prices.is_some());
    ElementHandle::find_by_accessible_label(ui, "MASTERY HELPER")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    settle();
    assert!(ui.get_mastery_helper_open());
    assert_eq!(ui.get_mastery_helper_rows().row_count(), 25);
    assert!(
        ElementHandle::find_by_accessible_label(ui, "DETAILS for Paracesis")
            .next()
            .is_none()
    );
    assert_eq!(
        ui.get_mastery_helper_rows().row_data(0).unwrap().name,
        "Paracesis"
    );
    assert_eq!(
        ui.get_mastery_helper_rows().row_data(1).unwrap().name,
        "Pending Rifle"
    );
    assert_eq!(
        ui.get_mastery_helper_rows().row_data(2).unwrap().name,
        "Craftable Frame"
    );
    let sword = ui
        .get_mastery_helper_rows()
        .iter()
        .find(|row| row.name == "Paracesis")
        .unwrap();
    assert!(sword.status.contains("Owned to level") && sword.status.contains("35/40"));
    assert!(
        sword.status.contains("500 Mastery remaining")
            && sword.status.contains("100 available at current cap")
            && sword.status.contains("400 after additional Forma")
    );
    let frame = ui
        .get_mastery_helper_rows()
        .iter()
        .find(|row| row.name == "Fixture Prime")
        .unwrap();
    assert!(frame.status.contains("Missing") && frame.details.contains("50 Platinum"));
    assert!(
        frame.details.contains("Recipe coverage partial") && frame.details.contains("missing 1")
    );
    let blueprint = frame
        .parts
        .iter()
        .find(|part| {
            part.routes
                .iter()
                .any(|route| route.name == "Lith A1 Intact")
        })
        .unwrap();
    assert_eq!(blueprint.route_badge, "×3");
    assert!(!frame.details.contains("Lith A1"));
    // Cached estimates sort collapsed cards immediately and change after a holdings refresh.
    ui.invoke_mastery_helper_set_sort(3);
    assert_eq!(
        ui.get_mastery_helper_rows().row_data(0).unwrap().name,
        "Fixture Prime"
    );
    assert_eq!(
        ui.get_mastery_helper_rows().row_data(1).unwrap().name,
        "Snipetron Vandal"
    );
    let (updated_snapshot, updated_facts) = InventoryJsonDecoder::with_catalog(&catalog)
        .decode_with_facts(br#"{
          "LastInventorySync":1,"Suits":[],"LongGuns":[],"Melee":[{"ItemType":"/Lotus/Weapons/Paracesis","Polarized":3}],
          "MiscItems":[{"ItemType":"/Lotus/Types/Recipes/Weapons/WeaponParts/SnipetronVandalBarrel","ItemCount":1},
                       {"ItemType":"/Lotus/Types/Recipes/Weapons/WeaponParts/SnipetronVandalReceiver","ItemCount":1}],
          "Recipes":[{"ItemType":"/Lotus/Types/Recipes/FixturePrimeChassisBlueprint","ItemCount":1}],
          "PendingRecipes":[],"XPInfo":[{"ItemType":"/Lotus/Weapons/Paracesis","XP":612500}]
        }"#).unwrap();
    let mut updated = read.clone();
    updated.rows = updated_snapshot
        .entries()
        .iter()
        .map(CollectionRow::from)
        .collect();
    updated.facts = Some(updated_facts);
    fake.set_game_read(updated);
    ui.invoke_collection_refresh();
    until(&|| {
        ui.get_mastery_helper_rows().row_data(0).is_some_and(|row| {
            row.name == "Snipetron Vandal" && row.estimate.contains("27 Platinum")
        })
    });
    fake.set_game_read(read.clone());
    ui.invoke_collection_refresh();
    until(&|| {
        ui.get_mastery_helper_rows()
            .row_data(0)
            .is_some_and(|row| row.name == "Fixture Prime")
    });
    ui.invoke_mastery_helper_set_sort(0);
    ui.invoke_mastery_helper_search("Craftable Frame".into());
    let craftable = ui.get_mastery_helper_rows().row_data(0).unwrap();
    assert!(craftable.action.contains("observed requirements held"));
    assert!(
        craftable
            .details
            .contains("Tracked market components unavailable")
    );
    assert!(!craftable.details.contains("Recipe unavailable"));
    assert!(
        craftable
            .action
            .contains("100 credits required, balance unknown")
    );
    ui.invoke_mastery_helper_search("Pending Rifle".into());
    let pending = ui.get_mastery_helper_rows().row_data(0).unwrap();
    assert!(pending.status.contains("In foundry"));
    assert!(pending.action.contains("Claim in Foundry when complete"));
    ui.invoke_mastery_helper_search("".into());
    ui.invoke_mastery_helper_next();
    assert!(ui.get_mastery_helper_page_label().ends_with("Page 2 of 2"));
    ui.invoke_mastery_helper_search("Zzz fixture 29".into());
    assert_eq!(ui.get_mastery_helper_page_label(), "1 suggestion");
    assert_eq!(
        ui.get_mastery_helper_rows().row_data(0).unwrap().name,
        "Zzz fixture 29"
    );
    ui.invoke_mastery_helper_set_view(1);
    ui.invoke_mastery_helper_search("Lith A1".into());
    let relic_row = ui.get_mastery_helper_rows().row_data(0).unwrap();
    assert_eq!(relic_row.name, "Fixture Prime");
    assert!(relic_row.parts.iter().any(|part| {
        part.routes
            .iter()
            .any(|route| route.name == "Lith A1 Intact" && route.quantity == "3 owned")
    }));
    ui.invoke_mastery_helper_search("Lith B1".into());
    assert_eq!(
        ui.get_mastery_helper_rows().row_count(),
        0,
        "a fulfilled part cannot match a hidden relic route"
    );
    ui.invoke_mastery_helper_search("Lith A1".into());
    ui.invoke_mastery_helper_set_category(2);
    assert_eq!(ui.get_mastery_helper_rows().row_count(), 0);
    ui.invoke_mastery_helper_set_category(1);
    ui.invoke_mastery_helper_set_progress(1);
    assert_eq!(ui.get_mastery_helper_rows().row_count(), 1);
    ui.invoke_mastery_helper_set_progress(2);
    assert_eq!(ui.get_mastery_helper_rows().row_count(), 0);
    ui.invoke_mastery_helper_set_progress(0);
    ui.invoke_mastery_helper_set_category(0);
    ui.invoke_mastery_helper_search("Fixture Prime".into());
    ui.invoke_mastery_helper_set_view(2);
    ui.invoke_mastery_helper_set_sort(3);
    let platinum_row = ui.get_mastery_helper_rows().row_data(0).unwrap();
    assert_eq!(platinum_row.name, "Fixture Prime");
    assert!(
        platinum_row
            .details
            .contains("other requirements and costs excluded")
    );
    ui.invoke_mastery_helper_search("Snipetron Vandal".into());
    let vandal = ui.get_mastery_helper_rows().row_data(0).unwrap();
    assert_eq!(vandal.name, "Snipetron Vandal");
    assert!(vandal.details.contains("tracked market parts: 55 Platinum"));
    assert!(vandal.details.contains("Snipetron Vandal Barrel: need 1"));
    ui.invoke_mastery_helper_set_sort(0);
    ui.invoke_mastery_helper_set_view(0);
    for name in ["Voidrig", "Fixture Archwing"] {
        ui.invoke_mastery_helper_search(name.into());
        ui.invoke_mastery_helper_set_category(1);
        assert_eq!(ui.get_mastery_helper_rows().row_count(), 0);
        ui.invoke_mastery_helper_set_category(4);
        assert_eq!(ui.get_mastery_helper_rows().row_count(), 1);
    }
    ui.invoke_mastery_helper_search("Fixture Archgun".into());
    ui.invoke_mastery_helper_set_category(4);
    assert_eq!(ui.get_mastery_helper_rows().row_count(), 0);
    ui.invoke_mastery_helper_set_category(2);
    assert_eq!(ui.get_mastery_helper_rows().row_count(), 1);
    ui.invoke_mastery_helper_set_category(0);
    ui.invoke_mastery_helper_search("".into());
    // Planner filters do not affect the helper's owned relic routes.
    ui.invoke_relic_set_era(3);
    ui.invoke_relic_set_owned(1);
    ui.invoke_mastery_helper_set_filter(2);
    ui.invoke_mastery_helper_search("Fixture Prime".into());
    let frame = ui.get_mastery_helper_rows().row_data(0).unwrap();
    assert_eq!(frame.name, "Fixture Prime");
    assert!(frame.parts.iter().any(|part| {
        part.routes
            .iter()
            .any(|route| route.name == "Lith A1 Intact")
    }));
    for label in ["Previous Mastery Helper page", "Next Mastery Helper page"] {
        assert!(
            ElementHandle::find_by_accessible_label(ui, label)
                .next()
                .is_none()
        );
    }
    assert!(frame.has_recipe);
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Open Fixture Prime in Foundry")
            .next()
            .is_some(),
        "recipe action is visible without expanding details"
    );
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
        settle();
        let image = window.take_snapshot().unwrap();
        for label in [
            "Mastery helper view",
            "Search Mastery Helper",
            "Mastery helper category",
            "Mastery helper progress",
            "Mastery helper filter",
            "Sort Mastery Helper",
        ] {
            let control = ElementHandle::find_by_accessible_label(ui, label)
                .next()
                .unwrap();
            let position = control.absolute_position();
            let size = control.size();
            assert!(
                position.x >= 0.0
                    && position.y >= 0.0
                    && position.x + size.width <= 900.0
                    && position.y + size.height <= 560.0,
                "{label} stays reachable at scale {scale}"
            );
        }
        let name = format!(
            "{}; {}; {}; {}; {}",
            frame.name, frame.category, frame.state, frame.rank_label, frame.action
        );
        let card = ElementHandle::find_by_accessible_label(ui, &name)
            .next()
            .unwrap();
        assert_eq!(
            card.accessible_role(),
            Some(i_slint_backend_testing::AccessibleRole::ListItem)
        );
        for (index, description, last_line) in [
            (1, "Fixture Prime", false),
            (2, "category", false),
            (3, "missing status", false),
            (4, "next action", false),
        ] {
            snapshot::assert_text_ink(&image, &card, index, scale, description, last_line);
        }
        let list = ElementHandle::find_by_accessible_label(
            ui,
            "Mastery helper. Use arrow keys, Page Up, Page Down, Home and End to scroll",
        )
        .next()
        .unwrap();
        assert!(
            card.absolute_position().x + card.size().width
                <= list.absolute_position().x + list.size().width - 12.0,
            "cards leave room for the scrollbar at scale {scale}"
        );
        assert!(card.absolute_position().y >= 0.0 && card.absolute_position().y < 560.0);
        assert!(!name.contains("Lith A1 Intact (3 owned)"));
        assert_eq!(
            (image.width(), image.height()),
            ((900.0 * scale) as u32, (560.0 * scale) as u32)
        );
        save_snapshot(&image, scale);
    }
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    ui.window().set_size(PhysicalSize::new(1280, 800));
    settle();
    let action = ElementHandle::find_by_accessible_label(ui, "Open Fixture Prime in Foundry")
        .next()
        .unwrap();
    assert!(action.absolute_position().x + action.size().width <= 1280.0);
    ui.window().set_size(PhysicalSize::new(900, 560));
    settle();
    ElementHandle::find_by_accessible_label(ui, "SHOW PARTS for Fixture Prime")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    ElementHandle::find_by_accessible_label(ui, "DETAILS for Fixture Prime")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    let switch_to_progress_and_back = || {
        for label in ["PROGRESS", "MASTERY HELPER"] {
            ElementHandle::find_by_accessible_label(ui, label)
                .next()
                .unwrap()
                .invoke_accessible_default_action();
            settle();
        }
    };
    switch_to_progress_and_back();
    let model = ui.get_mastery_helper_rows();
    let updated = model.row_data(0).unwrap();
    let mut artwork = updated.artwork.row_data(0).unwrap();
    artwork.has_image = true;
    updated.artwork.set_row_data(0, artwork);
    settle();
    assert!(
        ElementHandle::find_by_accessible_label(ui, "HIDE PARTS for Fixture Prime")
            .next()
            .is_some()
    );
    assert!(
        ElementHandle::find_by_accessible_label(ui, "HIDE DETAILS for Fixture Prime")
            .next()
            .is_some()
    );
    // A prior Browse search must not prevent an exact-refinement navigation.
    ui.invoke_relic_browse_search("unrelated relic".into());
    let current = ui.get_mastery_helper_rows().row_data(0).unwrap();
    let part = current
        .parts
        .iter()
        .find(|part| {
            part.routes
                .iter()
                .any(|route| route.name == "Lith A1 Intact")
        })
        .unwrap();
    let badge = part.route_accessible.to_string();
    let route_label = "Open Lith A1 Intact, 3 owned in Relics Browse";
    let window = ui.window();
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    window.set_size(PhysicalSize::new(1600, 900));
    window.dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(1600.0, 900.0),
    });
    settle();
    let button = ElementHandle::find_by_accessible_label(ui, &badge)
        .next()
        .unwrap();
    let p = button.absolute_position();
    let size = button.size();
    let position = slint::LogicalPosition::new(p.x + size.width / 2.0, p.y + size.height / 2.0);
    window.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    settle();
    assert!(
        ElementHandle::find_by_accessible_label(ui, route_label)
            .next()
            .is_some()
    );
    mock_elapsed_time(Duration::from_secs(31));
    ui.invoke_slices_changed();
    settle();
    // Space still reaches the focused badge after the age timer and unrelated refresh.
    window.dispatch_event(WindowEvent::KeyPressed { text: " ".into() });
    window.dispatch_event(WindowEvent::KeyReleased { text: " ".into() });
    settle();
    assert!(
        ElementHandle::find_by_accessible_label(ui, route_label)
            .next()
            .is_none()
    );
    window.dispatch_event(WindowEvent::KeyPressed { text: " ".into() });
    window.dispatch_event(WindowEvent::KeyReleased { text: " ".into() });
    settle();
    window.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    window.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Escape.into(),
    });
    settle();
    assert!(
        ElementHandle::find_by_accessible_label(ui, route_label)
            .next()
            .is_none()
    );
    window.dispatch_event(WindowEvent::KeyPressed { text: " ".into() });
    window.dispatch_event(WindowEvent::KeyReleased { text: " ".into() });
    settle();
    for scale in [1.0, 1.6] {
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
        window.dispatch_event(WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(750.0, 450.0),
            delta_x: 0.0,
            delta_y: -200.0,
        });
        settle();
        let route = ElementHandle::find_by_accessible_label(ui, route_label)
            .next()
            .unwrap();
        let pos = route.absolute_position();
        let size = route.size();
        assert!(
            pos.x >= 0.0
                && pos.x + size.width <= 900.0
                && pos.y >= 0.0
                && pos.y + size.height <= 560.0,
            "relic route remains reachable at 900×560 and scale {scale}"
        );
        let image = window.take_snapshot().unwrap();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-output/mastery-route-navigation");
        harness::write_png(&image, &dir.join(format!("route-900x560-{scale:.1}.png")));
    }
    let origin_scroll = ui.get_mastery_helper_scroll_offset();
    assert!(origin_scroll < 0.0);
    ElementHandle::find_by_accessible_label(ui, route_label)
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    settle();
    assert_eq!(ui.get_page(), Page::Relics.index() as i32);
    let selected = ui.get_relic_browse_cards().row_data(0).unwrap();
    assert_eq!(selected.name, "Lith A1");
    assert!(selected.highlighted);
    assert_eq!(selected.selected_refinement, "Lith A1 Intact");
    assert_eq!(ui.get_relic_browse_owned(), 1);
    ui.invoke_relic_browse_set_owned(0);
    assert!(
        ui.get_relic_browse_cards()
            .iter()
            .all(|card| !card.highlighted)
    );
    ElementHandle::find_by_accessible_label(ui, "BACK TO HELPER")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    settle();
    assert_eq!(ui.get_page(), Page::Collection.index() as i32);
    assert!((ui.get_mastery_helper_scroll_offset() - origin_scroll).abs() < 1.0);

    window.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Home.into(),
    });
    window.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Home.into(),
    });
    settle();
    assert_eq!(ui.get_mastery_helper_scroll_offset(), 0.0);

    assert_eq!(ui.get_mastery_helper_search_text(), "Fixture Prime");
    assert_eq!(
        ui.get_mastery_helper_rows().row_data(0).unwrap().name,
        "Fixture Prime"
    );
    ElementHandle::find_by_accessible_label(ui, "Open Fixture Prime in Foundry")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    settle();
    assert_eq!(ui.get_page(), Page::Foundry.index() as i32);
    assert!(ui.get_craft_tree_open());
    assert_eq!(ui.get_craft_tree_title(), "Fixture Prime");
    ElementHandle::find_by_accessible_label(ui, "Back to Mastery Helper")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    settle();
    assert_eq!(ui.get_page(), Page::Collection.index() as i32);
    assert_eq!(ui.get_mastery_helper_search_text(), "Fixture Prime");
    assert!(
        ElementHandle::find_by_accessible_label(
            ui,
            &format!(
                "{}, {}",
                frame.parts.row_data(0).unwrap().ingredient.name,
                frame.parts.row_data(0).unwrap().ingredient.status
            )
        )
        .next()
        .is_some()
    );
    // Returning initially reveals the item, but an explicit sort must restore its real order.
    ui.invoke_mastery_helper_set_filter(0);
    ui.set_mastery_helper_search_text("Fixture ".into());
    ui.invoke_mastery_helper_search("Fixture ".into());
    ui.invoke_mastery_helper_set_sort(1);
    ui.invoke_mastery_helper_open_foundry(frame.path.clone());
    assert_eq!(ui.get_page(), Page::Foundry.index() as i32);
    ui.invoke_craft_close();
    assert_eq!(ui.get_page(), Page::Collection.index() as i32);
    assert_eq!(
        ui.get_mastery_helper_rows().row_data(0).unwrap().name,
        "Fixture Prime"
    );
    ui.invoke_mastery_helper_set_sort(1);
    assert_eq!(
        ui.get_mastery_helper_rows().row_data(0).unwrap().name,
        "Fixture Archgun"
    );

    // Leaving the destination without returning must also discard the temporary pin.
    ui.invoke_mastery_helper_open_foundry(frame.path.clone());
    assert!(ui.get_mastery_helper_return_available());
    ui.set_page(Page::Relics.index() as i32);
    ui.invoke_page_changed(Page::Relics.index() as i32);
    assert!(!ui.get_mastery_helper_return_available());
    ui.set_page(Page::Collection.index() as i32);
    ui.invoke_page_changed(Page::Collection.index() as i32);
    assert_eq!(
        ui.get_mastery_helper_rows().row_data(0).unwrap().name,
        "Fixture Archgun"
    );
    ui.set_mastery_helper_search_text("Fixture Prime".into());
    ui.invoke_mastery_helper_search("Fixture Prime".into());
    ui.invoke_mastery_helper_set_filter(2);
    ui.invoke_mastery_helper_set_sort(0);
    ui.invoke_mastery_helper_search("no match".into());
    assert_eq!(ui.get_mastery_helper_rows().row_count(), 0);
    ui.invoke_mastery_helper_search("Fixture Prime".into());
    settle();
    assert!(
        ElementHandle::find_by_accessible_label(ui, "HIDE PARTS for Fixture Prime")
            .next()
            .is_some()
    );
    assert!(
        ElementHandle::find_by_accessible_label(ui, "HIDE DETAILS for Fixture Prime")
            .next()
            .is_some()
    );
    ui.invoke_mastery_helper_search("".into());
    ui.invoke_mastery_helper_set_filter(0);
    ui.invoke_relic_set_era(0);
    ui.invoke_relic_set_owned(0);
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Mastery helper filter")
            .next()
            .is_some()
    );
    // From the rail, Tab reaches the collection tabs, filter, and named list.
    let window = ui.window();
    let position = slint::LogicalPosition::new(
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
    for key in [Key::Tab; 9] {
        window.dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        window.dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    }
    let first = ui.get_mastery_helper_rows().row_data(0).unwrap();
    let first_label = format!(
        "{}; {}; {}; {}; {}",
        first.name, first.category, first.state, first.rank_label, first.action
    );
    let list = ElementHandle::find_by_accessible_label(
        ui,
        "Mastery helper. Use arrow keys, Page Up, Page Down, Home and End to scroll",
    )
    .next()
    .unwrap();
    assert_eq!(
        list.accessible_role(),
        Some(i_slint_backend_testing::AccessibleRole::List)
    );
    let card = ElementHandle::find_by_accessible_label(ui, &first_label)
        .next()
        .unwrap();
    let top = card.absolute_position().y;
    for key in [Key::End, Key::Home] {
        window.dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        window.dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        window.take_snapshot().unwrap();
        if key == Key::End {
            assert!(card.absolute_position().y < top, "End scrolls the helper");
        } else {
            assert!(
                (card.absolute_position().y - top).abs() < 1.0,
                "Home restores the helper"
            );
        }
    }
    window.dispatch_event(WindowEvent::KeyPressed {
        text: Key::End.into(),
    });
    window.dispatch_event(WindowEvent::KeyReleased {
        text: Key::End.into(),
    });
    window.take_snapshot().unwrap();
    let offset = ui.get_mastery_helper_scroll_offset();
    assert!(offset < 0.0);
    switch_to_progress_and_back();
    assert!(
        (ui.get_mastery_helper_scroll_offset() - offset).abs() < 1.0,
        "switching tabs restores the helper scroll position"
    );
    // A known-unowned frame is not called missing when the foundry section is absent.
    let (partial_snapshot, partial_facts) = InventoryJsonDecoder::with_catalog(&catalog)
        .decode_with_facts(
            br#"{
        "LastInventorySync":1,"Suits":[],"LongGuns":[],"Melee":[{"ItemType":"/Lotus/Weapons/Paracesis","Polarized":3}],
        "MiscItems":[{"ItemType":"/Lotus/Types/Game/Projections/A1Bronze","ItemCount":3}],
        "Recipes":[{"ItemType":"/Lotus/Types/Recipes/FixturePrimeBlueprint","ItemCount":1}],"XPInfo":[{"ItemType":"/Lotus/Weapons/Paracesis","XP":612500}]
    }"#,
        )
        .unwrap();
    read.rows = partial_snapshot
        .entries()
        .iter()
        .map(CollectionRow::from)
        .collect();
    read.facts = Some(partial_facts);
    fake.set_game_read(read);
    ui.invoke_collection_refresh();
    until(&|| {
        ui.get_mastery_helper_rows().iter().any(|row| {
            row.name == "Fixture Prime"
                && row.status.contains("Unowned")
                && row.status.contains("foundry status unknown")
        })
    });
    let frame = ui
        .get_mastery_helper_rows()
        .iter()
        .find(|row| row.name == "Fixture Prime")
        .unwrap();
    assert!(frame.details.contains("held unknown"));
    assert!(!frame.details.contains("held at least 1"));
    assert!(frame.details.contains("missing 0"));
    let (partial_snapshot, partial_facts) = InventoryJsonDecoder::with_catalog(&catalog)
        .decode_with_facts(
            br#"{
        "LastInventorySync":1,"Suits":[],"LongGuns":[],"Melee":[{"ItemType":"/Lotus/Weapons/Paracesis","Polarized":3}],
        "MiscItems":[{"ItemType":"/Lotus/Types/Game/Projections/A1Bronze","ItemCount":3},{"ItemType":"/Lotus/Types/Game/Projections/C1Bronze","ItemCount":3},{"ItemType":null}],
        "Recipes":[],"XPInfo":[{"ItemType":"/Lotus/Weapons/Paracesis","XP":612500}]
    }"#,
        )
        .unwrap();
    let mut partial = runtime::collection::fake_session::inventory();
    partial.rows = partial_snapshot
        .entries()
        .iter()
        .map(CollectionRow::from)
        .collect();
    partial.facts = Some(partial_facts);
    fake.set_game_read(partial);
    ui.invoke_collection_refresh();
    until(&|| {
        ui.get_mastery_helper_rows().iter().any(|row| {
            row.name == "Fixture Prime"
                && row.parts.iter().any(|part| {
                    part.routes
                        .iter()
                        .any(|route| route.quantity == "3 observed")
                })
        })
    });
    let frame = ui
        .get_mastery_helper_rows()
        .iter()
        .find(|row| row.name == "Fixture Prime")
        .unwrap();
    assert!(
        frame
            .parts
            .iter()
            .any(|part| part.route_badge == "×3" && part.route_accessible.contains("incomplete"))
    );
    ui.invoke_mastery_helper_search("Fixture Prime".into());
    ui.invoke_mastery_helper_set_filter(2);
    assert_eq!(ui.get_mastery_helper_rows().row_count(), 1);
    assert!(
        !ui.get_mastery_helper_rows()
            .row_data(0)
            .unwrap()
            .status
            .contains("Missing")
    );
    ui.invoke_mastery_helper_search("".into());
    ui.invoke_mastery_helper_set_filter(1);
    assert_eq!(ui.get_mastery_helper_rows().row_count(), 1);
    ui.invoke_mastery_helper_set_filter(0);
    ui.invoke_mastery_helper_next();
    assert!(ui.get_mastery_helper_page_label().ends_with("Page 2 of 2"));
    // Both models survive navigation; withdrawing access must scrub the hidden projections too.
    ui.invoke_mastery_helper_toggle();
    assert!(!ui.get_mastery_helper_open());
    assert!(ui.get_mastery_helper_rows().row_count() > 0);
    ui.set_page(Page::Relics.index() as i32);
    ui.invoke_page_changed(Page::Relics.index() as i32);
    ui.invoke_relic_set_view(1);
    until(&|| ui.get_relic_rows().row_count() == 2);
    assert!(
        ui.get_relic_rows()
            .iter()
            .any(|row| row.name == "Lith C1" && row.intact_owned == "≥3 owned")
    );
    ui.set_page(Page::Collection.index() as i32);
    ui.set_mastery_helper_open(true);
    ui.invoke_page_changed(Page::Collection.index() as i32);
    ui.invoke_mastery_helper_set_view(1);
    ui.invoke_mastery_helper_search("Fixture Prime".into());
    let frame = ui.get_mastery_helper_rows().row_data(0).unwrap();
    let part = frame
        .parts
        .iter()
        .find(|part| part.routes.row_count() > 0)
        .unwrap();
    let route = part.routes.row_data(0).unwrap();
    ui.invoke_mastery_helper_routes_open(frame.path.clone(), part.path.clone(), true);
    ui.set_page(Page::Relics.index() as i32);
    ui.invoke_page_changed(Page::Relics.index() as i32);
    ui.invoke_relic_set_view(0);
    ui.window().take_snapshot().unwrap();
    let search = ElementHandle::find_by_accessible_label(ui, "Search relics or rewards")
        .next()
        .unwrap();
    let origin = search.absolute_position();
    let point = slint::LogicalPosition::new(origin.x + 20.0, origin.y + 10.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: point,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: point,
        button: PointerEventButton::Left,
    });
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: "x".into() });
    assert!(ui.get_relic_browse_search_pending());
    ui.invoke_mastery_helper_open_relic(frame.path, route.path, route.name);
    mock_elapsed_time(Duration::from_millis(200));
    assert!(!ui.get_relic_browse_search_pending());
    assert_eq!(ui.get_relic_browse_search_text(), "");
    assert!(
        ui.get_relic_browse_cards()
            .iter()
            .any(|card| card.highlighted)
    );
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: point,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: point,
        button: PointerEventButton::Left,
    });
    for ch in "Lith".chars() {
        ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: ch.to_string().into(),
        });
        ui.window().dispatch_event(WindowEvent::KeyReleased {
            text: ch.to_string().into(),
        });
    }
    ui.invoke_relic_refresh_data();
    shell.pump();
    assert!(ui.get_relic_browse_search_pending());
    assert_eq!(ui.get_relic_browse_search_text(), "Lith");
    mock_elapsed_time(Duration::from_millis(200));
    assert!(!ui.get_relic_browse_search_pending());
    assert_eq!(ui.get_relic_browse_search_text(), "Lith");
    assert!(
        ui.get_relic_browse_cards()
            .iter()
            .all(|card| !card.highlighted)
    );
    assert!(ui.get_mastery_helper_return_available());
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    until(&|| shell.slices().collection.mastery_helper_holdings.is_none());
    assert_eq!(ui.get_mastery_helper_rows().row_count(), 0);
    assert!(!ui.get_mastery_helper_return_available());
    assert_eq!(ui.get_mastery_helper_page_label(), "0 suggestions");
    assert!(!ui.get_mastery_helper_can_previous() && !ui.get_mastery_helper_can_next());
    assert!(ui.get_mastery_helper_status().contains("unavailable"));
    assert_eq!(
        ui.get_relic_rows().row_count(),
        2,
        "public relic data remains visible"
    );
    assert!(
        ui.get_relic_rows()
            .row_data(0)
            .unwrap()
            .status
            .contains("Owned unknown")
    );
    assert!(ui.get_relic_status().contains("Ownership unavailable"));
    ui.hide().unwrap();
    drop(shell);
    runtime.shutdown();
}
