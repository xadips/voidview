//! Runtime-backed public price and viewport checks, entirely with offline fixtures.
use i_slint_backend_testing::{
    ElementHandle, TestingBackend, TestingBackendOptions, mock_elapsed_time,
};
use runtime::{
    Runtime,
    access::{AccessIntent, AccessMode, PersistedSetup, Preferences},
    collection::{CollectionRow, InventoryRead},
    fake::FakeBackend,
};
use slint::platform::WindowEvent;
use slint::{ComponentHandle, Model, PhysicalSize};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use ui::shell::{Shell, ShellOptions};
use warframe_acquisition::{CatalogIndex, InventoryJsonDecoder, PriceTable};
use warframe_market::{MarketError, MarketRequest, MarketResponse, MarketTransport};

#[derive(Default)]
struct Trace {
    paths: Mutex<Vec<String>>,
    gate: (Mutex<bool>, Condvar),
}
struct Transport(Arc<Trace>);
impl MarketTransport for Transport {
    fn send(&self, request: MarketRequest) -> Result<MarketResponse, MarketError> {
        assert!(request.token.is_none());
        let path = request
            .url
            .strip_prefix("https://api.warframe.market")
            .unwrap()
            .to_string();
        self.0.paths.lock().unwrap().push(path.clone());
        let body = if path == "/v2/items" {
            let data: Vec<_> = (0..12).map(|i| serde_json::json!({"id":format!("part-{i}"), "gameRef":format!("/Lotus/Types/Recipes/Item{i:02}Blueprint"), "i18n":{"en":{"name":format!("Item {i:02} Prime Blueprint")}}})).collect();
            serde_json::json!({"data":data}).to_string()
        } else {
            let (lock, wake) = &self.0.gate;
            let open = lock.lock().unwrap();
            let (open, _) = wake
                .wait_timeout_while(open, Duration::from_secs(5), |open| !*open)
                .unwrap();
            if !*open {
                return Err(MarketError::Unreachable);
            }
            r#"{"data":[{"type":"sell","platinum":7,"quantity":2,"perTrade":1,"visible":true,"user":{"status":"ingame"}}]}"#.to_string()
        };
        Ok(MarketResponse {
            status: 200,
            authorization: None,
            body: body.into_bytes(),
        })
    }
}

#[test]
fn visible_and_expanded_prices_preserve_models_and_withdraw() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let items: Vec<_> = (0..12).map(|i| serde_json::json!({
        "uniqueName":format!("/Lotus/Weapons/Item{i:02}Prime"), "name":format!("Item {i:02} Prime"), "type":"Rifle", "category":"Primary", "masterable":true,
        "components":[{"uniqueName":format!("/Lotus/Types/Recipes/Item{i:02}Blueprint"),"name":"Blueprint","tradable":true,"ducats":45}]
    })).collect();
    let catalog = Arc::new(
        CatalogIndex::from_wfcd_json(serde_json::to_string(&items).unwrap().as_bytes()).unwrap(),
    );
    let (inventory, facts) = InventoryJsonDecoder::with_catalog(&catalog).decode_with_facts(br#"{"LastInventorySync":1,"Suits":[],"LongGuns":[],"Melee":[],"MiscItems":[{"ItemType":"/Lotus/Items/FixtureResource","ItemCount":4}],"Recipes":[],"PendingRecipes":[],"XPInfo":[]}"#).unwrap();
    let trace = Arc::new(Trace::default());
    let bulk: serde_json::Map<String, serde_json::Value> = (0..12)
        .map(|i| {
            (
                format!("Item {i:02} Prime Blueprint"),
                serde_json::json!([{"order_type":"sell","median": 30-i}]),
            )
        })
        .collect();
    let cached = PriceTable::from_dump_json(
        serde_json::Value::Object(bulk).to_string().as_bytes(),
        "2026-11-25",
    )
    .unwrap();
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_catalog(catalog)
            .with_cached_prices(cached)
            .with_market_transport(Transport(Arc::clone(&trace))),
    );
    let mut read: InventoryRead = runtime::collection::fake_session::inventory();
    read.rows = inventory
        .entries()
        .iter()
        .map(CollectionRow::from)
        .collect();
    read.facts = Some(facts);
    fake.set_game_read(read);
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
    let until = |condition: &dyn Fn() -> bool| {
        let started = Instant::now();
        while !condition() {
            settle();
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        settle();
    };
    until(&|| shell.slices().collection.ownership_verified);
    ui.invoke_collection_refresh();
    until(&|| shell.slices().collection.mastery_helper_holdings.is_some());
    ui.invoke_mastery_helper_toggle();
    until(&|| shell.slices().collection.overlay_data.prices.is_some());
    ui.invoke_mastery_helper_set_sort(3);
    let original_order: Vec<_> = ui
        .get_mastery_helper_rows()
        .iter()
        .map(|row| row.name.to_string())
        .collect();
    assert_eq!(original_order[0], "Item 11 Prime");
    assert_eq!(original_order[11], "Item 00 Prime");
    ui.invoke_mastery_helper_search("Item 00".into());
    settle();
    let cards = ui.get_mastery_helper_rows();
    assert_eq!(cards.row_count(), 1);
    let row = cards.row_data(0).unwrap();
    let parts = row.parts.clone();
    let prices = parts.row_data(0).unwrap().quote;
    ElementHandle::find_by_accessible_label(ui, "SHOW PARTS for Item 00 Prime")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    until(&|| {
        trace
            .paths
            .lock()
            .unwrap()
            .iter()
            .any(|path| path.ends_with("/part-0"))
    });
    assert!(prices.row_data(0).unwrap().label.contains("Checking"));
    *trace.gate.0.lock().unwrap() = true;
    trace.gate.1.notify_all();
    until(&|| prices.row_data(0).unwrap().label.contains("7p each"));
    assert_eq!(cards, ui.get_mastery_helper_rows());
    assert_eq!(
        parts,
        ui.get_mastery_helper_rows().row_data(0).unwrap().parts
    );
    assert_eq!(
        prices,
        ui.get_mastery_helper_rows()
            .row_data(0)
            .unwrap()
            .parts
            .row_data(0)
            .unwrap()
            .quote
    );
    assert!(
        prices
            .row_data(0)
            .unwrap()
            .accessible
            .contains("PC, crossplay off")
    );

    ui.invoke_mastery_helper_search("".into());
    let after_live_quote: Vec<_> = ui
        .get_mastery_helper_rows()
        .iter()
        .map(|row| row.name.to_string())
        .collect();
    assert_eq!(after_live_quote, original_order);
    ui.invoke_mastery_helper_set_view(2);
    ui.invoke_mastery_helper_set_sort(1);
    settle();
    until(&|| !shell.slices().selling.mastery_quotes.is_empty());
    assert!(
        !trace
            .paths
            .lock()
            .unwrap()
            .iter()
            .any(|path| path.ends_with("/part-11"))
    );
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: slint::LogicalPosition::new(750.0, 450.0),
        delta_x: 0.0,
        delta_y: -5000.0,
    });
    until(&|| {
        trace
            .paths
            .lock()
            .unwrap()
            .iter()
            .any(|path| path.ends_with("/part-11"))
    });
    until(&|| {
        shell
            .slices()
            .selling
            .mastery_quotes
            .iter()
            .any(|quote| quote.key.path.ends_with("/Item11Blueprint"))
            && !shell
                .slices()
                .selling
                .mastery_quotes
                .iter()
                .any(|quote| quote.key.path.ends_with("/Item00Blueprint"))
    });
    ui.invoke_mastery_helper_toggle();
    until(&|| shell.slices().selling.mastery_quotes.is_empty());
    ui.invoke_mastery_helper_toggle();
    until(&|| !shell.slices().selling.mastery_quotes.is_empty());
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    until(&|| {
        shell.slices().collection.mastery_helper_holdings.is_none()
            && shell.slices().selling.mastery_quotes.is_empty()
    });
}
