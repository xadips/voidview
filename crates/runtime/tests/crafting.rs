//! Recipe refresh failure retains validated cached data.
use runtime::BackendError;
use runtime::collection::CraftCatalogRead;
use runtime::fake::FakeBackend;
use std::sync::Arc;
use std::time::{Duration, Instant};
use warframe_acquisition::CraftCatalog;

#[test]
fn failed_recipe_refresh_retains_the_last_validated_export() {
    let index = Arc::new(CraftCatalog::from_export(br#"{"ExportRecipes":[{"uniqueName":"/Lotus/Recipes/Frame","resultType":"/Lotus/Frame/Test","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":2,"ingredients":[{"ItemType":"/Lotus/Items/Resource","ItemCount":2,"ProductCategory":"MiscItems"}]}]}"#).unwrap());
    let now = 1_785_000_000;
    let fake = FakeBackend::new()
        .with_clock(now)
        .with_cached_recipes(CraftCatalogRead {
            index: Arc::clone(&index),
            fetched_unix: now - 8 * 24 * 3600,
            modified_unix: None,
            manifest: "ExportRecipes_en.json!fixture".into(),
        });
    fake.script_recipes(Err(BackendError::Unavailable("fixture failure".into())));
    let runtime = runtime::Runtime::start(Arc::new(fake).backends()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let slice = runtime.snapshot().slices.collection;
        if slice.recipes_freshness.failed {
            assert!(slice.recipes_freshness.available);
            assert!(Arc::ptr_eq(
                &slice.craft_catalog.as_ref().unwrap().index,
                &index
            ));
            assert_eq!(
                slice
                    .craft_catalog
                    .as_ref()
                    .unwrap()
                    .index
                    .recipes("/Lotus/Frame/Test")
                    .len(),
                1
            );
            break;
        }
        assert!(Instant::now() < deadline, "recipe refresh did not complete");
        std::thread::sleep(Duration::from_millis(2));
    }
    runtime.shutdown();
}
