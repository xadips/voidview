use std::fs::File;
use std::io::BufWriter;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use i_slint_backend_testing::{ElementHandle, TestingBackend, TestingBackendOptions};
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

const PATH: &str = "/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint";
const NAME: &str = "Braton Prime Blueprint";

#[derive(Default)]
struct Requests {
    books: AtomicUsize,
    writes: AtomicUsize,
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
                r#"{"data":[{"id":"fixture-part","slug":"braton_prime_blueprint","gameRef":"/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint","bulkTradable":true,"i18n":{"en":{"name":"Braton Prime Blueprint"}}}]}"#
            }
            (Method::Get, "/v2/me") => "{}",
            (Method::Get, "/v2/orders/my") => {
                r#"{"data":[{"id":"fixture-own","itemId":"fixture-part","type":"sell","platinum":9,"quantity":1,"perTrade":1,"visible":true}]}"#
            }
            (Method::Get, "/v2/orders/itemId/fixture-part") => {
                assert!(request.token.is_none());
                if self.0.books.fetch_add(1, Ordering::SeqCst) == 1 {
                    return Err(MarketError::Unreachable);
                }
                r#"{"data":[
                    {"id":"fixture-own","type":"sell","platinum":9,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online"}},
                    {"id":"fixture-seller","type":"sell","platinum":14,"quantity":6,"perTrade":3,"visible":true,"user":{"status":"ingame"}},
                    {"id":"fixture-offline","type":"sell","platinum":1,"quantity":2,"perTrade":1,"visible":true,"user":{"status":"offline"}},
                    {"id":"fixture-hidden","type":"sell","platinum":1,"quantity":2,"perTrade":1,"visible":false,"user":{"status":"online"}},
                    {"id":"fixture-buyer","type":"buy","platinum":5,"quantity":4,"perTrade":2,"visible":true,"user":{"status":"online"}}
                ]}"#
            }
            (Method::Get, _) => return Err(MarketError::Unreachable),
            _ => {
                self.0.writes.fetch_add(1, Ordering::SeqCst);
                return Err(MarketError::Unreachable);
            }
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
        .next()
        .unwrap_or_else(|| panic!("missing {label}"))
}

fn click(ui: &MainWindow, label: &str) {
    ui.window().take_snapshot().unwrap();
    let item = element(ui, label);
    let mut position = item.absolute_position();
    let size = item.size();
    position.x += size.width / 2.0;
    position.y += size.height / 2.0;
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
    if std::env::var_os("VOIDVIEW_TEST_SCREENSHOTS").is_none() {
        return;
    }
    let image = ui.window().take_snapshot().unwrap();
    let directory = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-tests");
    std::fs::create_dir_all(&directory).unwrap();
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

#[test]
fn public_listings_open_from_inventory_and_orders_and_keep_prior_book_on_failure() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let requests = Arc::new(Requests::default());
    let fake = FakeBackend::new()
        .with_setup(PersistedSetup {
            mode: AccessMode::Full,
            preferences: Preferences::default(),
        })
        .with_game_rows(vec![CollectionRow {
            id: PATH.into(),
            name: NAME.into(),
            quantity: 2,
            ..Default::default()
        }])
        .with_market_transport(Transport(Arc::clone(&requests)));
    let runtime = Runtime::start(Arc::new(fake).backends()).unwrap();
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
    ui.window().set_size(PhysicalSize::new(900, 560));
    runtime.dispatch(CollectionIntent::RefreshInventory);
    wait(&shell, || ui.get_selling_rows().row_count() == 1);
    assert!(!ui.get_market_linked());

    let buy_trigger = format!("Buy listings for {NAME}");
    click(ui, &buy_trigger);
    assert!(ui.get_public_listings_open());
    assert_eq!(ui.get_public_listings_status(), "Loading listings…");
    wait(&shell, || {
        ui.get_public_listings_status() == "Current listings"
    });
    assert_eq!(ui.get_public_listings_title(), NAME);
    assert_eq!(
        ui.get_public_listings_url(),
        "https://warframe.market/items/braton_prime_blueprint"
    );
    assert_eq!(ui.get_public_listings_sells().row_count(), 2);
    assert_eq!(
        ui.get_public_listings_sells().row_data(0).unwrap().trade,
        "14p / 3"
    );
    ui.window().take_snapshot().unwrap();
    element(ui, "2.50p / unit · 5p / 2 · 4 in stock · Online");

    click(ui, "Show sell listings");
    ui.window().take_snapshot().unwrap();
    assert_eq!(
        ui.get_public_listings_sells().row_data(0).unwrap().unit,
        "≈4.67p / unit"
    );
    element(ui, "≈4.67p / unit · 14p / 3 · 6 in stock · In game");
    assert_eq!(requests.books.load(Ordering::SeqCst), 1);

    click(ui, "Refresh listings");
    wait(&shell, || {
        ui.get_public_listings_status() == "Stale listings"
    });
    assert_eq!(ui.get_public_listings_sells().row_count(), 2);
    assert!(ui.get_public_listings_age().starts_with("Fetched "));
    press(ui, Key::Escape);
    assert!(!ui.get_public_listings_open());
    ui.window().take_snapshot().unwrap();
    press(ui, Key::Return);
    assert!(
        ui.get_public_listings_open(),
        "original Inventory button regained focus"
    );
    click(ui, "‹ Back");
    assert!(!ui.get_public_listings_open());

    ui.set_market_show_orders(true);
    wait(&shell, || !ui.get_market_busy());
    ui.set_market_token("fixture-token".into());
    ui.invoke_market_action(ui::MarketAction::LinkToken);
    wait(&shell, || {
        ui.get_market_linked() && ui.get_market_orders().row_count() == 1
    });
    ui.window().take_snapshot().unwrap();
    snapshot(ui, "market-listings-linked-orders-900.png");
    let compare = format!("Compare listings for {NAME}");
    click(ui, &compare);
    assert!(ui.get_public_listings_open());
    wait(&shell, || ui.get_public_listings_sells().row_count() == 1);
    assert!(ui.get_public_listings_other_traders());
    assert_eq!(
        ui.get_public_listings_sells().row_data(0).unwrap().unit,
        "≈4.67p / unit"
    );
    snapshot(ui, "market-listings-compare-900.png");
    ui.window().set_size(PhysicalSize::new(1280, 800));
    snapshot(ui, "market-listings-compare-1280.png");
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.6 });
    ui.window().set_size(PhysicalSize::new(1440, 896));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    ui.window().take_snapshot().unwrap();
    snapshot(ui, "market-listings-compare-900-scale-1-6.png");
    click(ui, "‹ Back");
    ui.window().take_snapshot().unwrap();
    press(ui, Key::Return);
    assert!(
        ui.get_public_listings_open(),
        "original Compare button regained focus"
    );
    assert_eq!(requests.writes.load(Ordering::SeqCst), 0);
    ui.hide().unwrap();
}
