//! Owned relic routes in the Foundry: badges, disclosure, navigation and withdrawal.
//! Headless: a fake backend, the testing platform and fixture data only.
use crate::harness;
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use runtime::{
    Runtime,
    access::{AccessIntent, AccessMode, PersistedSetup, Preferences},
    collection::{CollectionRow, CraftCatalogRead, InventoryRead},
    fake::FakeBackend,
};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, Model, PhysicalSize};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use ui::shell::{Shell, ShellOptions};
use ui::view::Page;
use warframe_acquisition::{CatalogIndex, CraftCatalog, InventoryJsonDecoder, RelicRewardIndex};

const FRAME: &str = "/Lotus/Powersuits/Fixture/TestPrime";
const CHASSIS: &str = "/Lotus/Types/Recipes/FixturePrimeChassisComponent";
const CHASSIS_LABEL: &str = "Relics for Fixture Prime Chassis; 4 owned relics";
const BLUEPRINT_LABEL: &str = "Relics for Fixture Prime Blueprint; 0 owned relics";
const INTACT_ROW: &str = "Open Lith A1 Intact, 3 owned in Relics Browse";

struct Rig {
    runtime: Runtime,
    shell: Shell,
    fake: Arc<FakeBackend>,
    catalog: Arc<CatalogIndex>,
    read: InventoryRead,
}

impl Rig {
    fn ui(&self) -> &ui::MainWindow {
        self.shell.window()
    }

    fn settle(&self) {
        self.shell.pump();
        mock_elapsed_time(Duration::from_millis(30));
        self.ui().window().take_snapshot().unwrap();
    }

    fn until(&self, predicate: &dyn Fn() -> bool) {
        let start = Instant::now();
        while !predicate() {
            self.settle();
            assert!(start.elapsed() < Duration::from_secs(10), "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
        self.settle();
    }

    fn label(&self, label: &str) -> Option<ElementHandle> {
        ElementHandle::find_by_accessible_label(self.ui(), label).next()
    }

    fn click(&self, label: &str) {
        self.settle();
        harness::click_at(
            self.ui(),
            harness::center(&harness::element(self.ui(), label)),
            true,
        );
        self.settle();
    }

    fn key(&self, key: impl Into<slint::SharedString>) {
        harness::press(self.ui(), key);
        self.settle();
    }

    fn resize(&self, width: f32, height: f32, scale: f32) {
        let window = self.ui().window();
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
        self.settle();
    }

    fn go(&self, page: Page) {
        self.ui().set_page(page.index() as i32);
        self.ui().invoke_page_changed(page.index() as i32);
        self.settle();
    }

    fn shot(&self, name: &str) {
        if let Some(dir) = std::env::var_os("VOIDVIEW_FOUNDRY_RELIC_SCREENSHOTS") {
            let image = self.ui().window().take_snapshot().unwrap();
            harness::write_png(&image, &std::path::Path::new(&dir).join(name));
        }
    }

    fn tree(&self) -> Vec<ui::CraftTreeLine> {
        self.ui().get_craft_tree().iter().collect()
    }

    fn relic_rows(&self) -> usize {
        self.tree().iter().filter(|line| line.kind == 1).count()
    }
}

fn rig() -> Rig {
    harness::set_headless_platform(false);
    let mut items: Vec<serde_json::Value> = serde_json::from_slice(
        br#"[
      {"uniqueName":"/Lotus/Powersuits/Fixture/TestPrime","name":"Fixture Prime","type":"Warframe","category":"Warframes","masterable":true,"components":[
        {"uniqueName":"/Lotus/Types/Recipes/FixturePrimeBlueprint","name":"Blueprint","tradable":true,"ducats":45},
        {"uniqueName":"/Lotus/Types/Recipes/FixturePrimeChassisComponent","name":"Chassis","tradable":true,"ducats":15}]},
      {"uniqueName":"/Lotus/Powersuits/Fixture/Plain","name":"Plain Frame","type":"Warframe","category":"Warframes","masterable":true},
      {"uniqueName":"/Lotus/Types/Items/MiscItems/Neurodes","name":"Neurodes","type":"Resource","category":"Resources"},
      {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","type":"Relic","category":"Relics","rewards":[
        {"chance":100,"item":{"name":"Fixture Prime Chassis Blueprint"}}]}
    ]"#,
    )
    .unwrap();
    // Many material rows, so the recipe overflows a 900x560 window and has a scroll offset.
    for i in 0..12 {
        items.push(serde_json::json!({
            "uniqueName": format!("/Lotus/Types/Items/MiscItems/Material{i:02}"),
            "name": format!("Material {i:02}"), "type":"Resource", "category":"Resources"
        }));
    }
    let catalog =
        Arc::new(CatalogIndex::from_wfcd_json(&serde_json::to_vec(&items).unwrap()).unwrap());
    let materials: String = (0..12)
        .map(|i| {
            format!(
                r#",{{"ItemType":"/Lotus/Types/Items/MiscItems/Material{i:02}","ItemCount":5}}"#
            )
        })
        .collect();
    let inventory = format!(
        r#"{{
      "LastInventorySync":1,"Suits":[],"LongGuns":[],"Melee":[],
      "MiscItems":[{{"ItemType":"/Lotus/Types/Game/Projections/A1Bronze","ItemCount":3}},
                   {{"ItemType":"/Lotus/Types/Game/Projections/A1Gold","ItemCount":1}}{materials}],
      "Recipes":[],"XPInfo":[]
    }}"#
    );
    let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&catalog)
        .decode_with_facts(inventory.as_bytes())
        .unwrap();
    let relics = RelicRewardIndex::from_wfcd_json(
        br#"[
      {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","imageName":"Lith.png","rewards":[
        {"chance":100,"item":{"name":"Fixture Prime Chassis Blueprint"}}]},
      {"uniqueName":"/Lotus/Types/Game/Projections/A1Gold","name":"Lith A1 Radiant","rewards":[
        {"chance":100,"item":{"name":"Fixture Prime Chassis Blueprint"}}]},
      {"uniqueName":"/Lotus/Types/Game/Projections/B1Bronze","name":"Lith B1 Intact","rewards":[
        {"chance":100,"item":{"name":"Fixture Prime Blueprint"}}]}
    ]"#,
    )
    .unwrap();
    let mut ingredients = String::new();
    for i in 0..12 {
        ingredients.push_str(&format!(
            r#"{{"ItemType":"/Lotus/Types/Items/MiscItems/Material{i:02}","ItemCount":1}},"#
        ));
    }
    let recipes = CraftCatalog::from_export(
        format!(
            r#"{{"ExportRecipes":[
      {{"uniqueName":"/Lotus/Types/Recipes/FixturePrimeBlueprint","resultType":"/Lotus/Powersuits/Fixture/TestPrime","num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,
        "ingredients":[{ingredients}{{"ItemType":"/Lotus/Types/Recipes/FixturePrimeChassisComponent","ItemCount":1}}]}},
      {{"uniqueName":"/Lotus/Types/Recipes/FixturePrimeChassisBlueprint","resultType":"/Lotus/Types/Recipes/FixturePrimeChassisComponent","num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,
        "ingredients":[{{"ItemType":"/Lotus/Types/Items/MiscItems/Neurodes","ItemCount":1}}]}},
      {{"uniqueName":"/Lotus/Types/Recipes/PlainBlueprint","resultType":"/Lotus/Powersuits/Fixture/Plain","num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,
        "ingredients":[{{"ItemType":"/Lotus/Types/Items/MiscItems/Neurodes","ItemCount":2}}]}}
    ]}}"#
        )
        .as_bytes(),
    )
    .unwrap();
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_catalog(Arc::clone(&catalog))
            .with_cached_relic_catalog(relics, 10)
            .with_cached_recipes(CraftCatalogRead {
                index: Arc::new(recipes),
                fetched_unix: 10,
                modified_unix: None,
                manifest: "fixture".into(),
            }),
    );
    let mut read: InventoryRead = runtime::collection::fake_session::inventory();
    read.rows = snapshot.entries().iter().map(CollectionRow::from).collect();
    read.facts = Some(facts);
    fake.set_game_read(read.clone());
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
    shell
        .window()
        .window()
        .set_size(PhysicalSize::new(900, 560));
    shell.window().show().unwrap();
    let rig = Rig {
        runtime,
        shell,
        fake,
        catalog,
        read,
    };
    rig.until(&|| {
        let slice = rig.shell.slices();
        slice.collection.ownership_verified && slice.collection.craft_catalog.is_some()
    });
    rig.ui().invoke_collection_refresh();
    rig.until(&|| rig.shell.slices().collection.relic_holdings.is_some());
    rig.go(Page::Foundry);
    rig.until(&|| rig.ui().get_craft_cards().row_count() == 2);
    rig
}

fn card(rig: &Rig, name: &str) -> ui::CraftCard {
    rig.ui()
        .get_craft_cards()
        .iter()
        .find(|card| card.name == name)
        .unwrap_or_else(|| panic!("{name} card"))
}

fn open_recipe(rig: &Rig) {
    rig.ui().invoke_craft_open(FRAME.into());
    rig.until(&|| rig.ui().get_craft_tree_open());
    assert_eq!(rig.ui().get_craft_tree_title(), "Fixture Prime");
}

/// Expand the chassis recipe, scroll the tree down and return the chassis badge's window y.
fn chassis_badge_y(rig: &Rig) -> f32 {
    rig.label(CHASSIS_LABEL)
        .expect("chassis badge")
        .absolute_position()
        .y
}

fn scroll_tree(rig: &Rig, delta: f32) {
    rig.ui()
        .window()
        .dispatch_event(WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(450.0, 300.0),
            delta_x: 0.0,
            delta_y: delta,
        });
    rig.settle();
}

#[test]
fn cards_show_owned_counts_only_on_droppable_parts_and_keep_their_geometry() {
    let rig = rig();
    let ui = rig.ui();
    let prime = card(&rig, "Fixture Prime");
    let badges = |ingredients: &slint::ModelRc<ui::CraftIngredient>| {
        ingredients
            .iter()
            .filter(|row| !row.route_badge.is_empty())
            .map(|row| {
                (
                    row.name.to_string(),
                    row.route_badge.to_string(),
                    row.route_accessible.to_string(),
                )
            })
            .collect::<Vec<_>>()
    };
    let expected = vec![
        (
            "Fixture Prime Blueprint".to_owned(),
            "×0".to_owned(),
            "0 owned relics".to_owned(),
        ),
        (
            "Fixture Prime Chassis".to_owned(),
            "×4".to_owned(),
            "4 owned relics".to_owned(),
        ),
    ];
    let mut full = badges(&prime.ingredients);
    full.sort();
    assert_eq!(full, expected);
    assert!(badges(&card(&rig, "Plain Frame").ingredients).is_empty());
    let (full_height, compact_height) = (prime.full_height, prime.compact_height);
    let labels: Vec<String> = prime
        .ingredients
        .iter()
        .filter(|row| !row.route_badge.is_empty())
        .map(|row| {
            format!(
                "{}, {}{}, {}",
                row.name,
                row.status,
                if row.blueprint_status.is_empty() {
                    String::new()
                } else {
                    format!(", {}", row.blueprint_status)
                },
                row.route_accessible
            )
        })
        .collect();
    assert_eq!(labels.len(), 2);
    let rows = |density: i32| -> Vec<(f32, f32)> {
        ui.set_density_preference(density);
        rig.settle();
        scroll_tree(&rig, 10_000.0);
        labels
            .iter()
            .map(|label| {
                let mut row = rig.label(label);
                for _ in 0..10 {
                    if row.is_some() {
                        break;
                    }
                    scroll_tree(&rig, -160.0);
                    row = rig.label(label);
                }
                let row = row.unwrap_or_else(|| panic!("{label} at density {density}"));
                (
                    row.size().height,
                    row.absolute_position().x + row.size().width,
                )
            })
            .collect()
    };
    for (scale, width, height) in [
        (1.0, 900.0, 560.0),
        (1.6, 900.0, 560.0),
        (1.0, 1600.0, 900.0),
    ] {
        rig.resize(width, height, scale);
        for density in [0, 1, 2] {
            let measured = rows(density);
            let want = if density == 2 { 48.0 } else { 68.0 };
            for (row_height, right) in measured {
                assert_eq!(row_height, want, "row height at density {density}");
                assert!(right <= width, "row stays inside the window");
            }
            let card = ElementHandle::find_by_accessible_label(
                ui,
                &format!(
                    "Fixture Prime, {}",
                    card(&rig, "Fixture Prime").accessible_detail
                ),
            )
            .next()
            .expect("card");
            assert!(card.absolute_position().x + card.size().width <= width);
            rig.shot(&format!(
                "cards-d{density}-{width:.0}x{height:.0}-{scale:.1}.png"
            ));
        }
    }
    let after = card(&rig, "Fixture Prime");
    assert_eq!(
        (after.full_height, after.compact_height),
        (full_height, compact_height)
    );
    // Withdrawing access leaves "?" and the same geometry.
    rig.runtime
        .dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    rig.until(&|| rig.shell.slices().collection.relic_holdings.is_none());
    let after = card(&rig, "Fixture Prime");
    assert_eq!(
        (after.full_height, after.compact_height),
        (full_height, compact_height)
    );
    let marks: Vec<_> = after
        .ingredients
        .iter()
        .map(|r| r.route_badge.to_string())
        .collect();
    assert!(marks.contains(&"?".to_owned()) && !marks.iter().any(|m| m.starts_with('×')));
    ui.hide().unwrap();
    rig.runtime.shutdown();
}

#[test]
fn recipe_badges_toggle_by_mouse_and_keyboard_and_a_relic_opens_in_browse_and_back() {
    let rig = rig();
    let ui = rig.ui();
    open_recipe(&rig);
    // Collapsed by default; only droppable parts carry a badge, and nested blueprints do not.
    let lines = rig.tree();
    let badged: Vec<_> = lines
        .iter()
        .filter(|l| !l.route_badge.is_empty())
        .map(|l| l.name.to_string())
        .collect();
    assert_eq!(badged, ["Fixture Prime Blueprint", "Fixture Prime Chassis"]);
    assert_eq!(rig.relic_rows(), 0);
    rig.shot("tree-collapsed-900x560-1.0.png");

    // Mouse: the chassis row is below the fold, so scroll, then toggle the badge.
    scroll_tree(&rig, -700.0);
    let y = chassis_badge_y(&rig);
    assert!(
        y > 0.0 && y < 560.0,
        "badge is reachable after scrolling: {y}"
    );
    rig.click(CHASSIS_LABEL);
    assert_eq!(rig.relic_rows(), 2);
    scroll_tree(&rig, -700.0);
    assert!(rig.label(INTACT_ROW).is_some());
    rig.click(CHASSIS_LABEL);
    assert_eq!(
        rig.relic_rows(),
        0,
        "a second activation collapses the list"
    );

    // Keyboard: Escape closes the recipe; reopen it, Tab from Close to the chassis action.
    rig.key(Key::Escape);
    assert!(!ui.get_craft_tree_open());
    open_recipe(&rig);
    scroll_tree(&rig, -700.0);
    let lines = rig.tree();
    let target = lines
        .iter()
        .position(|line| line.name == "Fixture Prime Chassis")
        .map(|row| -(row as i32) - 1)
        .unwrap();
    let mut code = 1;
    let mut tabs = 1;
    while code != target {
        let row = if code < 0 {
            (-code - 1) as usize
        } else {
            ((code - 1) / 2) as usize
        };
        code = match code {
            c if c < 0 => lines[row].action_next,
            c if c % 2 == 1 => lines[row].next_disclosure,
            _ => lines[row].wiki_next,
        };
        assert_ne!(code, 0, "the chassis action is reachable by Tab");
        tabs += 1;
    }
    for _ in 0..tabs {
        rig.key(Key::Tab);
    }
    rig.key(Key::Return);
    assert_eq!(
        rig.relic_rows(),
        2,
        "Return on the focused badge opens the list"
    );
    rig.key(Key::Return);
    assert_eq!(rig.relic_rows(), 0);
    rig.key(Key::Return);
    assert_eq!(rig.relic_rows(), 2);
    for (width, height, scale) in [
        (900.0, 560.0, 1.6),
        (1600.0, 900.0, 1.0),
        (900.0, 560.0, 1.0),
    ] {
        rig.resize(width, height, scale);
        scroll_tree(&rig, -700.0);
        let row = rig.label(INTACT_ROW).expect("relic row");
        let p = row.absolute_position();
        assert!(
            p.x >= 0.0
                && p.x + row.size().width <= width
                && p.y + row.size().height <= height + 1.0
        );
        rig.shot(&format!("tree-open-{width:.0}x{height:.0}-{scale:.1}.png"));
    }
    rig.resize(900.0, 560.0, 1.0);
    scroll_tree(&rig, -150.0);
    let before = chassis_badge_y(&rig);

    // Open the relic: Browse highlights it and offers the way back.
    rig.click(INTACT_ROW);
    assert_eq!(ui.get_page(), Page::Relics.index() as i32);
    assert!(
        ui.get_relic_browse_cards()
            .iter()
            .any(|card| card.highlighted)
    );
    assert!(rig.label("BACK TO FOUNDRY").is_some());
    assert!(rig.label("BACK TO HELPER").is_none());
    rig.click("BACK TO FOUNDRY");
    assert_eq!(ui.get_page(), Page::Foundry.index() as i32);
    assert!(ui.get_craft_tree_open());
    assert_eq!(ui.get_craft_tree_title(), "Fixture Prime");
    assert_eq!(rig.relic_rows(), 2, "the same disclosure is still expanded");
    assert!(rig.label(INTACT_ROW).is_some());
    let after = chassis_badge_y(&rig);
    assert!(
        (after - before).abs() < 1.0,
        "scroll restored: {before} vs {after}"
    );
    assert!(rig.label("BACK TO FOUNDRY").is_none());

    // Leaving through the rail forgets the detour, and Escape closes the recipe.
    rig.key(Key::Escape);
    assert!(!ui.get_craft_tree_open());
    ui.hide().unwrap();
    rig.runtime.shutdown();
}

#[test]
fn a_part_with_no_owned_relic_finds_its_reward_in_browse() {
    let rig = rig();
    let ui = rig.ui();
    open_recipe(&rig);
    rig.click(BLUEPRINT_LABEL);
    assert_eq!(rig.relic_rows(), 0);
    let tree = rig.tree();
    let find = tree.iter().find(|line| line.kind == 2).expect("find row");
    assert_eq!(find.name, "No owned relic drops this part");
    rig.click("Find Fixture Prime Blueprint in Relics Browse");
    assert_eq!(ui.get_page(), Page::Relics.index() as i32);
    rig.until(&|| !ui.get_relic_browse_search_pending());
    assert_eq!(ui.get_relic_browse_search_text(), "Fixture Prime Blueprint");
    assert_eq!(
        ui.get_relic_browse_owned(),
        0,
        "unowned relics stay visible"
    );
    rig.until(&|| {
        ui.get_relic_browse_cards()
            .iter()
            .any(|card| card.name == "Lith B1")
    });
    assert!(rig.label("BACK TO FOUNDRY").is_some());
    // Navigating away by the rail ends the detour and the recipe.
    rig.go(Page::Collection);
    assert!(rig.label("BACK TO FOUNDRY").is_none());
    rig.go(Page::Foundry);
    assert!(!ui.get_craft_tree_open());
    ui.hide().unwrap();
    rig.runtime.shutdown();
}

#[test]
fn helper_to_foundry_to_relic_returns_through_both_origins() {
    let rig = rig();
    let ui = rig.ui();
    rig.go(Page::Collection);
    rig.until(&|| {
        rig.shell
            .slices()
            .collection
            .mastery_helper_holdings
            .is_some()
    });
    rig.click("MASTERY HELPER");
    ui.invoke_mastery_helper_search("Fixture Prime".into());
    rig.settle();
    ui.invoke_mastery_helper_open_foundry(FRAME.into());
    rig.until(&|| ui.get_craft_tree_open());
    assert_eq!(ui.get_page(), Page::Foundry.index() as i32);
    assert!(ui.get_mastery_helper_return_available());
    scroll_tree(&rig, -700.0);
    rig.click(CHASSIS_LABEL);
    scroll_tree(&rig, -700.0);
    rig.click(INTACT_ROW);
    assert_eq!(ui.get_page(), Page::Relics.index() as i32);
    assert!(rig.label("BACK TO FOUNDRY").is_some());
    assert!(
        ui.get_mastery_helper_return_available(),
        "the Helper origin stays pending"
    );
    rig.click("BACK TO FOUNDRY");
    assert_eq!(ui.get_page(), Page::Foundry.index() as i32);
    assert!(ui.get_craft_tree_open());
    assert!(rig.label("Back to Mastery Helper").is_some());
    assert_eq!(rig.relic_rows(), 2);
    rig.click("Back to Mastery Helper");
    assert_eq!(ui.get_page(), Page::Collection.index() as i32);
    assert!(ui.get_mastery_helper_open());
    assert_eq!(ui.get_mastery_helper_search_text(), "Fixture Prime");
    assert!(!ui.get_mastery_helper_return_available());
    ui.hide().unwrap();
    rig.runtime.shutdown();
}

#[test]
fn counts_and_relic_rows_withdraw_on_downgrade() {
    let rig = rig();
    let ui = rig.ui();
    open_recipe(&rig);
    scroll_tree(&rig, -700.0);
    rig.click(CHASSIS_LABEL);
    assert_eq!(rig.relic_rows(), 2);
    rig.runtime
        .dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    rig.until(&|| rig.shell.slices().collection.relic_holdings.is_none());
    assert!(ui.get_craft_tree_open(), "the public recipe stays open");
    let lines = rig.tree();
    assert_eq!(
        rig.relic_rows(),
        0,
        "route lists withdraw on the next refresh"
    );
    let chassis = lines
        .iter()
        .find(|l| l.name == "Fixture Prime Chassis")
        .unwrap();
    assert_eq!(chassis.route_badge, "?");
    assert_eq!(
        chassis.route_accessible,
        "Relics for Fixture Prime Chassis; owned relic count unavailable"
    );
    assert!(lines.iter().all(|line| !line.route_badge.starts_with('×')));
    // The unavailable state can still be searched in Browse, but lists no relics.
    rig.click("Relics for Fixture Prime Chassis; owned relic count unavailable");
    assert_eq!(rig.relic_rows(), 0);
    assert!(
        rig.tree()
            .iter()
            .any(|line| line.kind == 2 && line.name == "Owned relics unavailable")
    );
    ui.hide().unwrap();
    rig.runtime.shutdown();
    let _ = (&rig.fake, &rig.catalog, &rig.read);
}
