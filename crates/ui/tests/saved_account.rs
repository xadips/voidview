//! Saved account evidence remains useful after startup and disappears when access is downgraded.
use i_slint_backend_testing::{TestingBackend, TestingBackendOptions, mock_elapsed_time};
use runtime::{
    Runtime,
    access::{AccessIntent, AccessMode, PersistedSetup, Preferences},
    collection::{Category, CollectionRow, CraftCatalogRead, Ownership, fake_session},
    fake::FakeBackend,
};
use slint::{ComponentHandle, Model};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use ui::{
    OwnershipFilter,
    shell::{Shell, ShellOptions},
    view::Page,
};
use warframe_acquisition::{CatalogIndex, CraftCatalog, InventoryJsonDecoder, PriceTable};

struct Listings;
impl warframe_market::MarketTransport for Listings {
    fn send(
        &self,
        request: warframe_market::MarketRequest,
    ) -> Result<warframe_market::MarketResponse, warframe_market::MarketError> {
        if request.method != warframe_market::Method::Get
            || !request.url.ends_with("/v2/items")
            || request.token.is_some()
        {
            return Err(warframe_market::MarketError::Unreachable);
        }
        Ok(warframe_market::MarketResponse {
            status: 200, authorization: None,
            body: br#"{"data":[{"id":"mod","slug":"primed_continuity","gameRef":"/Lotus/Upgrades/Mods/Primed","maxRank":10,"i18n":{"en":{"name":"Primed Continuity"}}}]}"#.to_vec(),
        })
    }
}

#[test]
fn saved_account_views_show_age_and_withdraw_hidden_models() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let catalog = Arc::new(CatalogIndex::from_wfcd_json(br#"[
        {"uniqueName":"/Lotus/Powersuits/Test/Frame","name":"Fixture frame","type":"Warframe","category":"Warframes","masterable":true},
        {"uniqueName":"/Lotus/Weapons/Test/Rifle","name":"Fixture rifle","type":"Rifle","category":"Primary","masterable":true},
        {"uniqueName":"/Lotus/Weapons/Test/SavedPairPrime","name":"Saved Pair Prime","type":"Pistol","category":"Secondary","masterable":true,"components":[
            {"uniqueName":"/Lotus/Types/Recipes/SavedPairPrimeBlueprint","name":"Blueprint","tradable":true,"ducats":45},
            {"uniqueName":"/Lotus/Types/Recipes/SavedPairPrimeBarrel","name":"Barrel","itemCount":2,"tradable":true,"ducats":15}]},
        {"uniqueName":"/Lotus/Items/TestResource","name":"Test Resource","type":"Resource","category":"Resources"},
        {"uniqueName":"/Lotus/Upgrades/Mods/Primed","name":"Primed Continuity","type":"Rifle Mod","category":"Mods"}
    ]"#).unwrap());
    let recipes = Arc::new(CraftCatalog::from_export(br#"{"ExportRecipes":[
        {"uniqueName":"/Lotus/Recipes/FrameBlueprint","resultType":"/Lotus/Powersuits/Test/Frame","num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[{"ItemType":"/Lotus/Items/TestResource","ItemCount":5,"ProductCategory":"MiscItems"}]}
    ]}"#).unwrap());
    let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&catalog).decode_with_facts(br#"{
        "LastInventorySync":1,"Suits":[],"Pistols":[],"LongGuns":[{"ItemType":"/Lotus/Weapons/Test/Rifle"}],
        "MiscItems":[{"ItemType":"/Lotus/Items/TestResource","ItemCount":3},
                     {"ItemType":"/Lotus/Types/Recipes/SavedPairPrimeBarrel","ItemCount":1}],
        "Recipes":[{"ItemType":"/Lotus/Recipes/FrameBlueprint","ItemCount":1}],"PendingRecipes":[],"XPInfo":[]
    }"#).unwrap();
    let mut saved = fake_session::inventory();
    saved.rows = snapshot.entries().iter().map(CollectionRow::from).collect();
    saved.rows.push(CollectionRow {
        id: "/Lotus/Upgrades/Mods/Primed".into(),
        name: "Primed Continuity".into(),
        quantity: 2,
        category: Some(Category::Mod),
        rank: Some(10),
        max_rank: Some(10),
        equipped: Some(0),
        ..Default::default()
    });
    let audit_id = 42;
    saved.saved_audit_id = Some(audit_id);
    let prices = PriceTable::from_dump_json(
        br#"{"Primed Continuity":[{"order_type":"sell","median":130,"mod_rank":10}],
             "Saved Pair Prime Blueprint":[{"order_type":"sell","median":8}],
             "Saved Pair Prime Barrel":[{"order_type":"sell","median":6}]}"#,
        "2026-01-01",
    )
    .unwrap();
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_clock(100)
            .with_saved_read(saved)
            .with_cached_catalog(catalog, 100)
            .with_cached_recipes(CraftCatalogRead {
                index: recipes,
                fetched_unix: 100,
                modified_unix: None,
                manifest: "fixture".into(),
            })
            .with_cached_prices(prices)
            .with_market_transport(Listings),
    );
    fake.set_saved_facts(Some((audit_id, facts)));
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
    let ui = shell.window();
    ui.show().unwrap();
    let until = |predicate: &dyn Fn() -> bool| {
        let start = Instant::now();
        loop {
            shell.pump();
            mock_elapsed_time(Duration::from_millis(30));
            ui.window().take_snapshot().unwrap();
            if predicate() {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    until(&|| {
        shell
            .slices()
            .collection
            .saved_mastery_helper_holdings
            .is_some()
            && ui.get_collection_verified()
            && ui.get_collection_cards().row_count() > 0
    });
    assert!(
        ui.get_collection_status()
            .contains("Saved inventory · captured")
    );
    assert_eq!(ui.get_collection_source_qualifier(), "Partial coverage");
    assert!(!ui.get_collection_source_warning());
    assert!(
        ui.get_collection_progress_status()
            .contains("Saved inventory · captured")
    );
    assert!(
        ui.get_collection_cards()
            .iter()
            .any(|card| card.name == "Fixture rifle" && card.accessible_detail.contains("1 held")),
        "saved rifle must be classified as owned: {}",
        ui.get_collection_summary()
    );
    // The saved fixture was captured in 2000, independent of the fake catalogue clock.
    assert!(ui.get_freshness_indicators().iter().any(|indicator| {
        indicator.label == "Inventory"
            && indicator.status == "Stale snapshot"
            && indicator.tone == ui::FreshnessTone::Stale
    }));
    ui.invoke_collection_ownership(OwnershipFilter::Owned);
    until(&|| shell.slices().collection.query.ownership == Ownership::Owned);
    ui.invoke_collection_ownership(OwnershipFilter::All);
    until(&|| shell.slices().collection.query.ownership == Ownership::All);

    ui.invoke_mastery_helper_toggle();
    until(&|| ui.get_mastery_helper_rows().row_count() > 0);
    until(&|| shell.slices().collection.overlay_data.prices.is_some());
    assert!(
        ui.get_mastery_helper_status()
            .contains("Saved inventory · captured")
    );
    let saved_pair = ui
        .get_mastery_helper_rows()
        .iter()
        .find(|row| row.name == "Saved Pair Prime")
        .unwrap();
    assert!(saved_pair.estimate.contains("14 Platinum"));
    assert!(
        saved_pair
            .parts
            .iter()
            .any(|part| part.ingredient.status.contains("1 / 2 held"))
    );
    assert!(saved_pair.details.contains("missing 1"));
    ui.invoke_mastery_helper_toggle();

    ui.set_page(Page::Foundry.index() as i32);
    ui.invoke_page_changed(Page::Foundry.index() as i32);
    until(&|| ui.get_craft_cards().row_count() > 0);
    assert!(ui.get_craft_status().contains("Saved inventory · captured"));
    let frame = ui
        .get_craft_cards()
        .iter()
        .find(|card| card.name == "Fixture frame")
        .unwrap();
    assert_eq!(frame.summary, "1 ready · 1 missing · 0 unknown");
    assert!(frame.accessible_detail.contains("Missing 2"));
    ui.invoke_craft_open(frame.path);
    assert!(ui.get_craft_tree_open());

    ui.set_page(Page::Market.index() as i32);
    ui.invoke_page_changed(Page::Market.index() as i32);
    until(&|| ui.get_selling_rows().row_count() == 1);
    assert!(
        ui.get_selling_status()
            .contains("Saved inventory · captured")
    );
    assert_eq!(ui.get_selling_rows().row_data(0).unwrap().count, "2");

    ui.set_page(Page::Timers.index() as i32);
    ui.invoke_page_changed(Page::Timers.index() as i32);
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    until(&|| {
        shell.slices().setup.mode == AccessMode::Companion
            && shell
                .slices()
                .collection
                .saved_mastery_helper_holdings
                .is_none()
            && shell.slices().selling.inventory_saved_at.is_none()
    });
    assert_eq!(ui.get_collection_cards().row_count(), 0);
    assert_eq!(ui.get_mastery_helper_rows().row_count(), 0);
    assert_eq!(ui.get_craft_cards().row_count(), 0);
    assert_eq!(ui.get_craft_tree().row_count(), 0);
    assert_eq!(ui.get_selling_rows().row_count(), 0);
    assert!(ui.get_freshness_indicators().iter().any(|indicator| {
        indicator.label == "Inventory"
            && indicator.status == "Unavailable"
            && indicator.age.is_empty()
    }));
    ui.set_page(Page::Collection.index() as i32);
    ui.invoke_page_changed(Page::Collection.index() as i32);
    ui.invoke_mastery_helper_toggle();
    assert_eq!(ui.get_mastery_helper_rows().row_count(), 0);
    ui.set_page(Page::Market.index() as i32);
    ui.invoke_page_changed(Page::Market.index() as i32);
    assert_eq!(ui.get_selling_rows().row_count(), 0);
    ui.hide().unwrap();
    runtime.shutdown();
}
