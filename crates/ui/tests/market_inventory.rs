use crate::harness;
use crate::harness::{press, wait};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use runtime::Runtime;
use runtime::access::{AccessMode, PersistedSetup, Preferences};
use runtime::collection::{CollectionIntent, CollectionRow};
use runtime::fake::FakeBackend;
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, Model, PhysicalSize};
use ui::MainWindow;
use ui::shell::{Shell, ShellOptions};
use ui::view::Page;
use warframe_market::{MarketError, MarketRequest, MarketResponse, MarketTransport, Method};

const BRATON_PATH: &str = "/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint";
const BRATON: &str = "Braton Prime Blueprint";
const PARIS_PATH: &str = "/Lotus/Types/Recipes/Weapons/ParisPrimeBlueprint";
const PARIS: &str = "Paris Prime Blueprint";

#[derive(Default)]
struct Requests {
    gate: harness::RequestGate,
    order_reads: AtomicUsize,
    fail_next_read: AtomicBool,
    creates: Mutex<Vec<Value>>,
    created: Mutex<Vec<Value>>,
}

struct Transport(Arc<Requests>);

impl MarketTransport for Transport {
    fn send(&self, request: MarketRequest) -> Result<MarketResponse, MarketError> {
        let path = request
            .url
            .strip_prefix("https://api.warframe.market")
            .unwrap();
        let body = match (request.method, path) {
            (Method::Get, "/v2/items") => {
                r#"{"data":[
                    {"id":"fixture-part","slug":"braton_prime_blueprint","gameRef":"/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint","bulkTradable":true,"i18n":{"en":{"name":"Braton Prime Blueprint"}}},
                    {"id":"fixture-paris","slug":"paris_prime_blueprint","gameRef":"/Lotus/Types/Recipes/Weapons/ParisPrimeBlueprint","i18n":{"en":{"name":"Paris Prime Blueprint"}}}
                ]}"#
            }
            (Method::Get, "/v2/me") => "{}",
            (Method::Get, "/v2/orders/my") => {
                if self.0.order_reads.fetch_add(1, Ordering::SeqCst) == 0
                    || self.0.fail_next_read.swap(false, Ordering::SeqCst)
                {
                    return Err(MarketError::Unreachable);
                }
                self.0.gate.wait();
                return Ok(MarketResponse {
                    status: 200,
                    authorization: None,
                    body: json!({"data": *self.0.created.lock().unwrap()})
                        .to_string()
                        .into_bytes(),
                });
            }
            (
                Method::Get,
                "/v2/orders/itemId/fixture-part/top" | "/v2/orders/itemId/fixture-paris/top",
            ) => {
                assert!(request.token.is_none());
                r#"{"data":{"sell":[{"id":"fixture-seller","type":"sell","platinum":14,"quantity":6,"perTrade":1,"visible":true,"user":{"status":"ingame"}}],"buy":[{"id":"fixture-buyer","type":"buy","platinum":5,"quantity":4,"perTrade":1,"visible":true,"user":{"status":"online"}}]}}"#
            }
            (Method::Post, "/v2/order") => {
                assert!(request.token.is_some());
                let mut order: Value =
                    serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
                let n = {
                    let mut creates = self.0.creates.lock().unwrap();
                    creates.push(order.clone());
                    creates.len()
                };
                self.0.gate.wait();
                if n == 2 {
                    return Ok(MarketResponse {
                        status: 400,
                        authorization: None,
                        body: Vec::new(),
                    });
                }
                if n == 3 {
                    return Err(MarketError::Unreachable);
                }
                order["id"] = json!("fixture-created");
                order["perTrade"] = json!(1);
                order["updatedAt"] = json!("2026-12-05T07:00:00Z");
                self.0.created.lock().unwrap().push(order);
                "{}"
            }
            _ => return Err(MarketError::Unreachable),
        };
        Ok(MarketResponse {
            status: 200,
            authorization: None,
            body: body.into(),
        })
    }
}

#[track_caller]
fn click(ui: &MainWindow, label: &str) {
    ui.window().take_snapshot().unwrap();
    harness::click_at(ui, harness::center(&element(ui, label)), true);
}
fn element(ui: &MainWindow, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(ui, label)
        .find(|element| {
            !matches!(label, "Order price" | "Order quantity")
                || element.accessible_role() == Some(AccessibleRole::TextInput)
        })
        .unwrap_or_else(|| panic!("missing {label}"))
}

fn snapshot(ui: &MainWindow, name: &str) {
    let Some(directory) = std::env::var_os("VOIDVIEW_MARKET_INVENTORY_SCREENSHOTS") else {
        return;
    };
    let image = ui.window().take_snapshot().unwrap();
    harness::write_png(&image, &std::path::Path::new(&directory).join(name));
}

fn type_text(ui: &MainWindow, text: &str) {
    for c in text.chars() {
        let text = slint::SharedString::from(c.to_string());
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
}

/// Replaces what a text field holds with `text`, through the keyboard.
fn retype(ui: &MainWindow, label: &str, text: &str) {
    click(ui, label);
    press(ui, Key::End);
    for _ in 0..16 {
        press(ui, Key::Backspace);
    }
    type_text(ui, text);
}

fn exists(ui: &MainWindow, label: &str) -> bool {
    ui.window().take_snapshot().unwrap();
    ElementHandle::find_by_accessible_label(ui, label)
        .next()
        .is_some()
}

#[test]
fn inventory_orders_retry_trade_focus_and_publish_use_pointer_and_keyboard() {
    harness::set_headless_platform(false);
    let requests = Arc::new(Requests::default());
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_game_rows_at(
                [(BRATON_PATH, BRATON), (PARIS_PATH, PARIS)]
                    .map(|(path, name)| CollectionRow {
                        id: path.into(),
                        name: name.into(),
                        quantity: 5,
                        equipped: Some(0),
                        ..Default::default()
                    })
                    .to_vec(),
                "2026-12-05T08:00:00Z",
            )
            .with_market_transport(Transport(Arc::clone(&requests))),
    );
    use runtime::market::MarketBackend;
    fake.secrets()
        .store(&runtime::Secret::new("fixture-token"))
        .unwrap();
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Market,
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.show().unwrap();
    ui.window().set_size(PhysicalSize::new(1280, 800));
    runtime.dispatch(CollectionIntent::RefreshInventory);

    wait(&shell, || {
        ui.get_selling_rows().row_count() == 2 && ui.get_selling_can_retry_orders()
    });
    click(ui, "Safe to list");
    assert_eq!(ui.get_selling_rows().row_count(), 0);
    assert!(!exists(ui, "No matching items."));
    assert!(ui.get_selling_stock_status().starts_with("Stock unknown"));
    assert_eq!(ui.get_selling_totals(), "Stock totals unavailable");
    assert_eq!(ui.get_selling_page_label(), "Stock unverified");
    shell.pump();
    assert_eq!(requests.order_reads.load(Ordering::SeqCst), 1);
    snapshot(ui, "01-stock-unknown-retry.png");
    let gate = requests.gate.close();
    click(ui, "Retry account orders");
    assert!(ui.get_selling_stock_status().starts_with("Loading"));
    assert!(!exists(ui, "Retry account orders"));
    drop(gate);
    wait(&shell, || {
        ui.get_selling_rows().row_count() == 2 && ui.get_selling_stock_status().is_empty()
    });
    assert_eq!(requests.order_reads.load(Ordering::SeqCst), 2);
    click(ui, "Search selling items");
    type_text(ui, "unmatched");
    wait(&shell, || ui.get_selling_rows().row_count() == 0);
    assert!(exists(ui, "No matching items."));
    assert!(ui.get_selling_stock_status().is_empty());
    assert_eq!(ui.get_selling_page_label(), "0 items");
    click(ui, "Clear search");
    wait(&shell, || ui.get_selling_rows().row_count() == 2);

    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.6 });
    ui.window().set_size(PhysicalSize::new(1440, 896));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    click(ui, "Buy listings for Braton Prime Blueprint");
    assert!(ui.get_public_listings_open());
    click(ui, "‹ Back");
    ui.window().take_snapshot().unwrap();
    press(ui, Key::Return);
    assert!(ui.get_public_listings_open());
    assert_eq!(ui.get_public_listings_title(), BRATON);
    click(ui, "‹ Back");

    click(ui, "Filters");
    assert!(exists(ui, "Rank filter"));
    click(
        ui,
        "Selling items. Use arrow keys, Page Up, Page Down, Home and End to scroll",
    );
    press(ui, Key::End);
    ui.window().take_snapshot().unwrap();
    click(ui, "Filters");
    assert!(!exists(ui, "Rank filter"));
    // Selling starts at the card's Sell pill; there is no Trade button or in-page panel.
    assert!(!exists(ui, "Trade Paris Prime Blueprint"));
    assert!(!exists(ui, "Edit listing Paris Prime Blueprint"));
    assert!(exists(ui, "Paris Prime Blueprint: 5 to list"));
    click(ui, "Sell listings for Paris Prime Blueprint");
    wait(&shell, || {
        ui.get_public_listings_status() == "Current listings"
            && ui.get_public_listings_price() != ""
    });
    assert!(!ui.get_public_listings_order_buy());
    assert_eq!(ui.get_public_listings_title(), PARIS);

    // Posting without a price is refused before anything is sent.
    retype(ui, "Order price", "");
    assert!(!ui.get_public_listings_can_post());
    assert_eq!(requests.creates.lock().unwrap().len(), 0);
    snapshot(ui, "02-composer-sell-900-scale-1-6.png");

    // A hidden sell goes out once, and the card's stock follows.
    retype(ui, "Order price", "13");
    retype(ui, "Order quantity", "2");
    click(ui, "Hidden");
    let gate = requests.gate.close();
    click(ui, "Post order");
    click(ui, "Post order");
    drop(gate);
    wait(&shell, || {
        ui.get_public_listings_order_result()
            .starts_with("Posted Want to Sell")
    });
    let expected =
        json!({"itemId":"fixture-paris","type":"sell","platinum":13,"quantity":2,"visible":false});
    assert_eq!(*requests.creates.lock().unwrap(), vec![expected]);
    assert!(ui.get_public_listings_order_result().contains("Hidden"));
    assert!(!ui.get_public_listings_open());
    wait(&shell, || {
        ui.get_selling_rows()
            .iter()
            .any(|row| row.name == PARIS && row.stock == "3 to list")
    });
    assert!(
        ui.get_selling_rows()
            .iter()
            .any(|row| row.name == PARIS && row.order_summary == "Hidden Sell 2 × 13p ›"),
        "the listing badge opens My orders instead of an inline editor"
    );
    ui.set_market_order_search("unrelated".into());
    ui.set_market_order_side(2);
    ui.set_market_order_visibility(1);
    ui.set_market_order_page(5);
    click(ui, &format!("View orders for {PARIS}"));
    assert!(ui.get_market_show_orders(), "badge did not open My orders");
    assert_eq!(ui.get_market_order_search(), PARIS);
    assert_eq!(ui.get_market_order_side(), 0);
    assert_eq!(ui.get_market_order_visibility(), 0);
    assert_eq!(ui.get_market_selected_order(), "fixture-created");
    wait(&shell, || {
        ui.get_market_show_orders() && ui.get_market_orders().iter().any(|row| row.name == PARIS)
    });
    let order = ui
        .get_market_orders()
        .iter()
        .find(|row| row.name == PARIS)
        .unwrap();
    assert_eq!(
        (
            order.id.as_str(),
            order.quantity,
            order.platinum,
            order.visible
        ),
        ("fixture-created", 2, 13, false)
    );
    // Both sides of the same item remain visible without choosing an editor.
    let mut buy = requests.created.lock().unwrap()[0].clone();
    buy["id"] = json!("fixture-buy");
    buy["type"] = json!("buy");
    buy["visible"] = json!(true);
    requests.created.lock().unwrap().push(buy);
    click(ui, "Refresh orders");
    wait(&shell, || ui.get_market_orders().row_count() == 2);
    click(ui, "Inventory");
    wait(&shell, || {
        ui.get_selling_rows()
            .iter()
            .any(|row| row.name == PARIS && row.order_summary == "2 orders ›")
    });
    click(ui, &format!("View orders for {PARIS}"));
    assert_eq!(ui.get_market_order_search(), PARIS);
    assert_eq!(ui.get_market_selected_order(), "");
    assert_eq!(ui.get_market_orders().row_count(), 2);
    requests.created.lock().unwrap().pop();
    click(ui, "Refresh orders");
    wait(&shell, || ui.get_market_orders().row_count() == 1);
    click(ui, "Inventory");

    // A rejected write leaves the draft in the form and nothing to reconcile.
    click(ui, "Sell listings for Paris Prime Blueprint");
    wait(&shell, || {
        ui.get_public_listings_status() == "Current listings"
            && ui.get_public_listings_price() != ""
    });
    retype(ui, "Order price", "18");
    retype(ui, "Order quantity", "1");
    click(ui, "Post order");
    wait(&shell, || {
        ui.get_public_listings_order_result()
            .starts_with("Order failed")
    });
    assert!(ui.get_public_listings_open());
    assert_eq!(ui.get_public_listings_price(), "18");
    assert_eq!(ui.get_public_listings_quantity(), "1");
    snapshot(ui, "03-rejection-retains-draft.png");
    let market = runtime.snapshot().slices.market;
    assert!(market.fetched_at.is_some());
    assert!(
        market
            .orders
            .iter()
            .any(|order| order.order_id == "fixture-created")
    );

    // A pending manual write survives an access change and still requires reconciliation.
    wait(&shell, || ui.get_public_listings_can_post());
    let gate = requests.gate.close();
    click(ui, "Post order");
    wait(&shell, || requests.creates.lock().unwrap().len() == 3);
    runtime.dispatch(runtime::access::AccessIntent::SetAccessMode(
        AccessMode::Companion,
    ));
    wait(&shell, || {
        shell.slices().setup.mode == AccessMode::Companion && !ui.get_public_listings_open()
    });
    drop(gate);
    click(ui, "Buy");
    ui.set_market_buy_query("paris prime blueprint".into());
    ui.invoke_market_buy_search("paris prime blueprint".into());
    wait(&shell, || ui.get_market_buy_items().row_count() == 1);
    assert_eq!(ui.invoke_market_buy_open(0), "");
    wait(&shell, || {
        ui.get_public_listings_status() == "Current listings"
    });
    click(ui, "Want to Sell");
    retype(ui, "Order price", "18");
    wait(&shell, || {
        ui.get_public_listings_order_message()
            .contains("Refresh account orders")
    });
    assert!(!ui.get_public_listings_can_post());
    assert_eq!(requests.creates.lock().unwrap().len(), 3);
    click(ui, "‹ Back");
    click(ui, "My orders");
    requests.fail_next_read.store(true, Ordering::SeqCst);
    click(ui, "Refresh orders");
    wait(&shell, || ui.get_market_result().starts_with("Failed:"));

    // A failed refresh must not permit a second sell.
    click(ui, "Buy");
    ui.set_market_buy_query("paris prime blueprint".into());
    ui.invoke_market_buy_search("paris prime blueprint".into());
    wait(&shell, || ui.get_market_buy_items().row_count() == 1);
    assert_eq!(ui.invoke_market_buy_open(0), "");
    wait(&shell, || {
        ui.get_public_listings_status() == "Current listings"
    });
    click(ui, "Want to Sell");
    retype(ui, "Order price", "18");
    assert!(!ui.get_public_listings_can_post());
    assert!(
        ui.get_public_listings_order_message()
            .contains("Refresh account orders")
    );
    click(ui, "‹ Back");
    click(ui, "My orders");
    click(ui, "Refresh orders");
    wait(&shell, || ui.get_market_result() == "Completed.");
    assert_eq!(
        requests.creates.lock().unwrap().len(),
        3,
        "reconciliation must not replay the write"
    );
    click(ui, "Buy");
    assert_eq!(ui.invoke_market_buy_open(0), "");
    wait(&shell, || {
        ui.get_public_listings_status() == "Current listings"
    });
    click(ui, "Want to Sell");
    retype(ui, "Order price", "18");
    wait(&shell, || ui.get_public_listings_can_post());
    snapshot(ui, "04-reconciled-uncertain-publish.png");
}

thread_local! {
    static REFRESH_SHELL: std::cell::RefCell<Option<Shell>> = const { std::cell::RefCell::new(None) };
}

fn on_refresh_ui<T: Send + 'static>(f: impl FnOnce(&Shell) -> T + Send + 'static) -> T {
    let (send, receive) = std::sync::mpsc::channel();
    slint::invoke_from_event_loop(move || {
        REFRESH_SHELL.with(|shell| send.send(f(shell.borrow().as_ref().unwrap())).unwrap());
    })
    .unwrap();
    receive
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap()
}

fn exercise_saved_inventory() {
    on_refresh_ui(|shell| {
        let ui = shell.window();
        ui.invoke_selling_search("unmatched".into());
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while on_refresh_ui(|shell| shell.window().get_selling_rows().row_count()) != 0 {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    on_refresh_ui(|shell| shell.window().invoke_selling_search("Braton".into()));
    while !on_refresh_ui(|shell| {
        shell
            .window()
            .get_selling_rows()
            .iter()
            .any(|row| row.name == BRATON && row.count == "2" && !row.listing_source.is_empty())
    }) {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    on_refresh_ui(|shell| {
        let ui = shell.window();
        let row = ui.get_selling_rows().row_data(0).unwrap();
        ui.invoke_selling_favorite(row.id.clone());
        ui.invoke_selling_inventory_filter(6, 1);
        assert_eq!(ui.get_selling_rows().row_count(), 1);
        ui.invoke_selling_set_sort(1);
        ui.invoke_public_listings_inventory(row.id, false);
        assert!(ui.get_public_listings_open());
        assert_eq!(ui.get_public_listings_title(), BRATON);
        ui.set_public_listings_price("17".into());
        ui.set_public_listings_quantity("2".into());
        ui.invoke_public_listings_fields_edited();
        assert_eq!(ui.get_public_listings_price(), "17");
        assert_eq!(ui.get_public_listings_quantity(), "2");
    });
}

fn assert_saved_draft() {
    assert_eq!(
        on_refresh_ui(|shell| shell.window().get_page()),
        Page::Market.index() as i32
    );
    assert!(on_refresh_ui(|shell| shell
        .window()
        .get_public_listings_open()));
    assert_eq!(
        on_refresh_ui(|shell| shell.window().get_public_listings_price().to_string()),
        "17"
    );
    assert_eq!(
        on_refresh_ui(|shell| shell.window().get_public_listings_quantity().to_string()),
        "2"
    );
}

#[test]
fn open_inventory_updates_after_held_reads_without_navigation() {
    if !super::in_subprocess(
        "market_inventory::open_inventory_updates_after_held_reads_without_navigation",
    ) {
        return;
    }
    harness::set_headless_platform(true);
    let row = |quantity| CollectionRow {
        id: BRATON_PATH.into(),
        name: BRATON.into(),
        quantity,
        equipped: Some(0),
        ..Default::default()
    };
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_game_rows_at(vec![row(5)], "2026-12-05T08:00:00Z")
            .with_market_transport(Transport(Arc::new(Requests::default()))),
    );
    fake.hold_inventory(true);
    let runtime = Runtime::start(fake.backends()).unwrap();
    runtime.dispatch(CollectionIntent::RefreshInventory);
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Market,
            ..Default::default()
        },
    )
    .unwrap();
    shell.window().show().unwrap();
    REFRESH_SHELL.with(|slot| *slot.borrow_mut() = Some(shell));
    let driver_runtime = runtime.clone();
    let driver = std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let wait_for = |check: fn(&Shell) -> bool| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
                while !on_refresh_ui(check) {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "inventory update did not arrive"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(3));
                }
            };
            wait_for(|shell| {
                shell.slices().collection.inventory == runtime::collection::RefreshState::Running
            });
            assert_eq!(
                on_refresh_ui(|shell| shell.window().get_selling_rows().row_count()),
                0
            );
            assert_eq!(
                on_refresh_ui(|shell| shell.window().get_page()),
                Page::Market.index() as i32
            );
            fake.hold_inventory(false);
            wait_for(|shell| {
                shell
                    .window()
                    .get_selling_rows()
                    .iter()
                    .any(|row| row.name == BRATON && row.count == "5")
            });
            fake.set_game_read(vec![row(2)].into());
            fake.hold_inventory(true);
            driver_runtime.dispatch(CollectionIntent::RefreshInventory);
            wait_for(|shell| {
                shell.slices().collection.inventory == runtime::collection::RefreshState::Running
            });
            assert!(on_refresh_ui(|shell| shell
                .window()
                .get_selling_rows()
                .iter()
                .any(|row| row.name == BRATON && row.count == "5")));
            fake.hold_inventory(false);
            wait_for(|shell| {
                shell
                    .window()
                    .get_selling_rows()
                    .iter()
                    .any(|row| row.name == BRATON && row.count == "2")
            });
            fake.set_game_read(vec![row(3)].into());
            fake.hold_inventory(true);
            assert!(
                fake.monitor_sinks()
                    .pop()
                    .unwrap()
                    .send(runtime::Observation::InventorySynced)
            );
            wait_for(|shell| {
                shell.slices().collection.inventory == runtime::collection::RefreshState::Running
                    && !shell.slices().selling.inventory_verified
            });
            exercise_saved_inventory();
            fake.hold_inventory(false);
            wait_for(|shell| {
                shell
                    .window()
                    .get_selling_rows()
                    .iter()
                    .any(|row| row.name == BRATON && row.count == "3")
            });
            assert_saved_draft();
        }));
        let _ = slint::quit_event_loop();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    });
    slint::run_event_loop().unwrap();
    driver.join().unwrap();
    runtime.shutdown();
}
