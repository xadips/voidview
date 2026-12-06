use serde_json::{Value, json};
use std::fs::File;
use std::io::BufWriter;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use i_slint_backend_testing::{
    AccessibleRole, ElementHandle, TestingBackend, TestingBackendOptions,
};
use runtime::Runtime;
use runtime::access::{AccessMode, PersistedSetup, Preferences};
use runtime::collection::{CollectionIntent, CollectionRow};
use runtime::fake::FakeBackend;
use slint::platform::{Key, PointerEventButton, WindowEvent};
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
    order_reads: AtomicUsize,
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
                if self.0.order_reads.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(MarketError::Unreachable);
                }
                std::thread::sleep(Duration::from_millis(100));
                return Ok(MarketResponse {
                    status: 200,
                    authorization: None,
                    body: json!({"data": *self.0.created.lock().unwrap()})
                        .to_string()
                        .into_bytes(),
                });
            }
            (Method::Get, "/v2/orders/itemId/fixture-part" | "/v2/orders/itemId/fixture-paris") => {
                assert!(request.token.is_none());
                r#"{"data":[
                    {"id":"fixture-seller","type":"sell","platinum":14,"quantity":6,"perTrade":1,"visible":true,"user":{"status":"ingame"}},
                    {"id":"fixture-buyer","type":"buy","platinum":5,"quantity":4,"perTrade":1,"visible":true,"user":{"status":"online"}}
                ]}"#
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
                std::thread::sleep(Duration::from_millis(300));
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
fn wait(shell: &Shell, done: impl Fn() -> bool) {
    let start = Instant::now();
    loop {
        shell.pump();
        if done() {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[track_caller]
fn element(ui: &MainWindow, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(ui, label)
        .find(|element| {
            !matches!(label, "Price per trade" | "Units to list")
                || element.accessible_role() == Some(AccessibleRole::TextInput)
        })
        .unwrap_or_else(|| panic!("missing {label}"))
}

fn click(ui: &MainWindow, label: &str) {
    ui.window().take_snapshot().unwrap();
    let item = element(ui, label);
    let mut position = item.absolute_position();
    let size = item.size();
    position.x += size.width / 2.0;
    position.y += size.height / 2.0;
    println!("click {label:?} at {:?}, size {:?}", position, size);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

fn press(ui: &MainWindow, key: Key) {
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
}

fn snapshot(ui: &MainWindow, name: &str) {
    let Some(directory) = std::env::var_os("VOIDVIEW_MARKET_INVENTORY_SCREENSHOTS") else {
        return;
    };
    let image = ui.window().take_snapshot().unwrap();
    let directory = std::path::Path::new(&directory);
    std::fs::create_dir_all(directory).unwrap();
    let mut encoder = png::Encoder::new(
        BufWriter::new(File::create(directory.join(name)).unwrap()),
        image.width(),
        image.height(),
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(image.as_bytes())
        .unwrap();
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

fn exists(ui: &MainWindow, label: &str) -> bool {
    ui.window().take_snapshot().unwrap();
    ElementHandle::find_by_accessible_label(ui, label)
        .next()
        .is_some()
}

#[test]
fn inventory_orders_retry_trade_focus_and_publish_use_pointer_and_keyboard() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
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
    click(ui, "Retry account orders");
    assert!(ui.get_selling_stock_status().starts_with("Loading"));
    assert!(!exists(ui, "Retry account orders"));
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
    click(ui, "Trade Paris Prime Blueprint");
    assert!(!exists(ui, "Rank filter"), "compact trade folds filters");
    click(ui, "List for sale");
    ui.window().take_snapshot().unwrap();
    for label in [
        "Close trade panel",
        "Cancel listing draft",
        "Publish sell order",
    ] {
        let item = element(ui, label);
        let pos = item.absolute_position();
        let size = item.size();
        assert!(
            pos.x >= 0.0
                && pos.y >= 0.0
                && pos.x + size.width <= 900.0
                && pos.y + size.height <= 533.0,
            "{label}: {pos:?} {size:?}"
        );
    }
    type_text(ui, "7");
    assert_eq!(
        ui.get_selling_trade_price(),
        "7",
        "price takes initial focus"
    );
    click(ui, "Filters");
    assert!(!exists(ui, "Rank filter"));
    assert!(ui.get_selling_trade_composing());
    assert_eq!(ui.get_selling_trade_price(), "7");
    ui.window().set_size(PhysicalSize::new(2048, 1280));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(1280.0, 800.0),
    });
    click(ui, "Filters");
    assert!(exists(ui, "Rank filter"));
    ui.window().set_size(PhysicalSize::new(1440, 896));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    ui.window().take_snapshot().unwrap();
    assert!(!exists(ui, "Rank filter"));
    assert!(ui.get_selling_trade_composing());
    assert_eq!(ui.get_selling_trade_price(), "7");
    click(ui, "Price per trade");
    press(ui, Key::Escape);
    assert!(!ui.get_selling_trade_composing());
    assert_eq!(ui.get_selling_trade_id(), PARIS_PATH);
    ui.window().take_snapshot().unwrap();
    press(ui, Key::Return);
    assert!(
        ui.get_selling_trade_id().is_empty(),
        "focus returned to the Trade panel's Close control"
    );
    click(ui, "Trade Paris Prime Blueprint");
    click(ui, "List for sale");
    click(ui, "Cancel listing draft");
    assert!(!ui.get_selling_trade_composing());
    click(ui, "List for sale");
    assert!(ui.get_selling_trade_price().is_empty());

    click(ui, "Open buy listings");
    assert!(ui.get_public_listings_open());
    assert!(ui.get_public_listings_buy());
    assert_eq!(ui.get_public_listings_title(), PARIS);
    click(ui, "Show sell listings");
    click(ui, "‹ Back");
    ui.window().take_snapshot().unwrap();
    press(ui, Key::Return);
    assert!(ui.get_public_listings_open());
    assert!(
        ui.get_public_listings_buy(),
        "the original Trade Buy control regained focus"
    );
    assert_eq!(ui.get_public_listings_title(), PARIS);
    press(ui, Key::Escape);

    click(ui, "Publish sell order");
    assert_eq!(requests.creates.lock().unwrap().len(), 0);
    assert!(ui.get_selling_trade_validation().contains("positive price"));
    click(ui, "Price per trade");
    type_text(ui, "13");
    click(ui, "Units to list");
    press(ui, Key::End);
    press(ui, Key::Backspace);
    type_text(ui, "2");
    press(ui, Key::Tab);
    type_text(ui, " ");
    assert!(!ui.get_selling_trade_visible());
    assert!(ui.get_selling_trade_validation().is_empty());
    assert!(!exists(
        ui,
        "Enter a positive price and quantity within market limits."
    ));
    snapshot(ui, "02-labelled-composer-900-scale-1-6.png");

    click(ui, "Publish sell order");
    assert!(ui.get_selling_trade_pending());
    click(ui, "Publish sell order");
    wait(&shell, || {
        ui.get_selling_trade_complete() && !ui.get_selling_trade_pending()
    });
    let expected =
        json!({"itemId":"fixture-paris","type":"sell","platinum":13,"quantity":2,"visible":false});
    assert_eq!(*requests.creates.lock().unwrap(), vec![expected]);
    assert!(!ui.get_selling_trade_composing());
    assert!(!exists(ui, "Publish sell order"));
    assert!(ui.get_selling_trade_price().is_empty());
    assert!(
        ui.get_selling_trade_feedback()
            .contains("Listed 2 units of Paris Prime Blueprint")
    );
    assert!(ui.get_selling_trade_feedback().contains("Hidden"));
    assert!(
        ui.get_selling_rows()
            .iter()
            .any(|row| row.name == PARIS && row.stock == "3 to list")
    );
    snapshot(ui, "03-acknowledged-listing-900-scale-1-6.png");

    click(ui, "Edit created listing");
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
    assert_eq!(requests.creates.lock().unwrap().len(), 1);
    click(ui, "Inventory");

    click(ui, "List more");
    assert!(ui.get_selling_trade_price().is_empty());
    ui.window().take_snapshot().unwrap();
    type_text(ui, "18");
    click(ui, "Publish sell order");
    wait(&shell, || {
        ui.get_selling_trade_feedback()
            .starts_with("Listing failed")
    });
    assert_eq!(ui.get_selling_trade_price(), "18");
    assert_eq!(ui.get_selling_trade_quantity(), "1");
    assert!(ui.get_selling_trade_composing());
    snapshot(ui, "04-rejection-retains-draft.png");
    let market = runtime.snapshot().slices.market;
    assert!(market.fetched_at.is_some());
    assert!(
        market
            .orders
            .iter()
            .any(|order| order.order_id == "fixture-created")
    );

    wait(&shell, || ui.get_selling_trade_can_create());
    click(ui, "Publish sell order");
    wait(&shell, || {
        ui.get_selling_trade_feedback()
            .starts_with("Publish outcome unknown")
    });
    assert!(!ui.get_selling_trade_composing());
    assert!(!exists(ui, "Publish sell order"));
    assert!(!exists(ui, "List more"));
    assert!(!exists(ui, "List for sale"));
    assert_eq!(requests.creates.lock().unwrap().len(), 3);
    click(ui, "Retry account orders");
    wait(&shell, || ui.get_selling_trade_can_create());
    assert_eq!(
        requests.creates.lock().unwrap().len(),
        3,
        "reconciliation is a read, not a replay"
    );
    assert!(!ui.get_selling_trade_composing());
    snapshot(ui, "05-reconciled-uncertain-publish.png");
}
