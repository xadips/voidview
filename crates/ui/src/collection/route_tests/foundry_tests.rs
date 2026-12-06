use super::*;

#[test]
fn foundry_loads_visible_ingredients_through_loader() {
    use runtime::collection::CraftCatalogRead;
    use warframe_acquisition::{CatalogIndex, CraftCatalog};

    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let mut items = (0..48)
        .map(|id| {
            serde_json::json!({
                "uniqueName": format!("/Lotus/Powersuits/Test/Frame{id:02}"),
                "name": format!("Fixture Frame {id:02}"),
                "type": "Warframe", "category": "Warframes", "masterable": true,
                "imageName": "Ash.png"
            })
        })
        .collect::<Vec<_>>();
    items.push(serde_json::json!({
        "uniqueName": "/Lotus/Types/Items/MiscItems/OrokinCell",
        "name": "Orokin Cell", "category": "Resources", "imageName": "ComponentCell.png"
    }));
    items.push(serde_json::json!({
        "uniqueName": "/Lotus/Items/Test/Missing",
        "name": "Missing Asset", "category": "Resources", "imageName": "voidview-missing-asset.png"
    }));
    items.push(serde_json::json!({
        "uniqueName": "/Lotus/Types/Sentinels/SentinelPowersuits/CarrierPowerSuit",
        "name": "Carrier", "type": "Sentinel", "category": "Sentinels", "masterable": true
    }));
    let mut recipes = (0..48)
        .map(|id| {
            let mut recipe = serde_json::json!({
                "uniqueName": format!("/Lotus/Recipes/Frame{id:02}Blueprint"),
                "resultType": format!("/Lotus/Powersuits/Test/Frame{id:02}"),
                "num": 1, "consumeOnUse": true, "buildPrice": 100, "buildTime": 60,
                "ingredients": [{"ItemType": "/Lotus/Types/Items/MiscItems/OrokinCell", "ItemCount": 1}]
            });
            if id == 47 {
                recipe["ingredients"].as_array_mut().unwrap().push(serde_json::json!({
                    "ItemType": "/Lotus/Items/Test/Missing", "ItemCount": 1
                }));
            }
            recipe
        })
        .collect::<Vec<_>>();
    recipes.push(serde_json::json!({
        "uniqueName": "/Lotus/Recipes/Carrier", "resultType": "/Lotus/Types/Sentinels/SentinelPowersuits/CarrierPowerSuit",
        "num": 1, "consumeOnUse": true, "buildPrice": 100, "buildTime": 60,
        "ingredients": [{"ItemType": "/Lotus/Types/Items/MiscItems/OrokinCell", "ItemCount": 1}]
    }));
    let catalog =
        Arc::new(CatalogIndex::from_wfcd_json(&serde_json::to_vec(&items).unwrap()).unwrap());
    let recipes = Arc::new(
        CraftCatalog::from_export(
            &serde_json::to_vec(&serde_json::json!({"ExportRecipes": recipes})).unwrap(),
        )
        .unwrap(),
    );
    let fake = Arc::new(
        FakeBackend::new()
            .with_clock(100)
            .with_cached_catalog(catalog, 100)
            .with_cached_recipes(CraftCatalogRead {
                index: recipes,
                fetched_unix: 100,
                modified_unix: None,
                manifest: "ExportRecipes_en.json!fixture".into(),
            }),
    );
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
    let work = Rc::new(FakeWork::default());
    shell.set_test_loader(Box::new(Held(work.clone())));
    let ui = shell.window();
    ui.show().unwrap();
    until(&shell, || {
        shell.slices().collection.craft_catalog.is_some()
            && ui.get_collection_cards().row_count() == 48
    });
    settle(&shell);
    let foundry_work = Rc::new(FakeWork::default());
    shell.set_test_loader(Box::new(Held(foundry_work.clone())));
    ui.invoke_collection_geometry(0.0, 0.0, 0.0);
    ui.set_page(Page::Foundry.index() as i32);
    ui.invoke_page_changed(Page::Foundry.index() as i32);
    let cards = ui.get_craft_cards();
    assert_eq!(cards.row_count(), 48);
    assert!(cards.iter().all(|card| {
        card.ingredients
            .iter()
            .all(|ingredient| !ingredient.has_image)
    }));
    let url = format!("{}ComponentCell.png", runtime::collection::ARTWORK_BASE_URL);
    until(&shell, || {
        foundry_work
            .requests
            .borrow()
            .iter()
            .any(|(name, live, _)| name == &url && live.get())
    });
    finish_request(&foundry_work, &url, pixel());
    until(&shell, || {
        cards.iter().any(|card| {
            card.ingredients
                .iter()
                .any(|ingredient| ingredient.has_image)
        })
    });
    settle(&shell);
    ElementHandle::find_by_accessible_label(ui, "Foundry category: Companions")
        .next()
        .expect("Foundry Companions category")
        .invoke_accessible_default_action();
    until(&shell, || ui.get_craft_cards().row_count() == 1);
    assert_eq!(
        ui.get_craft_cards().row_data(0).unwrap().name.as_str(),
        "Carrier"
    );
    assert_eq!(ui.get_collection_category_index(), 7);
    ElementHandle::find_by_accessible_label(ui, "Foundry category: Warframes")
        .next()
        .expect("Foundry Warframes category")
        .invoke_accessible_default_action();
    until(&shell, || ui.get_craft_cards().row_count() == 48);
    ui.hide().unwrap();
    runtime.shutdown();
}
