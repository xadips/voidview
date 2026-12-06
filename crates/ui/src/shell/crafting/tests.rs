use super::*;
use crate::CraftTreeLine;
use runtime::collection::Category;
use runtime::collection::{ChecklistGroup, CollectionQuery, CraftCatalogRead};
use std::sync::Arc;
use warframe_acquisition::{CatalogIndex, CraftCatalog};

fn fixture_item(name: &str, required: u32, held: Option<u32>, complete: bool) -> CraftItem {
    CraftItem {
        path: name.to_owned(),
        name: name.to_owned(),
        required,
        held,
        held_complete: complete,
        pending: None,
        pending_complete: false,
    }
}

fn fixture_branch(name: &str, ingredients: Vec<runtime::crafting::CraftNode>) -> CraftBranch {
    CraftBranch {
        blueprint: fixture_item(&format!("{name} Blueprint"), 1, None, false),
        reusable: false,
        always_available: false,
        output: 1,
        credits: 25_000,
        duration_seconds: 259_200,
        ingredients,
        incomplete: false,
    }
}

fn fixture_node(name: &str, held: Option<u32>, complete: bool) -> runtime::crafting::CraftNode {
    runtime::crafting::CraftNode {
        item: fixture_item(name, 2, held, complete),
        blueprint_held: Some(1),
        blueprint_held_complete: false,
        recipes: vec![fixture_branch(&format!("{name} child"), Vec::new())],
        incomplete: false,
    }
}

#[test]
fn tree_keeps_direct_requirements_visible_and_tracks_each_expansion() {
    let mut unknown = fixture_node("Unknown", None, false);
    unknown
        .recipes
        .push(fixture_branch("Unknown alternative", Vec::new()));
    let tree = vec![
        fixture_branch(
            "First",
            vec![
                fixture_node("Exact", Some(2), true),
                fixture_node("Lower bound", Some(3), false),
                unknown,
                fixture_node("Partial", Some(1), false),
                fixture_node("Missing", Some(1), true),
            ],
        ),
        fixture_branch("Second", vec![fixture_node("Sibling", Some(0), true)]),
    ];
    let mut view = CraftView::default();
    view.open("frame");
    let render = |view: &CraftView| {
        let mut lines = Vec::new();
        append_branches(
            &mut lines,
            &tree,
            "",
            "",
            0,
            &TreeContext::plain(&view.toggled, None),
        );
        lines
    };
    let lines = render(&view);
    assert_eq!(
        lines.len(),
        10,
        "both options and all direct requirements are visible"
    );
    for (name, availability, status) in [
        ("Exact", 1, "Have 2 / 2"),
        ("Lower bound", 1, "Have at least 3 / 2"),
        ("Unknown", 0, "Held unknown · need 2"),
        ("Partial", 0, "Have at least 1 · need 2"),
        ("Missing", 2, "Missing 1 · have 1 / 2"),
    ] {
        let row = lines.iter().find(|line| line.name == name).unwrap();
        assert!(row.expandable && !row.expanded, "{name}");
        assert_eq!(row.availability, availability, "{name}");
        assert_eq!(row.status, format!("Built parts · {status}"), "{name}");
        assert_eq!(row.blueprint_status, "Blueprint held at least 1");
    }
    assert_eq!(lines[0].status, "Makes 1 · 25,000 credits · 3 days");
    view.toggle("/r0/i2");
    view.toggle("/r1/i0");
    let lines = render(&view);
    assert!(lines.iter().any(|line| line.id == "/r0/i2/r0"));
    assert!(lines.iter().any(|line| line.id == "/r0/i2/r1"));
    assert!(lines.iter().any(|line| line.id == "/r1/i0/r0"));
    assert!(
        !lines
            .iter()
            .find(|line| line.name == "Exact")
            .unwrap()
            .expanded
    );
    view.toggle("/r0/i2/r0");
    view.toggle("/r0/i2");
    view.toggle("/r0/i2");
    let lines = render(&view);
    assert!(
        !lines
            .iter()
            .find(|line| line.id == "/r0/i2/r0")
            .unwrap()
            .expanded,
        "child heading retains its own state when its parent is reopened"
    );
    assert!(
        lines
            .iter()
            .find(|line| line.id == "/r0/i2/r1")
            .unwrap()
            .expanded,
        "collapsing one recipe does not collapse its alternative"
    );
    assert!(
        lines
            .iter()
            .find(|line| line.id == "/r1/i0")
            .unwrap()
            .expanded
    );
    view.close();
    view.open("frame");
    assert!(
        !render(&view)
            .iter()
            .find(|line| line.name == "Unknown")
            .unwrap()
            .expanded,
        "reopening restores the default"
    );
}

#[test]
fn tree_uses_scrubbed_inventory_evidence_for_disclosure_and_labels() {
    use runtime::collection::{CollectionRow, MasteryHelperHoldings};
    use warframe_acquisition::InventoryJsonDecoder;

    let recipes = CraftCatalog::from_export(br#"{"ExportRecipes":[
        {"uniqueName":"/Lotus/Recipes/FrameBP","resultType":"/Lotus/Frame/Test","num":1,"consumeOnUse":true,"buildPrice":1000,"buildTime":3600,"ingredients":[
            {"ItemType":"/Lotus/Weapons/Exact","ItemCount":1,"ProductCategory":"Pistols"},
            {"ItemType":"/Lotus/Items/Observed","ItemCount":2,"ProductCategory":"MiscItems"},
            {"ItemType":"/Lotus/Items/Unknown","ItemCount":1,"ProductCategory":"MiscItems"},
            {"ItemType":"/Lotus/Weapons/Missing","ItemCount":1,"ProductCategory":"Pistols"}]},
        {"uniqueName":"/Lotus/Recipes/ExactBP","resultType":"/Lotus/Weapons/Exact","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]},
        {"uniqueName":"/Lotus/Recipes/ObservedBP","resultType":"/Lotus/Items/Observed","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]},
        {"uniqueName":"/Lotus/Recipes/UnknownBP","resultType":"/Lotus/Items/Unknown","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]},
        {"uniqueName":"/Lotus/Recipes/MissingBP","resultType":"/Lotus/Weapons/Missing","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]}
    ]}"#).unwrap();
    let (inventory, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(
            br#"{
        "LastInventorySync":1,
        "Pistols":[{"ItemType":"/Lotus/Weapons/Exact"}],
        "MiscItems":[{"ItemType":"/Lotus/Items/Observed","ItemCount":3},{"ItemType":null}],
        "Recipes":[
            {"ItemType":"/Lotus/Recipes/ExactBP","ItemCount":1},
            {"ItemType":"/Lotus/Recipes/ObservedBP","ItemCount":1},
            {"ItemType":"/Lotus/Recipes/UnknownBP","ItemCount":1},
            {"ItemType":"/Lotus/Recipes/MissingBP","ItemCount":1}
        ],"PendingRecipes":[]
    }"#,
        )
        .unwrap();
    let holdings = MasteryHelperHoldings {
        rows: inventory
            .entries()
            .iter()
            .map(CollectionRow::from)
            .collect::<Vec<_>>()
            .into(),
        facts: Arc::new(facts),
    };
    let projector = Projector::new(&recipes, None, Some(&holdings));
    let tree = projector.tree("/Lotus/Frame/Test");
    let mut lines = Vec::new();
    append_branches(
        &mut lines,
        &tree,
        "",
        "",
        0,
        &TreeContext::plain(&BTreeSet::new(), None),
    );
    link_controls(&mut lines);
    assert_eq!(lines[0].status, "Makes 1 · 1,000 credits · 1 hour");
    assert_eq!(lines[0].next_disclosure, 5, "skip the blueprint row");
    assert_eq!(lines[0].last_disclosure, 11);
    assert_eq!(lines[2].previous_disclosure, 1);
    assert_eq!(lines[5].next_disclosure, 0, "wrap to Close");
    let (cards, _) = build_cards(
        &[runtime::collection::CollectionRow {
            id: "/Lotus/Frame/Test".into(),
            category: Some(Category::Frame),
            ..Default::default()
        }],
        &projector,
        None,
        None,
    );
    for (name, status, availability) in [
        ("Exact", "Built parts · Have 1 / 1", 1),
        ("Observed", "Built parts · Have at least 3 / 2", 1),
        ("Unknown", "Built parts · Held unknown · need 1", 0),
        ("Missing", "Built parts · Held 0 · need 1", 2),
    ] {
        let row = lines.iter().find(|line| line.name == name).unwrap();
        assert_eq!(
            (row.status.as_str(), row.availability),
            (status, availability)
        );
        assert_eq!(row.blueprint_status, "Blueprint held 1");
        assert!(row.expandable && !row.expanded);

        if let Some(card) = cards[0].ingredients.iter().find(|row| row.name == name) {
            assert_eq!(
                (card.status.as_str(), card.availability),
                (status, availability)
            );
            assert_eq!(card.blueprint_status, row.blueprint_status);
        }
    }
    let shown: Vec<_> = cards[0]
        .compact_ingredients
        .iter()
        .map(|row| row.name.to_string())
        .collect();
    assert!(shown.contains(&"Missing".to_owned()));
    assert!(!shown.contains(&"Unknown".to_owned()));
    assert!(!shown.contains(&"Exact".to_owned()));
}

#[test]
fn summaries_count_each_alternative_and_keep_partial_shortages_unknown() {
    let mut first = fixture_branch(
        "First",
        vec![
            fixture_node("Ready lower bound", Some(2), false),
            fixture_node("Missing", Some(1), true),
            fixture_node("Unknown", Some(1), false),
        ],
    );
    assert_eq!(decision_summary(&first), "1 ready · 1 missing · 2 unknown");
    let all_saved = fixture_branch("Saved", vec![fixture_node("Saved zero", Some(0), false)]);
    assert_eq!(
        decision_summary(&all_saved),
        "0 ready · 1 missing · 1 unknown"
    );
    let mixed = fixture_branch(
        "Mixed",
        vec![
            fixture_node("Saved zero", Some(0), false),
            fixture_node("Confirmed", Some(0), true),
        ],
    );
    assert_eq!(decision_summary(&mixed), "0 ready · 2 missing · 1 unknown");
    first.incomplete = true;
    assert_eq!(
        decision_summary(&first),
        "1 ready · 1 missing · 2 unknown · additional requirements unknown"
    );
    let mut alternative = fixture_branch("Alternative", vec![fixture_node("Ready", Some(2), true)]);
    alternative.always_available = true;
    assert_eq!(
        decision_summary(&alternative),
        "2 ready · 0 missing · 0 unknown"
    );

    let recipes = CraftCatalog::from_export(br#"{"ExportRecipes":[
        {"uniqueName":"/Lotus/Recipes/A","resultType":"/Lotus/Frame/Test","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[{"ItemType":"/Lotus/Items/First","ItemCount":1,"ProductCategory":"MiscItems"}]},
        {"uniqueName":"/Lotus/Recipes/B","resultType":"/Lotus/Frame/Test","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[{"ItemType":"/Lotus/Items/Second","ItemCount":1,"ProductCategory":"MiscItems"}]}
    ]}"#).unwrap();
    let (snapshot, facts) = warframe_acquisition::InventoryJsonDecoder::default()
        .decode_with_facts(br#"{"LastInventorySync":1,"MiscItems":[{"ItemType":"/Lotus/Items/First","ItemCount":1}],"Recipes":[{"ItemType":"/Lotus/Recipes/A","ItemCount":1}],"PendingRecipes":[]}"#)
        .unwrap();
    let holdings = runtime::collection::MasteryHelperHoldings {
        rows: snapshot
            .entries()
            .iter()
            .map(runtime::collection::CollectionRow::from)
            .collect::<Vec<_>>()
            .into(),
        facts: Arc::new(facts),
    };
    let projector = Projector::new(&recipes, None, Some(&holdings));
    let (cards, _) = build_cards(
        &[runtime::collection::CollectionRow {
            id: "/Lotus/Frame/Test".into(),
            category: Some(Category::Frame),
            ..Default::default()
        }],
        &projector,
        None,
        None,
    );
    assert_eq!(
        cards[0].summary,
        "Option 1: 2 ready · 0 missing · 0 unknown\nOption 2: 0 ready · 2 missing · 0 unknown"
    );
    assert!(cards[0].more.contains("Option 1 shown"));
    assert!(cards[0].accessible_detail.contains("Option 2"));
    let full: Vec<_> = cards[0].ingredients.iter().collect();
    assert_eq!(full.len(), 6);
    assert!(full[0].heading && full[0].name.contains("Option 1"));
    assert!(full[3].heading && full[3].name.contains("Option 2"));
    assert!(full.iter().any(|row| row.name == "First"));
    assert!(full.iter().any(|row| row.name == "Second"));
    assert_eq!(full.iter().filter(|row| !row.heading).count(), 4);
    assert!(cards[0].compact_ingredients.row_count() <= 2);
}

#[test]
fn long_recipe_keeps_the_last_requirement_and_blueprint_in_full_card() {
    let recipes = CraftCatalog::from_export(br#"{"ExportRecipes":[
        {"uniqueName":"/Lotus/Recipes/LongBlueprint","resultType":"/Lotus/Frame/Long","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[
            {"ItemType":"/Lotus/Items/First","ItemCount":1,"ProductCategory":"MiscItems"},
            {"ItemType":"/Lotus/Items/Second","ItemCount":2,"ProductCategory":"MiscItems"},
            {"ItemType":"/Lotus/Items/Third","ItemCount":3,"ProductCategory":"MiscItems"},
            {"ItemType":"/Lotus/Items/Fourth","ItemCount":4,"ProductCategory":"MiscItems"},
            {"ItemType":"/Lotus/Items/Fifth","ItemCount":5,"ProductCategory":"MiscItems"},
            {"ItemType":"/Lotus/Items/Last","ItemCount":6,"ProductCategory":"MiscItems"}]}
    ]}"#).unwrap();
    let projector = Projector::new(&recipes, None, None);
    let (cards, _) = build_cards(
        &[runtime::collection::CollectionRow {
            id: "/Lotus/Frame/Long".into(),
            category: Some(Category::Frame),
            ..Default::default()
        }],
        &projector,
        None,
        None,
    );
    let card = &cards[0];
    assert_eq!(card.ingredients.row_count(), 8); // heading, six ingredients, blueprint
    let last = card
        .ingredients
        .iter()
        .find(|row| row.name == "Last")
        .unwrap();
    assert!(last.status.contains("unknown") && last.status.contains('6'));
    assert!(
        card.ingredients
            .iter()
            .any(|row| row.name.contains("Blueprint"))
    );
    assert_eq!(card.compact_ingredients.row_count(), 2);
    assert!(card.more.contains("+5 more"));
    assert!(card.full_height > card.compact_height);
}

#[test]
fn saved_ash_component_with_blueprint_precedes_other_missing_requirements() {
    let recipes = CraftCatalog::from_export(br#"{"ExportRecipes":[
        {"uniqueName":"/Lotus/Recipes/AshBlueprint","resultType":"/Lotus/Powersuits/Ninja/Ninja","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[
            {"ItemType":"/Lotus/Items/OrokinCell","ItemCount":1,"ProductCategory":"MiscItems"},
            {"ItemType":"/Lotus/Weapons/Synthetic","ItemCount":1,"ProductCategory":"Pistols"},
            {"ItemType":"/Lotus/Types/Recipes/WarframeRecipes/AshChassisComponent","ItemCount":1,"ProductCategory":"MiscItems"},
            {"ItemType":"/Lotus/Types/Recipes/WarframeRecipes/AshHelmetComponent","ItemCount":1,"ProductCategory":"MiscItems"},
            {"ItemType":"/Lotus/Types/Recipes/WarframeRecipes/AshSystemsComponent","ItemCount":1,"ProductCategory":"MiscItems"}]},
        {"uniqueName":"/Lotus/Types/Recipes/WarframeRecipes/AshHelmetBlueprint","resultType":"/Lotus/Types/Recipes/WarframeRecipes/AshHelmetComponent","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]}
    ]}"#).unwrap();
    let (snapshot, facts) = warframe_acquisition::InventoryJsonDecoder::default().decode_with_facts(br#"{"LastInventorySync":1,"Pistols":[],"MiscItems":[],"Recipes":[{"ItemType":"/Lotus/Types/Recipes/WarframeRecipes/AshHelmetBlueprint","ItemCount":1}],"PendingRecipes":[]}"#).unwrap();
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&facts.encode_snapshot().unwrap()).unwrap();
    legacy.as_object_mut().unwrap().remove("foundry");
    legacy["coverage"]["weapon_parts"] = false.into();
    legacy["coverage"]["weapon_blueprints"] = false.into();
    let holdings = runtime::collection::MasteryHelperHoldings {
        rows: snapshot
            .entries()
            .iter()
            .map(runtime::collection::CollectionRow::from)
            .collect::<Vec<_>>()
            .into(),
        facts: Arc::new(
            warframe_acquisition::MasteryFacts::decode_snapshot(
                &serde_json::to_vec(&legacy).unwrap(),
            )
            .unwrap(),
        ),
    };
    let projector = Projector::new(&recipes, None, Some(&holdings));
    let (cards, _) = build_cards(
        &[runtime::collection::CollectionRow {
            id: "/Lotus/Powersuits/Ninja/Ninja".into(),
            category: Some(Category::Frame),
            ..Default::default()
        }],
        &projector,
        None,
        None,
    );
    let first = cards[0].compact_ingredients.row_data(0).unwrap();
    assert_eq!(first.name, "Ash Helmet Component");
    assert_eq!(first.status, "Built parts · Held 0 · need 1");
    assert_eq!(first.availability, 3);
    assert_eq!(first.blueprint_status, "Blueprint held at least 1");
    assert_eq!(cards[0].summary, "0 ready · 5 missing · 1 unknown");
    assert_eq!(
        cards[0].compact_ingredients.row_data(1).unwrap().name,
        "Synthetic"
    );
    assert!(cards[0].accessible_detail.contains("Orokin Cell"));
    assert!(cards[0].accessible_detail.contains("Ash Systems Component"));
    assert!(cards[0].accessible_detail.contains(
        "Ash Helmet Component  Built parts · Held 0 · need 1 · Blueprint held at least 1"
    ));
    let mut lines = Vec::new();
    append_branches(
        &mut lines,
        &projector.tree("/Lotus/Powersuits/Ninja/Ninja"),
        "",
        "/Lotus/Powersuits/Ninja/Ninja",
        0,
        &TreeContext::plain(&BTreeSet::new(), None),
    );
    let ash = lines
        .iter()
        .find(|line| line.name == "Ash Helmet Component")
        .unwrap();
    assert_eq!(ash.status, "Built parts · Held 0 · need 1");
    assert_eq!(ash.availability, 3);
}

#[test]
fn recipe_time_and_quantities_remain_exact_and_readable() {
    for (seconds, expected) in [
        (0, "0 seconds"),
        (1, "1 second"),
        (60, "1 minute"),
        (3_600, "1 hour"),
        (259_200, "3 days"),
        (90_061, "1 day 1 hour 1 minute 1 second"),
        (172_922, "2 days 2 minutes 2 seconds"),
    ] {
        assert_eq!(duration(seconds), expected);
    }
    assert_eq!(grouped(u32::MAX), "4,294,967,295");
    let mut item = fixture_item("Resource", 1_250_000, Some(3_100), true);
    item.pending = Some(1_234);
    item.pending_complete = false;
    assert_eq!(
        quantity(&item),
        "Missing 1,246,900 · have 3,100 / 1,250,000 · at least 1,234 in Foundry"
    );
    item.held = Some(1_250_001);
    item.held_complete = false;
    assert_eq!(
        quantity(&item),
        "Have at least 1,250,001 / 1,250,000 · at least 1,234 in Foundry"
    );
}

#[test]
fn ingredient_art_requests_visible_rows_and_reuses_cache_in_tree() {
    use crate::collection::{ArtLoader, ArtTicket, CollectionView};
    use crate::test_support::SlotTicket;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Work {
        requests: RefCell<Vec<String>>,
        result: Rc<RefCell<Option<thumbnails::Outcome>>>,
    }
    struct Loader(Rc<Work>);
    impl ArtLoader for Loader {
        fn request(&self, url: &str) -> Result<Box<dyn ArtTicket>, thumbnails::Error> {
            self.0.requests.borrow_mut().push(url.to_owned());
            Ok(Box::new(SlotTicket(self.0.result.clone())))
        }
    }

    crate::test_support::set_headless_platform(false);
    let ui = MainWindow::new().unwrap();
    let mut collection = CollectionView::new(None);
    let work = Rc::new(Work::default());
    collection.set_test_loader(Box::new(Loader(work.clone())));
    collection.geometry(170.0, 190.0, 0.0);
    let url = "https://example.test/FixtureChassis.png";
    ui.set_craft_cards(ModelRc::new(VecModel::from(vec![CraftCard {
        ingredients: ModelRc::new(VecModel::from(vec![CraftIngredient {
            image_url: url.into(),
            ..Default::default()
        }])),
        ..Default::default()
    }])));
    let mut view = CraftView::default();
    view.tick_art(&ui, &mut collection);
    assert_eq!(&*work.requests.borrow(), &[url.to_owned()]);
    assert!(
        !ui.get_craft_cards()
            .row_data(0)
            .unwrap()
            .ingredients
            .row_data(0)
            .unwrap()
            .has_image
    );
    *work.result.borrow_mut() = Some(crate::test_support::pixel(crate::test_support::PIXEL));
    view.tick_art(&ui, &mut collection);
    assert!(
        ui.get_craft_cards()
            .row_data(0)
            .unwrap()
            .ingredients
            .row_data(0)
            .unwrap()
            .has_image
    );
    ui.set_craft_tree(ModelRc::new(VecModel::from(vec![CraftTreeLine {
        image_url: url.into(),
        ..Default::default()
    }])));
    ui.set_craft_tree_open(true);
    view.tick_art(&ui, &mut collection);
    assert!(ui.get_craft_tree().row_data(0).unwrap().has_image);
    assert_eq!(
        work.requests.borrow().len(),
        1,
        "tree reuses the loaded image"
    );
}

#[test]
fn cached_ingredients_are_attached_only_near_the_visible_region() {
    use crate::collection::CollectionView;
    use crate::test_support::ImmediateLoader;
    use std::cell::RefCell;

    crate::test_support::set_headless_platform(false);
    let ui = MainWindow::new().unwrap();
    let mut collection = CollectionView::new(None);
    let requests = Rc::new(RefCell::new(Vec::new()));
    collection.set_test_loader(Box::new(ImmediateLoader(requests.clone())));
    collection.geometry(170.0, 190.0, 0.0);
    let url = "https://example.test/Fixture.png";
    let cards = (0..3)
        .map(|_| CraftCard {
            ingredients: ModelRc::new(VecModel::from(vec![CraftIngredient {
                image_url: url.into(),
                ..Default::default()
            }])),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    ui.set_craft_cards(ModelRc::new(VecModel::from(cards)));
    let mut view = CraftView::default();
    view.tick_art(&ui, &mut collection);
    view.tick_art(&ui, &mut collection);
    assert!(
        ui.get_craft_cards()
            .row_data(0)
            .unwrap()
            .ingredients
            .row_data(0)
            .unwrap()
            .has_image
    );
    assert!(
        !ui.get_craft_cards()
            .row_data(2)
            .unwrap()
            .ingredients
            .row_data(0)
            .unwrap()
            .has_image
    );
    collection.geometry(170.0, 190.0, 380.0);
    view.tick_art(&ui, &mut collection);
    assert!(
        ui.get_craft_cards()
            .row_data(2)
            .unwrap()
            .ingredients
            .row_data(0)
            .unwrap()
            .has_image
    );
    assert_eq!(requests.borrow().len(), 1);

    let tree = (0..5)
        .map(|_| CraftTreeLine {
            image_url: url.into(),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    ui.set_craft_tree(ModelRc::new(VecModel::from(tree)));
    ui.set_craft_tree_open(true);
    view.tree_height = 68.0;
    view.tick_art(&ui, &mut collection);
    assert!(ui.get_craft_tree().row_data(0).unwrap().has_image);
    assert!(!ui.get_craft_tree().row_data(4).unwrap().has_image);
    view.tree_offset = 272.0;
    view.tick_art(&ui, &mut collection);
    assert!(ui.get_craft_tree().row_data(4).unwrap().has_image);
    assert_eq!(requests.borrow().len(), 1);
}

#[test]
fn large_visible_grid_converges_beyond_shared_cache_capacity() {
    use crate::collection::CollectionView;
    use crate::test_support::ImmediateLoader;
    use std::cell::RefCell;

    crate::test_support::set_headless_platform(false);
    let ui = MainWindow::new().unwrap();
    let count = Rc::new(RefCell::new(Vec::new()));
    let mut collection = CollectionView::new(None);
    collection.set_test_loader(Box::new(ImmediateLoader(count.clone())));
    collection.geometry(104.0 * 170.0, 190.0, 0.0);
    let cards = (0..104)
        .map(|card| CraftCard {
            ingredients: ModelRc::new(VecModel::from(
                (0..5)
                    .map(|ingredient| CraftIngredient {
                        image_url: format!("https://example.test/{card}-{ingredient}.png").into(),
                        ..Default::default()
                    })
                    .collect::<Vec<_>>(),
            )),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    ui.set_craft_cards(ModelRc::new(VecModel::from(cards)));
    let mut view = CraftView::default();
    for _ in 0..8 {
        view.tick_art(&ui, &mut collection);
    }
    assert!(
        ui.get_craft_cards()
            .iter()
            .all(|card| card.ingredients.iter().all(|row| row.has_image))
    );
    let settled = count.borrow().len();
    view.tick_art(&ui, &mut collection);
    view.tick_art(&ui, &mut collection);
    assert_eq!(
        count.borrow().len(),
        settled,
        "attached images must not be requested again after cache eviction"
    );
}

#[test]
fn availability_respects_partial_holdings_and_known_shortages() {
    let mut item = CraftItem {
        path: "/Lotus/Test".into(),
        name: "Test".into(),
        required: 5,
        held: None,
        held_complete: false,
        pending: None,
        pending_complete: false,
    };
    assert_eq!(availability(&item), 0);
    item.held = Some(3);
    assert_eq!(availability(&item), 0);
    item.held_complete = true;
    assert_eq!(availability(&item), 2);
    item.held = Some(0);
    assert_eq!(quantity(&item), "Held 0 · need 5");
    assert_eq!(availability(&item), 2);
    item.pending = Some(2);
    item.pending_complete = true;
    assert_eq!(quantity(&item), "Held 0 · need 5 · 2 in Foundry");
    item.pending_complete = false;
    assert_eq!(quantity(&item), "Held 0 · need 5 · at least 2 in Foundry");
    item.pending = None;
    item.held_complete = false;
    assert_eq!(quantity(&item), "Held 0 · need 5");
    assert_eq!(availability(&item), 3);
    item.held = Some(5);
    assert_eq!(availability(&item), 1);
    assert!(quantity(&item).contains("at least"));
}

#[test]
fn foundry_search_and_paging_use_full_catalogue_without_mutating_collection() {
    let items = (0..55).map(|i| serde_json::json!({
        "uniqueName": format!("/Lotus/Powersuits/Test/Frame{i}"),
        "name": format!("Frame {i:02}"), "type": "Warframe", "category": "Warframes", "masterable": true,
        "imageName": format!("frame-{i}.png"),
        "components": [
            {"uniqueName": format!("/Lotus/Recipes/Frame{i}Blueprint"), "name": "Blueprint", "imageName": format!("blueprint-{i}.png")},
            {"uniqueName": format!("/Lotus/Items/Resource{i}"), "name": "Resource", "imageName": format!("resource-{i}.png")}
        ]
    })).collect::<Vec<_>>();
    let recipes = (0..55).map(|i| serde_json::json!({
        "uniqueName": format!("/Lotus/Recipes/Frame{i}Blueprint"),
        "resultType": format!("/Lotus/Powersuits/Test/Frame{i}"),
        "num": 1, "consumeOnUse": true, "buildPrice": 50, "buildTime": 5,
        "ingredients": [{"ItemType": format!("/Lotus/Items/Resource{i}"), "ItemCount":2,"ProductCategory":"MiscItems"}]
    })).collect::<Vec<_>>();
    let mut source = CollectionSlice::default();
    source.query.search = "collection query".into();
    source.overlay_data.catalog = Some(Arc::new(
        CatalogIndex::from_wfcd_json(serde_json::to_string(&items).unwrap().as_bytes()).unwrap(),
    ));
    source.craft_catalog = Some(CraftCatalogRead {
        index: Arc::new(
            CraftCatalog::from_export(
                serde_json::json!({"ExportRecipes": recipes})
                    .to_string()
                    .as_bytes(),
            )
            .unwrap(),
        ),
        fetched_unix: 1,
        modified_unix: None,
        manifest: "ExportRecipes_en.json!fixture".into(),
    });
    let mut query = CollectionQuery {
        catalogue: true,
        checklist_group: Some(ChecklistGroup::Warframes),
        page: 2,
        ..CollectionQuery::default()
    };
    let mut view = CraftView::default();
    view.update_warm_art(&source, &query);
    let second_cached = view.projected(&source, &query);
    assert_eq!(second_cached.rows.len(), 7);
    view.update_warm_art(&source, &query);
    assert!(Arc::ptr_eq(
        &second_cached.rows,
        &view.projected(&source, &query).rows
    ));
    let mut changed_query = query.clone();
    changed_query.page = 1;
    view.update_warm_art(&source, &changed_query);
    assert_eq!(view.projected(&source, &changed_query).rows.len(), 48);
    assert!(
        view.warm_nearby()
            .iter()
            .any(|url| url.ends_with("resource-48.png"))
    );
    // Load page 2's first item and ingredient while page 1 is displayed.
    {
        use crate::collection::CollectionView;
        use crate::test_support::ImmediateLoader;
        use std::cell::RefCell;

        crate::test_support::set_headless_platform(false);
        let ui = MainWindow::new().unwrap();
        let work = Rc::new(RefCell::new(Vec::new()));
        let mut collection = CollectionView::new(None);
        collection.set_test_loader(Box::new(ImmediateLoader(work.clone())));
        collection.geometry(170.0, 190.0, 0.0);
        collection.set_warm_urls(view.warm_nearby().iter().cloned());
        for _ in 0..4 {
            collection.tick_warm();
        }
        let ingredient_count = work
            .borrow()
            .iter()
            .filter(|url| url.ends_with("resource-48.png"))
            .count();
        assert_eq!(ingredient_count, 1);
        view.update_warm_art(&source, &query);
        let page = view.projected(&source, &query);
        collection.update(&ui, &page, &page.query, false, false, 0);
        view.update(&ui, &page, false, 0);
        view.tick_art(&ui, &mut collection);
        assert!(
            ui.get_craft_cards()
                .row_data(0)
                .unwrap()
                .ingredients
                .iter()
                .any(|row| row.image_url.ends_with("resource-48.png") && row.has_image)
        );
        assert_eq!(
            work.borrow()
                .iter()
                .filter(|url| url.ends_with("resource-48.png"))
                .count(),
            1
        );
    }
    view.update_warm_art(&source, &changed_query);
    let mut absent = source.clone();
    absent.craft_catalog = None;
    view.update_warm_art(&absent, &changed_query);
    assert!(view.warm_current().is_empty());
    assert!(view.projected(&absent, &changed_query).rows.is_empty());
    view.update_warm_art(&source, &changed_query);
    assert_eq!(view.projected(&source, &changed_query).rows.len(), 48);
    let second = foundry_slice(&source, &query);
    assert_eq!(second.matching, 55);
    assert_eq!(second.rows.len(), 7);
    assert_eq!(second.rows[0].name, "Frame 48");
    query.search = "frame 54".into();
    let filtered = foundry_slice(&source, &query);
    assert_eq!(filtered.matching, 1);
    assert_eq!(filtered.query.page, 1);
    assert_eq!(filtered.rows[0].name, "Frame 54");
    assert_eq!(source.query.search, "collection query");
    query.checklist_group = Some(ChecklistGroup::Primary);
    assert!(foundry_slice(&source, &query).rows.is_empty());
}
