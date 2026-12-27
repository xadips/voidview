//! Foundry fixture rendered on the software testing backend; no game or desktop access.
use crate::harness;
use std::cell::RefCell;
use std::rc::Rc;

use i_slint_backend_testing::{
    AccessibleRole, ElementHandle, TestingBackend, TestingBackendOptions,
};
use slint::{
    ComponentHandle, Model, ModelRc, VecModel,
    platform::{Key, PointerEventButton, WindowEvent},
};
use ui::view::{Page, ViewContext, pages};

mod relics;

fn assert_left_border(
    ui: &ui::MainWindow,
    image: &slint::SharedPixelBuffer<slint::Rgba8Pixel>,
    label: &str,
    expected: (u8, u8, u8),
) {
    let row = ElementHandle::find_by_accessible_label(ui, label)
        .next()
        .expect("ingredient row is visible");
    let position = row.absolute_position();
    let size = row.size();
    let x = position.x.round() as usize;
    let y = (position.y + size.height / 2.0).round() as usize;
    let pixel = image.as_slice()[y * image.width() as usize + x];
    assert_eq!((pixel.r, pixel.g, pixel.b), expected, "{label}");
}

#[test]
fn cards_and_nested_tree_are_reachable_at_minimum_and_fractional_scale() {
    harness::set_headless_platform(false);
    let ui = ui::MainWindow::new().unwrap();
    ui.set_pages(ModelRc::new(VecModel::from(pages(
        &runtime::Slices::default(),
        &ViewContext::default(),
    ))));
    ui.set_page(Page::Foundry.index() as i32);
    ui.set_craft_status("Digital Extremes recipes · Saved inventory · captured 1 hour ago · coverage may be partial".into());
    ui.set_collection_status(
        "Saved inventory · captured 1 hour ago · coverage may be partial.".into(),
    );
    ui.set_collection_source_qualifier("Partial coverage".into());
    ui.set_collection_category_index(1);
    ui.set_collection_cards(ModelRc::new(VecModel::from(vec![ui::CollectionCard {
        name: "Fixture frame".into(),
        ..Default::default()
    }])));
    ui.set_craft_cards(ModelRc::new(VecModel::from(vec![ui::CraftCard {
        path: "/Lotus/Frame/Fixture".into(),
        name: "Fixture frame".into(),
        accessible_detail: "Chassis, Held 0 · need 1".into(),
        has_recipe: true,
        ingredients: ModelRc::new(VecModel::from(vec![
            ui::CraftIngredient {
                name: "Built Systems".into(),
                status: "Have 1 / 1".into(),
                blueprint_status: "Blueprint held 1".into(),
                availability: 1,
                fallback: "BP".into(),
                ..Default::default()
            },
            ui::CraftIngredient {
                name: "Chassis".into(),
                status: "Held 0 · need 1".into(),
                blueprint_status: "Blueprint held 2".into(),
                availability: 2,
                fallback: "◇".into(),
                ..Default::default()
            },
        ])),
        more: "+1 more in recipe".into(),
        ..Default::default()
    }])));
    ui.set_craft_card_height(270.0);
    let opened = Rc::new(RefCell::new(String::new()));
    let result = opened.clone();
    ui.on_craft_open(move |path| *result.borrow_mut() = path.to_string());
    let toggled = Rc::new(RefCell::new(String::new()));
    let result = toggled.clone();
    ui.on_craft_toggle(move |id| *result.borrow_mut() = id.to_string());
    let closed = Rc::new(std::cell::Cell::new(0));
    let result = closed.clone();
    ui.on_craft_close(move || result.set(result.get() + 1));
    let category = Rc::new(std::cell::Cell::new(-1));
    let selected_category = category.clone();
    ui.on_collection_category(move |index| selected_category.set(index));
    ui.show().unwrap();
    let image = ui.window().take_snapshot().unwrap();
    assert_left_border(
        &ui,
        &image,
        "Built Systems, Have 1 / 1, Blueprint held 1",
        (53, 105, 78),
    );
    assert_left_border(
        &ui,
        &image,
        "Chassis, Held 0 · need 1, Blueprint held 2",
        (115, 64, 63),
    );
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "Chassis, Held 0 · need 1, Blueprint held 2")
            .next()
            .is_some()
    );
    for (label, expected) in [
        ("Foundry category: Archwing", 5),
        ("Foundry category: Other weapons", 6),
        ("Foundry category: Companions", 7),
        ("Foundry category: Vehicles", 12),
    ] {
        ElementHandle::find_by_accessible_label(&ui, label)
            .next()
            .unwrap()
            .invoke_accessible_default_action();
        assert_eq!(category.get(), expected);
    }
    let window = ui.window();
    for (width, height, scale) in [
        (900.0, 560.0, 1.0),
        (900.0, 560.0, 1.6),
        (1280.0, 800.0, 1.0),
        (1600.0, 900.0, 1.0),
    ] {
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        window.set_size(slint::PhysicalSize::new(
            (width * scale) as u32,
            (height * scale) as u32,
        ));
        window.dispatch_event(WindowEvent::Resized {
            size: slint::LogicalSize::new(width, height),
        });
        let snapshot = window.take_snapshot().unwrap();
        if let Some(dir) = std::env::var_os("VOIDVIEW_FOUNDRY_SCREENSHOTS") {
            harness::write_png(
                &snapshot,
                &std::path::Path::new(&dir)
                    .join(format!("foundry-{width:.0}x{height:.0}-{scale:.1}.png")),
            );
        }
        let titles: Vec<_> = ElementHandle::find_by_accessible_label(&ui, "Foundry").collect();
        let rail = titles
            .iter()
            .find(|element| element.accessible_role() == Some(AccessibleRole::Tab))
            .unwrap();
        let rail_right = rail.absolute_position().x + rail.size().width;
        assert!(
            titles
                .iter()
                .filter(|element| element.accessible_role() == Some(AccessibleRole::Text))
                .all(|element| element.absolute_position().x < rail_right),
            "the generic page title must not appear under Foundry"
        );
        assert!(
            ElementHandle::find_by_accessible_label(&ui, "Foundry category: Warframes")
                .next()
                .is_some()
        );
        assert!(
            ElementHandle::find_by_accessible_label(&ui, "Search Foundry")
                .next()
                .is_some()
        );
        let card =
            ElementHandle::find_by_accessible_label(&ui, "Fixture frame, Chassis, Held 0 · need 1")
                .next()
                .unwrap();
        let p = card.absolute_position();
        let size = card.size();
        let search = ElementHandle::find_by_accessible_label(&ui, "Search Foundry")
            .next()
            .unwrap();
        assert!(ElementHandle::find_by_accessible_label(&ui, "Digital Extremes recipes · Saved inventory · captured 1 hour ago · coverage may be partial").next().is_some());
        assert!(
            ElementHandle::find_by_accessible_label(
                &ui,
                "Saved inventory · captured 1 hour ago · coverage may be partial."
            )
            .next()
            .is_none()
        );
        let category = ElementHandle::find_by_accessible_label(&ui, "Foundry category: Warframes")
            .next()
            .unwrap();
        assert!(search.absolute_position().y < category.absolute_position().y);
        let view = ElementHandle::find_by_accessible_label(&ui, "View recipe")
            .next()
            .unwrap();
        let vp = view.absolute_position();
        eprintln!(
            "{width}x{height}@{scale}: search y={}, category y={}, card y={} h={}, view y={} h={}",
            search.absolute_position().y,
            category.absolute_position().y,
            p.y,
            size.height,
            vp.y,
            view.size().height
        );
        assert!(vp.y >= p.y && vp.y + view.size().height <= height);
        assert!(
            size.width > 0.0
                && size.height > 0.0
                && p.x + size.width <= width
                && p.y + size.height <= height
        );
    }
    let card =
        ElementHandle::find_by_accessible_label(&ui, "Fixture frame, Chassis, Held 0 · need 1")
            .next()
            .unwrap();
    let p = card.absolute_position();
    let size = card.size();
    let position = slint::LogicalPosition::new(p.x + size.width / 2.0, p.y + size.height / 2.0);
    for event in [
        WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        },
        WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        },
    ] {
        window.dispatch_event(event);
    }
    assert_eq!(opened.borrow().as_str(), "/Lotus/Frame/Fixture");
    window.set_size(slint::PhysicalSize::new(900, 560));
    window.dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(900.0, 560.0),
    });
    let first_card = ui.get_craft_cards().row_data(0).unwrap();
    ui.set_craft_cards(ModelRc::new(VecModel::from(vec![first_card; 24])));
    window.take_snapshot().unwrap();
    let card =
        ElementHandle::find_by_accessible_label(&ui, "Fixture frame, Chassis, Held 0 · need 1")
            .next()
            .unwrap();
    let original_y = card.absolute_position().y;
    let thumb = ElementHandle::find_by_element_id(&ui, "VerticalScrollBar::thumb")
        .next()
        .expect("overflow shows a Foundry scrollbar");
    let thumb_position = thumb.absolute_position();
    let thumb_size = thumb.size();
    let start = slint::LogicalPosition::new(
        thumb_position.x + thumb_size.width / 2.0,
        thumb_position.y + thumb_size.height / 2.0,
    );
    let end = slint::LogicalPosition::new(start.x, start.y + 70.0);
    window.dispatch_event(WindowEvent::PointerPressed {
        position: start,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerMoved { position: end });
    window.dispatch_event(WindowEvent::PointerReleased {
        position: end,
        button: PointerEventButton::Left,
    });
    window.take_snapshot().unwrap();
    assert!(
        card.absolute_position().y < original_y,
        "drag scrolls Foundry"
    );
    ui.set_collection_scroll_revision(ui.get_collection_scroll_revision() + 1);
    window.take_snapshot().unwrap();
    assert_eq!(card.absolute_position().y, original_y);
    let geometry = Rc::new(RefCell::new((0.0, 0.0)));
    let geometry_out = geometry.clone();
    ui.on_craft_tree_geometry(move |height, offset| *geometry_out.borrow_mut() = (height, offset));
    ui.set_craft_tree_open(true);
    ui.set_craft_tree_title("Fixture frame".into());
    ui.set_craft_tree(ModelRc::new(VecModel::from(vec![
        ui::CraftTreeLine {
            id: "r0/i0".into(),
            name: "Chassis".into(),
            status: "Missing 1".into(),
            blueprint_status: "Blueprint held 1".into(),
            availability: 2,
            depth: 1,
            expandable: true,
            expanded: true,
            heading: false,
            last_disclosure: 1,
            ..Default::default()
        },
        ui::CraftTreeLine {
            name: "Built component".into(),
            status: "Have 1 / 1".into(),
            blueprint_status: "Blueprint held 1".into(),
            availability: 1,
            ..Default::default()
        },
    ])));
    let image = window.take_snapshot().unwrap();
    let dialog = ElementHandle::find_by_accessible_label(&ui, "Recipe for Fixture frame")
        .next()
        .unwrap();
    let origin = dialog.absolute_position();
    let inside = slint::LogicalPosition::new(origin.x + 5.0, origin.y + 5.0);
    for position in [inside, slint::LogicalPosition::new(10.0, 10.0)] {
        window.dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        window.dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
        if position == inside {
            assert_eq!(closed.get(), 0, "minimum-size interior is protected");
        }
    }
    assert_eq!(closed.get(), 1, "minimum-size backdrop dismisses");
    closed.set(0);
    assert_left_border(
        &ui,
        &image,
        "Collapse Chassis, Missing 1, Blueprint held 1",
        (115, 64, 63),
    );
    assert_left_border(
        &ui,
        &image,
        "Built component, Have 1 / 1, Blueprint held 1",
        (53, 105, 78),
    );
    let chassis = ui.get_craft_tree().row_data(0).unwrap();
    ui.set_craft_tree(ModelRc::new(VecModel::from(vec![chassis])));
    assert!(
        ElementHandle::find_by_accessible_label(
            &ui,
            "Counts are per recipe. Shared materials may be needed more than once."
        )
        .next()
        .is_some()
    );
    window.dispatch_event(WindowEvent::PointerScrolled {
        position: slint::LogicalPosition::new(875.0, 520.0),
        delta_x: 0.0,
        delta_y: -300.0,
    });
    window.take_snapshot().unwrap();
    assert_eq!(
        card.absolute_position().y,
        original_y,
        "wheel on modal backdrop must not scroll the grid"
    );
    let short_tree = ui.get_craft_tree();
    ui.set_craft_tree(ModelRc::new(VecModel::from(
        (0..20)
            .map(|i| ui::CraftTreeLine {
                id: format!("deep/{i}").into(),
                name: format!("Row {i}").into(),
                depth: i,
                expandable: i == 0 || i == 19,
                last_disclosure: 39,
                next_disclosure: if i == 0 { 39 } else { 0 },
                previous_disclosure: if i == 19 { 1 } else { 0 },
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    let press = |key: Key| {
        window.dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        window.dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    };
    window.take_snapshot().unwrap();
    let track = ElementHandle::find_by_element_id(&ui, "VerticalScrollBar::area")
        .find(|area| area.size().width == 16.0)
        .expect("recipe scroll target fills the reserved gutter");
    let p = track.absolute_position();
    let position = slint::LogicalPosition::new(p.x + 1.0, p.y + track.size().height / 2.0);
    window.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    window.take_snapshot().unwrap();
    assert!(
        geometry.borrow().1 > 0.0,
        "the gutter edge scrolls the open recipe"
    );
    assert_eq!(
        ElementHandle::find_by_accessible_label(&ui, "Close recipe")
            .next()
            .unwrap()
            .size()
            .height,
        40.0
    );
    press(Key::Backtab);
    window.take_snapshot().unwrap();
    let deep_toggle = ElementHandle::find_by_accessible_label(&ui, "Expand Row 19, ")
        .next()
        .expect("deep disclosure is visible");
    // Keep the handle as an accessibility client could, then scroll it out of view.
    press(Key::Tab);
    for _ in 0..4 {
        press(Key::PageUp);
    }
    window.take_snapshot().unwrap();
    assert_eq!(geometry.borrow().1, 0.0);
    assert!(deep_toggle.absolute_position().y >= 560.0);
    deep_toggle.invoke_accessible_default_action();
    let image = window.take_snapshot().unwrap();
    assert_eq!(toggled.borrow().as_str(), "deep/19");
    assert!(geometry.borrow().1 > 10.0 * 68.0);
    assert_left_border(&ui, &image, "Expand Row 19, ", (216, 176, 74));
    if let Some(dir) = std::env::var_os("VOIDVIEW_FOUNDRY_SCREENSHOTS") {
        let path = std::path::Path::new(&dir).join("foundry-keyboard-focus.png");
        harness::write_png(&image, &path);
    }
    ui.set_craft_tree_open(false);
    window.take_snapshot().unwrap();
    ui.set_craft_tree_open(true);
    window.take_snapshot().unwrap();
    press(Key::PageDown);
    window.take_snapshot().unwrap();
    assert!(geometry.borrow().1 > 0.0, "long recipe scrolls");
    press(Key::Backtab);
    let image = window.take_snapshot().unwrap();
    assert!(
        geometry.borrow().1 > 10.0 * 68.0,
        "deep disclosure scrolls into view"
    );
    assert_left_border(&ui, &image, "Expand Row 19, ", (216, 176, 74));
    toggled.borrow_mut().clear();
    window.dispatch_event(WindowEvent::KeyPressed { text: " ".into() });
    window.dispatch_event(WindowEvent::KeyReleased { text: " ".into() });
    assert_eq!(toggled.borrow().as_str(), "deep/19");
    ui.set_craft_tree(short_tree);
    window.take_snapshot().unwrap();
    assert_eq!(
        geometry.borrow().1,
        0.0,
        "collapsing clamps scroll to remaining rows"
    );
    ui.set_craft_tree_open(false);
    ui.set_craft_tree_open(true);
    window.take_snapshot().unwrap();
    assert_eq!(geometry.borrow().1, 0.0, "reopening starts at the top");
    let toggle = ElementHandle::find_by_accessible_label(
        &ui,
        "Collapse Chassis, Missing 1, Blueprint held 1",
    )
    .next()
    .unwrap();
    toggle.invoke_accessible_default_action();
    assert_eq!(toggled.borrow().as_str(), "r0/i0");
    press(Key::Tab);
    press(Key::Backtab);
    press(Key::Tab);
    press(Key::Return);
    assert_eq!(closed.get(), 1, "tab and shift-tab wrap within the popup");
    press(Key::Escape);
    assert_eq!(closed.get(), 2, "Escape closes the popup");
    ui.hide().unwrap();
}

#[test]
fn foundry_keeps_collection_query_and_uses_live_fixture_holdings() {
    use i_slint_backend_testing::mock_elapsed_time;
    use runtime::access::{AccessIntent, AccessMode, PersistedSetup, Preferences};
    use runtime::collection::{CollectionIntent, CraftCatalogRead, InventoryRead};
    use runtime::fake::FakeBackend;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use ui::shell::{Shell, ShellOptions};
    use warframe_acquisition::{CatalogIndex, CraftCatalog, InventoryJsonDecoder};

    harness::set_headless_platform(false);
    let catalog = Arc::new(CatalogIndex::from_wfcd_json(br#"[
        {"uniqueName":"/Lotus/Powersuits/Test/Frame","name":"Fixture frame","type":"Warframe","category":"Warframes","masterable":true,
         "components":[{"uniqueName":"/Lotus/Parts/FixtureChassis","name":"Fixture Chassis","imageName":"FixtureChassis.png"}]},
        {"uniqueName":"/Lotus/Types/Sentinels/SentinelPowersuits/CarrierPowerSuit","name":"Carrier","type":"Sentinel","category":"Sentinels","masterable":true},
        {"uniqueName":"/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/MoaPetHeadLambeo","name":"Lambeo Moa","type":"Pets","category":"Pets"},
        {"uniqueName":"/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardInfestedB/HoverboardInfestedBDeck","name":"Feverspine","type":"K-Drive Component","category":"Misc"},
        {"uniqueName":"/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Chassis/SentAmpSet1ChassisPartA","name":"Pencha Scaffold","type":"Amp","category":"Misc"},
        {"uniqueName":"/Lotus/Types/Game/KubrowPet/EggHatcher","name":"Incubator Power Core","type":"Pet Resource","category":"Misc"},
        {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Fixture","name":"Fixture rifle","type":"Rifle","category":"Primary","masterable":true,
         "components":[{"uniqueName":"/Lotus/Items/TestResource","name":"Test Resource","imageName":"TestResource.png"}]}
    ]"#).unwrap());
    let recipes = Arc::new(CraftCatalog::from_export(br#"{"ExportRecipes":[
        {"uniqueName":"/Lotus/Recipes/FrameBlueprint","resultType":"/Lotus/Powersuits/Test/Frame","num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[{"ItemType":"/Lotus/Items/TestResource","ItemCount":5,"ProductCategory":"MiscItems"},{"ItemType":"/Lotus/Parts/FixtureChassis","ItemCount":1,"ProductCategory":"MiscItems"}]},
        {"uniqueName":"/Lotus/Recipes/FixtureChassisBlueprint","resultType":"/Lotus/Parts/FixtureChassis","num":1,"consumeOnUse":true,"buildPrice":50,"buildTime":30,"ingredients":[{"ItemType":"/Lotus/Items/TestResource","ItemCount":2,"ProductCategory":"MiscItems"}]},
        {"uniqueName":"/Lotus/Recipes/CarrierBlueprint","resultType":"/Lotus/Types/Sentinels/SentinelPowersuits/CarrierPowerSuit","num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[{"ItemType":"/Lotus/Types/Game/KubrowPet/EggHatcher","ItemCount":1,"ProductCategory":"MiscItems"}]},
        {"uniqueName":"/Lotus/Recipes/LambeoBlueprint","resultType":"/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/MoaPetHeadLambeo","num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[{"ItemType":"/Lotus/Items/TestResource","ItemCount":4,"ProductCategory":"MiscItems"}]},
        {"uniqueName":"/Lotus/Recipes/FeverspineBlueprint","resultType":"/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardInfestedB/HoverboardInfestedBDeck","num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[{"ItemType":"/Lotus/Items/TestResource","ItemCount":4,"ProductCategory":"MiscItems"}]},
        {"uniqueName":"/Lotus/Recipes/PenchaBlueprint","resultType":"/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Chassis/SentAmpSet1ChassisPartA","num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[{"ItemType":"/Lotus/Items/TestResource","ItemCount":4,"ProductCategory":"MiscItems"}]},
        {"uniqueName":"/Lotus/Recipes/CoreBlueprint","resultType":"/Lotus/Types/Game/KubrowPet/EggHatcher","num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[{"ItemType":"/Lotus/Items/TestResource","ItemCount":5,"ProductCategory":"MiscItems"}]},
        {"uniqueName":"/Lotus/Recipes/RifleBlueprint","resultType":"/Lotus/Weapons/Tenno/Rifle/Fixture","num":1,"consumeOnUse":true,"buildPrice":200,"buildTime":120,"ingredients":[{"ItemType":"/Lotus/Items/TestResource","ItemCount":2,"ProductCategory":"MiscItems"}]}
    ]}"#).unwrap());
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_clock(100)
            .with_cached_catalog(catalog, 100)
            .with_cached_recipes(CraftCatalogRead {
                index: recipes,
                fetched_unix: 100,
                modified_unix: None,
                manifest: "ExportRecipes_en.json!fixture".into(),
            }),
    );
    let (snapshot, facts) = InventoryJsonDecoder::default().decode_with_facts(br#"{
        "LastInventorySync":1,"Suits":[],"MiscItems":[{"ItemType":"/Lotus/Items/TestResource","ItemCount":3}],
        "Recipes":[{"ItemType":"/Lotus/Recipes/FrameBlueprint","ItemCount":1},{"ItemType":"/Lotus/Recipes/FixtureChassisBlueprint","ItemCount":1},{"ItemType":"/Lotus/Recipes/UnrelatedBlueprint","ItemCount":"invalid"}],"PendingRecipes":[],"XPInfo":[]
    }"#).unwrap();
    fake.set_game_read(InventoryRead {
        rows: snapshot
            .entries()
            .iter()
            .map(runtime::collection::CollectionRow::from)
            .collect(),
        facts: Some(facts),
        ..Default::default()
    });
    let runtime = runtime::Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
    let ui = shell.window();
    ui.show().unwrap();
    ui.window().set_size(slint::PhysicalSize::new(1600, 900));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(1600.0, 900.0),
    });
    let until = |f: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !f() {
            shell.pump();
            mock_elapsed_time(Duration::from_millis(30));
            ui.window().take_snapshot().unwrap();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    runtime.dispatch(CollectionIntent::RefreshInventory);
    until(&|| shell.slices().collection.mastery_helper_holdings.is_some());
    ui.invoke_collection_search("fixture".into());
    until(&|| shell.slices().collection.query.search == "fixture");
    ui.set_page(Page::Foundry.index() as i32);
    ui.invoke_collection_search("fixture".into());
    until(&|| ui.get_craft_cards().row_count() == 2);
    ui.window().set_size(slint::PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(900.0, 560.0),
    });
    ui.window().take_snapshot().unwrap();
    for label in [
        "Foundry category: All",
        "Foundry category: Companions",
        "Foundry category: Vehicles",
        "Foundry ownership: Owned or mastered",
    ] {
        let element = ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap();
        assert!(
            element.absolute_position().x + element.size().width <= 900.0,
            "{label} is clipped"
        );
    }
    ui.window().set_size(slint::PhysicalSize::new(1600, 900));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(1600.0, 900.0),
    });
    ui.invoke_foundry_status_filter(1);
    assert_eq!(ui.get_craft_cards().row_count(), 0);
    ui.invoke_foundry_status_filter(0);
    until(&|| ui.get_craft_cards().row_count() == 2);
    ui.invoke_collection_category(1);
    until(&|| ui.get_craft_cards().row_count() == 1);
    assert!(
        ui.get_craft_cards()
            .row_data(0)
            .unwrap()
            .accessible_detail
            .contains("Fixture Chassis")
    );
    ui.invoke_collection_search("not found".into());
    until(&|| ui.get_craft_cards().row_count() == 0);
    assert_eq!(shell.slices().collection.query.search, "fixture");
    ui.invoke_collection_search("fixture".into());
    until(&|| ui.get_craft_cards().row_count() == 1);
    let card = ui.get_craft_cards().row_data(0).unwrap();
    let last = card
        .ingredients
        .iter()
        .filter(|row| !row.heading)
        .last()
        .unwrap();
    let last_label = format!(
        "{}, {}{}",
        last.name,
        last.status,
        if last.blueprint_status.is_empty() {
            String::new()
        } else {
            format!(", {}", last.blueprint_status)
        }
    );
    assert!(
        !card
            .compact_ingredients
            .iter()
            .any(|row| row.name == last.name)
    );
    for density in [0, 1, 2, 0] {
        ui.set_density_preference(density);
        ui.window().take_snapshot().unwrap();
        assert_eq!(
            ElementHandle::find_by_accessible_label(ui, &last_label)
                .next()
                .is_some(),
            density != 2
        );
        let card_label = format!("{}, {}", card.name, card.accessible_detail);
        let element = ElementHandle::find_by_accessible_label(ui, &card_label)
            .next()
            .unwrap();
        assert!(
            element.size().height
                >= if density == 2 {
                    card.compact_height - 8.0
                } else {
                    card.full_height - 8.0
                }
        );
    }
    let card_label = format!("{}, {}", card.name, card.accessible_detail);
    let card_element = ElementHandle::find_by_accessible_label(ui, &card_label)
        .next()
        .unwrap();
    let card_bottom = card_element.absolute_position().y + card_element.size().height;
    let mut previous_bottom = card_element.absolute_position().y;
    for row in card.ingredients.iter() {
        let label = format!(
            "{}, {}{}",
            row.name,
            row.status,
            if row.blueprint_status.is_empty() {
                String::new()
            } else {
                format!(", {}", row.blueprint_status)
            }
        );
        let element = ElementHandle::find_by_accessible_label(ui, &label)
            .next()
            .unwrap();
        let top = element.absolute_position().y;
        let bottom = top + element.size().height;
        assert!(
            top >= previous_bottom && bottom <= card_bottom,
            "ingredient {label}: {top}..{bottom}, previous {previous_bottom}, card bottom {card_bottom}"
        );
        previous_bottom = bottom;
    }
    let chassis_card = card
        .ingredients
        .iter()
        .find(|row| row.name == "Fixture Chassis")
        .unwrap();
    assert_eq!(
        chassis_card.availability, 2,
        "a blueprint is not a built component"
    );
    assert_eq!(chassis_card.blueprint_status, "Blueprint held 1");
    assert!(card.accessible_detail.contains("Blueprint held 1"));
    assert!(card.accessible_detail.contains("Have 1 / 1"));
    let label = format!("{}, {}", card.name, card.accessible_detail);
    let element = ElementHandle::find_by_accessible_label(ui, &label)
        .next()
        .unwrap();
    let origin = element.absolute_position();
    let size = element.size();
    let position = slint::LogicalPosition::new(origin.x + size.width / 2.0, origin.y + 12.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    assert!(ui.get_craft_tree_open());
    ui.window().take_snapshot().unwrap();
    let dialog = ElementHandle::find_by_accessible_label(ui, "Recipe for Fixture frame")
        .next()
        .unwrap();
    let dialog_origin = dialog.absolute_position();
    let inside = slint::LogicalPosition::new(dialog_origin.x + 5.0, dialog_origin.y + 5.0);
    for event in [
        WindowEvent::PointerPressed {
            position: inside,
            button: PointerEventButton::Left,
        },
        WindowEvent::PointerReleased {
            position: inside,
            button: PointerEventButton::Left,
        },
    ] {
        ui.window().dispatch_event(event);
    }
    assert!(
        ui.get_craft_tree_open(),
        "empty dialog interior does not dismiss"
    );
    let text = ElementHandle::find_by_accessible_label(
        ui,
        "Counts are per recipe. Shared materials may be needed more than once.",
    )
    .next()
    .unwrap();
    let text_origin = text.absolute_position();
    let inside_text = slint::LogicalPosition::new(text_origin.x + 5.0, text_origin.y + 5.0);
    for event in [
        WindowEvent::PointerPressed {
            position: inside_text,
            button: PointerEventButton::Left,
        },
        WindowEvent::PointerReleased {
            position: inside_text,
            button: PointerEventButton::Left,
        },
    ] {
        ui.window().dispatch_event(event);
    }
    assert!(ui.get_craft_tree_open(), "dialog text does not dismiss");

    let behind_card = slint::LogicalPosition::new(origin.x + 10.0, origin.y + 12.0);
    let dialog_size = dialog.size();
    assert!(
        behind_card.x < dialog_origin.x
            || behind_card.x >= dialog_origin.x + dialog_size.width
            || behind_card.y < dialog_origin.y
            || behind_card.y >= dialog_origin.y + dialog_size.height,
        "test click must hit card through backdrop, not dialog"
    );
    for event in [
        WindowEvent::PointerPressed {
            position: behind_card,
            button: PointerEventButton::Right,
        },
        WindowEvent::PointerReleased {
            position: behind_card,
            button: PointerEventButton::Right,
        },
    ] {
        ui.window().dispatch_event(event);
    }
    assert!(
        ui.get_craft_tree_open(),
        "secondary click leaves recipe open"
    );
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: behind_card,
        button: PointerEventButton::Left,
    });
    assert!(
        ui.get_craft_tree_open(),
        "dismiss on release, after consuming the press"
    );
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: behind_card,
        button: PointerEventButton::Left,
    });
    assert!(
        !ui.get_craft_tree_open(),
        "backdrop dismisses without reopening the card behind it"
    );
    assert_eq!(ui.get_page(), Page::Foundry.index() as i32);
    let press = |key: Key| {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    };
    press(Key::Return);
    assert!(
        ui.get_craft_tree_open(),
        "outside click restores focus to the opener"
    );
    let rail = ElementHandle::find_by_accessible_label(ui, "Settings")
        .find(|element| element.accessible_role() == Some(AccessibleRole::Tab))
        .unwrap();
    let origin = rail.absolute_position();
    let size = rail.size();
    let position =
        slint::LogicalPosition::new(origin.x + size.width / 2.0, origin.y + size.height / 2.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    assert_eq!(
        ui.get_page(),
        Page::Foundry.index() as i32,
        "popup blocks background actions"
    );
    assert!(
        !ui.get_craft_tree_open(),
        "click on navigation dismisses without navigating"
    );
    press(Key::Return);
    assert!(ui.get_craft_tree_open());
    let page = ui.get_collection_page_label();
    let y = element.absolute_position().y;
    press(Key::Escape);
    assert!(!ui.get_craft_tree_open(), "Escape closes through the shell");
    ui.window().take_snapshot().unwrap();
    assert_eq!(ui.get_collection_page_label(), page);
    assert_eq!(element.absolute_position().y, y);

    press(Key::Return);
    assert!(ui.get_craft_tree_open(), "focus returns to the opener");

    assert!(
        ui.get_craft_tree()
            .iter()
            .any(|line| line.status.contains("Missing 2"))
    );
    let chassis = ui
        .get_craft_tree()
        .iter()
        .find(|line| line.name.contains("Fixture Chassis"))
        .expect("Warframe component in tree");
    assert!(chassis.image_url.ends_with("/FixtureChassis.png"));
    assert_eq!(chassis.blueprint_status, "Blueprint held 1");
    assert!(
        ui.get_craft_tree()
            .iter()
            .any(|line| { line.name.contains("Blueprint") && line.status == "Have 1 / 1" })
    );
    assert_eq!(chassis.availability, 2);
    assert!(
        chassis.expandable && !chassis.expanded,
        "component starts collapsed"
    );
    let component_count = ui.get_craft_tree().row_count();
    let lines = ui.get_craft_tree();
    let target = lines.iter().position(|line| line.id == chassis.id).unwrap() as i32 * 2 + 1;
    let mut selection = 0;
    for _ in 0..=lines.row_count() * 2 {
        press(Key::Tab);
        selection = if selection == 0 {
            1
        } else {
            let line = lines.row_data(((selection - 1) / 2) as usize).unwrap();
            if selection % 2 == 1 {
                line.next_disclosure
            } else {
                line.wiki_next
            }
        };
        if selection == target {
            break;
        }
        assert_ne!(selection, 0, "component disclosure is reachable");
    }
    assert_eq!(selection, target, "component disclosure is reachable");
    press(Key::Return);
    assert!(
        ui.get_craft_tree().row_count() > component_count,
        "keyboard expands the component"
    );
    ui.window().take_snapshot().unwrap();
    let toggle = ElementHandle::find_by_accessible_label(
        ui,
        "Collapse Fixture Chassis, Built parts · Held 0 · need 1, Blueprint held 1",
    )
    .next()
    .expect("expanded component toggle");
    let origin = toggle.absolute_position();
    let size = toggle.size();
    let position = slint::LogicalPosition::new(origin.x + 12.0, origin.y + size.height / 2.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    assert_eq!(
        ui.get_craft_tree().row_count(),
        component_count,
        "mouse collapses the component"
    );
    assert!(
        ui.get_craft_tree_open(),
        "expanding a row keeps the dialog open"
    );
    press(Key::Return);
    let expanded_count = ui.get_craft_tree().row_count();
    assert!(
        expanded_count > component_count,
        "keyboard can re-expand it"
    );
    ui.invoke_craft_toggle("/r0".into());
    assert!(ui.get_craft_tree().row_count() < component_count);
    ui.invoke_craft_toggle("/r0".into());
    assert_eq!(
        ui.get_craft_tree().row_count(),
        expanded_count,
        "child state survives parent collapse"
    );
    press(Key::Escape);
    ui.invoke_craft_open(card.path.clone());
    let reopened = ui
        .get_craft_tree()
        .iter()
        .find(|line| line.name == "Fixture Chassis")
        .unwrap();
    assert!(!reopened.expanded, "reopening restores defaults");
    assert_eq!(ui.get_craft_tree().row_count(), component_count);
    ui.set_page(Page::Collection.index() as i32);
    until(&|| !ui.get_craft_tree_open());
    assert!(
        !ui.get_craft_tree_open(),
        "leaving Foundry closes the modal"
    );
    assert_eq!(ui.get_craft_tree().row_count(), 0);
    ui.set_page(Page::Foundry.index() as i32);
    until(&|| ui.get_craft_cards().row_count() == 1);
    assert!(
        !ui.get_craft_tree_open(),
        "returning cannot resurrect the old modal"
    );
    ui.invoke_craft_close();
    ui.invoke_collection_category(2);
    until(&|| {
        ui.get_craft_cards().row_count() == 1
            && ui.get_craft_cards().row_data(0).unwrap().name == "Fixture rifle"
    });
    let weapon = ui.get_craft_cards().row_data(0).unwrap();
    let blueprint = weapon
        .ingredients
        .iter()
        .find(|row| row.name.contains("Blueprint"))
        .unwrap();
    assert_eq!(blueprint.status, "Held 0 · need 1");
    assert_eq!(blueprint.availability, 2);
    ui.invoke_craft_open(weapon.path.clone());
    assert!(ui.get_craft_tree_open());
    assert!(
        ui.get_craft_tree()
            .iter()
            .any(|line| { line.name.contains("Blueprint") && line.status == "Held 0 · need 1" })
    );
    ui.invoke_craft_close();
    let material = weapon
        .ingredients
        .iter()
        .find(|row| row.name == "Test Resource")
        .unwrap();
    assert_eq!(material.availability, 1);
    assert!(material.status.contains("Have 3 / 2"));
    assert!(material.image_url.ends_with("/TestResource.png"));
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    until(&|| {
        shell.slices().collection.mastery_helper_holdings.is_none()
            && ui.get_craft_cards().row_data(0).is_some_and(|card| {
                card.ingredients
                    .iter()
                    .any(|row| row.name == "Test Resource" && row.availability == 0)
            })
    });
    let material = ui
        .get_craft_cards()
        .row_data(0)
        .unwrap()
        .ingredients
        .iter()
        .find(|row| row.name == "Test Resource")
        .unwrap();
    assert!(material.status.contains("unknown"));
    ui.invoke_collection_category(1);
    until(&|| {
        ui.get_craft_cards().row_data(0).is_some_and(|card| {
            card.name == "Fixture frame"
                && card.ingredients.iter().any(|row| {
                    row.name == "Fixture Chassis"
                        && row.blueprint_status.is_empty()
                        && row.availability == 0
                })
        })
    });
    ui.set_page(Page::Collection.index() as i32);
    until(&|| ui.get_collection_search_text() == "fixture");
    assert_eq!(shell.slices().collection.query.search, "fixture");

    ui.set_page(Page::Foundry.index() as i32);
    ui.invoke_collection_search("".into());
    ui.window().take_snapshot().unwrap();
    ElementHandle::find_by_accessible_label(ui, "Foundry category: Companions")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    until(&|| ui.get_craft_cards().row_count() == 3);
    for (card, (name, ingredient)) in ui.get_craft_cards().iter().zip([
        ("Carrier", "Incubator Power Core"),
        ("Incubator Power Core", "Test Resource"),
        ("Lambeo Moa", "Test Resource"),
    ]) {
        assert_eq!(card.name, name);
        assert!(card.has_recipe, "{name} has a projected recipe");
        assert!(card.ingredients.iter().any(|row| row.name == ingredient));
        ui.invoke_craft_open(card.path);
        assert!(ui.get_craft_tree_open(), "{name} can open its recipe");
        assert!(
            ui.get_craft_tree()
                .iter()
                .any(|line| line.name == ingredient)
        );
        ui.invoke_craft_close();
    }
    for (label, index, name) in [
        ("Foundry category: Vehicles", 12, "Feverspine"),
        ("Foundry category: Other weapons", 6, "Pencha Scaffold"),
    ] {
        ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap()
            .invoke_accessible_default_action();
        until(&|| {
            ui.get_collection_category_index() == index
                && ui.get_craft_cards().iter().any(|card| card.name == name)
        });
        let card = ui
            .get_craft_cards()
            .iter()
            .find(|card| card.name == name)
            .unwrap();
        assert!(
            card.ingredients
                .iter()
                .any(|row| row.name == "Test Resource")
        );
        ui.invoke_craft_open(card.path);
        assert!(ui.get_craft_tree_open());
        assert!(
            ui.get_craft_tree()
                .iter()
                .any(|line| line.name == "Test Resource")
        );
        ui.invoke_craft_close();
    }
    ui.hide().unwrap();
    runtime.shutdown();
}

#[test]
fn wiki_action_works_with_keyboard_and_accessibility() {
    let backend = TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    });
    let opened = backend.open_url.clone();
    slint::platform::set_platform(Box::new(backend)).unwrap();
    let ui = ui::MainWindow::new().unwrap();
    ui.set_pages(ModelRc::new(VecModel::from(pages(
        &runtime::Slices::default(),
        &ViewContext::default(),
    ))));
    ui.set_page(Page::Foundry.index() as i32);
    ui.set_craft_tree_title("Fixture".into());
    ui.set_craft_tree(ModelRc::new(VecModel::from(vec![ui::CraftTreeLine {
        name: "Cryotic".into(),
        status: "Missing 1".into(),
        availability: 2,
        expandable: true,
        last_disclosure: 2,
        next_disclosure: 2,
        wiki_previous: 1,
        wiki_url: "https://wiki.warframe.com/w/Cryotic".into(),
        ..Default::default()
    }])));
    ui.set_craft_tree_open(true);
    let window = ui.window();
    window.set_size(slint::PhysicalSize::new(900, 560));
    window.take_snapshot().unwrap();
    let action = ElementHandle::find_by_accessible_label(&ui, "Open Cryotic in Wiki")
        .next()
        .unwrap();
    for scale in [1.0, 1.6] {
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        window.set_size(slint::PhysicalSize::new(
            (900.0 * scale) as u32,
            (560.0 * scale) as u32,
        ));
        window.dispatch_event(WindowEvent::Resized {
            size: slint::LogicalSize::new(900.0, 560.0),
        });
        window.take_snapshot().unwrap();
        let dialog = ElementHandle::find_by_accessible_label(&ui, "Recipe for Fixture")
            .next()
            .unwrap();
        assert_eq!(action.size(), slint::LogicalSize::new(40.0, 40.0));
        assert!(
            action.absolute_position().x + action.size().width
                <= dialog.absolute_position().x + dialog.size().width
        );
        assert!(
            action.absolute_position().y + action.size().height
                <= dialog.absolute_position().y + dialog.size().height
        );
    }
    action.invoke_accessible_default_action();
    assert_eq!(
        opened.borrow().as_ref().unwrap().as_str(),
        "https://wiki.warframe.com/w/Cryotic"
    );
    *opened.borrow_mut() = None;
    for key in [Key::Tab, Key::Tab, Key::Return] {
        window.dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        window.dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    }
    assert_eq!(
        opened.borrow().as_ref().unwrap().as_str(),
        "https://wiki.warframe.com/w/Cryotic"
    );
    *opened.borrow_mut() = None;
    let toggles = Rc::new(std::cell::Cell::new(0));
    let toggles_out = toggles.clone();
    ui.on_craft_toggle(move |_| toggles_out.set(toggles_out.get() + 1));
    let origin = action.absolute_position();
    let size = action.size();
    let position =
        slint::LogicalPosition::new(origin.x + size.width / 2.0, origin.y + size.height / 2.0);
    window.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    assert_eq!(
        opened.borrow().as_ref().unwrap().as_str(),
        "https://wiki.warframe.com/w/Cryotic"
    );
    assert_eq!(toggles.get(), 0);
}
