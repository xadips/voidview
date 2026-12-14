use crate::harness;
use crate::harness::{click, element, press, wait};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use i_slint_backend_testing::ElementHandle;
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
            (Method::Get, "/v1/items/braton_prime_blueprint/statistics") => {
                assert!(request.token.is_none());
                r#"{"payload":{"statistics_closed":{"48hours":[{"datetime":"2025-01-01T00:00:00Z","median":10,"moving_avg":11,"min_price":8,"max_price":15,"volume":4},{"datetime":"2025-01-01T03:00:00Z","median":14,"moving_avg":12,"min_price":7,"max_price":18,"volume":8}],"90days":[{"datetime":"2024-12-01T00:00:00Z","median":12,"moving_avg":11,"min_price":9,"max_price":15,"volume":20}]}}}"#
            }
            (Method::Get, "/v2/me") => "{}",
            (Method::Get, "/v2/orders/my") => {
                r#"{"data":[{"id":"fixture-own","itemId":"fixture-part","type":"sell","platinum":9,"quantity":1,"perTrade":1,"visible":true}]}"#
            }
            (Method::Get, "/v2/orders/itemId/fixture-part/top") => {
                assert!(request.token.is_none());
                if self.0.books.fetch_add(1, Ordering::SeqCst) == 1 {
                    return Err(MarketError::Unreachable);
                }
                r#"{"data":{"sell":[{"id":"fixture-own","type":"sell","platinum":9,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online"}},{"id":"fixture-seller","type":"sell","platinum":14,"quantity":6,"perTrade":3,"visible":true,"user":{"status":"ingame"}},{"id":"fixture-offline","type":"sell","platinum":1,"quantity":2,"perTrade":1,"visible":true,"user":{"status":"offline"}},{"id":"fixture-hidden","type":"sell","platinum":1,"quantity":2,"perTrade":1,"visible":false,"user":{"status":"online"}}],"buy":[{"id":"fixture-buyer","type":"buy","platinum":5,"quantity":4,"perTrade":2,"visible":true,"user":{"status":"online"}}]}}"#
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
fn snapshot(ui: &MainWindow, name: &str) {
    if std::env::var_os("VOIDVIEW_TEST_SCREENSHOTS").is_none() {
        return;
    }
    let image = ui.window().take_snapshot().unwrap();
    let directory = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-tests");
    harness::write_png(&image, &directory.join(name));
}

#[test]
fn public_listings_open_from_inventory_and_orders_and_keep_prior_book_on_failure() {
    harness::set_headless_platform(false);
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

/// The longest trader name the market parser accepts (40 ASCII bytes).
const LONG_TRADER: &str = "Fixture_Long_Trader_Name_Of_Forty_Chars1";

/// Four sell listings whose stock, price and trader text differ in length.
struct ColumnsTransport;

impl MarketTransport for ColumnsTransport {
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
            (Method::Get, "/v2/orders/my") => r#"{"data":[]}"#,
            (Method::Get, "/v2/orders/itemId/fixture-part/top") => {
                r#"{"data":{"sell":[{"id":"s1","type":"sell","platinum":12,"quantity":6,"perTrade":1,"visible":true,"user":{"status":"ingame","ingameName":"Fixture_Seller"}},{"id":"s2","type":"sell","platinum":14,"quantity":42,"perTrade":3,"visible":true,"user":{"status":"online","ingameName":"bechee8"}},{"id":"s3","type":"sell","platinum":1000,"quantity":1002,"perTrade":6,"visible":true,"user":{"status":"ingame","ingameName":"Fixture.Third"}},{"id":"s4","type":"sell","platinum":14,"quantity":3,"perTrade":3,"visible":true,"user":{"status":"ingame","ingameName":"Fixture_Long_Trader_Name_Of_Forty_Chars1"}}],"buy":[]}}"#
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

/// The left and right edges of the `id` cell in each listing row, in row order.
#[track_caller]
fn cell_edges(ui: &MainWindow, id: &str) -> Vec<(f32, f32)> {
    ElementHandle::find_by_element_id(ui, &format!("MarketListingsPanel::{id}"))
        .map(|cell| {
            let left = cell.absolute_position().x;
            (left, left + cell.size().width)
        })
        .collect()
}

/// Asserts that every value matches the first to within half a logical pixel.
#[track_caller]
fn assert_aligned(name: &str, values: &[f32]) {
    assert!(values.len() >= 2, "{name} has values to compare");
    for value in values {
        assert!(
            (value - values[0]).abs() <= 0.5,
            "{name} is not aligned: {values:?}"
        );
    }
}

#[test]
fn public_listing_columns_line_up_across_rows() {
    if !super::in_subprocess("market_listings::public_listing_columns_line_up_across_rows") {
        return;
    }
    harness::set_headless_platform(false);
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
        .with_market_transport(ColumnsTransport);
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
    runtime.dispatch(CollectionIntent::RefreshInventory);
    wait(&shell, || ui.get_selling_rows().row_count() == 1);

    click(ui, &format!("Sell listings for {NAME}"));
    wait(&shell, || {
        ui.get_public_listings_status() == "Current listings"
            && ui.get_public_listings_sells().row_count() == 4
    });
    let sells = ui.get_public_listings_sells();
    let stocks: Vec<String> = sells.iter().map(|row| row.stock.to_string()).collect();
    assert!(stocks.iter().any(|stock| stock == "6 in stock"));
    assert!(stocks.iter().any(|stock| stock == "1002 in stock"));

    // The presence colour is chosen in Rust: 2 is In game (#7fc98f), 1 is Online (timer accent).
    let presence_of = |trader: &str| {
        sells
            .iter()
            .find(|row| row.trader.as_str() == trader)
            .unwrap_or_else(|| panic!("no listing from {trader}"))
            .presence_status
    };
    assert_eq!(presence_of("Fixture_Seller"), 2);
    assert_eq!(presence_of("bechee8"), 1);
    assert_eq!(presence_of("Fixture.Third"), 2);
    assert_eq!(presence_of(LONG_TRADER), 2);
    assert_eq!(LONG_TRADER.len(), 40);

    for (size, name) in [
        (
            PhysicalSize::new(900, 560),
            "market-listings-columns-900.png",
        ),
        (
            PhysicalSize::new(1280, 800),
            "market-listings-columns-1280.png",
        ),
    ] {
        ui.window().set_size(size);
        ui.window().take_snapshot().unwrap();
        snapshot(ui, name);

        // Each heading sits over the cells it labels, and rows line up with each other.
        for (heading, cell) in [
            ("header-unit", "unit-cell"),
            ("header-lot", "trade-cell"),
            ("header-stock", "stock-cell"),
            ("header-trader", "trader-cell"),
            ("header-status", "presence-cell"),
        ] {
            let mut lefts = left_edges(&cell_edges(ui, heading));
            lefts.extend(left_edges(&cell_edges(ui, cell)));
            assert_aligned(heading, &lefts);
        }
        assert_aligned("unit", &left_edges(&cell_edges(ui, "unit-cell")));
        assert_aligned("trade", &left_edges(&cell_edges(ui, "trade-cell")));
        assert_aligned("stock", &left_edges(&cell_edges(ui, "stock-cell")));
        assert_aligned("trader", &left_edges(&cell_edges(ui, "trader-cell")));
        assert_aligned("presence", &left_edges(&cell_edges(ui, "presence-cell")));
        assert_aligned(
            "presence right edge",
            &cell_edges(ui, "presence-cell")
                .iter()
                .map(|&(_, right)| right)
                .collect::<Vec<_>>(),
        );

        // The trader column is at least 96px at 900px and reaches its 160px cap when there is room.
        // The 40-character name is elided, so it never reaches the status column.
        let traders = cell_edges(ui, "trader-cell");
        let presence = cell_edges(ui, "presence-cell");
        for ((left, right), (status_left, _)) in traders.iter().zip(&presence) {
            let width = right - left;
            assert!(width <= 160.5, "trader column is {width}px, over its cap");
            if size.width == 900 {
                assert!(width >= 95.5, "trader column is {width}px at 900px");
            } else {
                assert!(width >= 159.5, "trader column is {width}px at 1280px");
            }
            assert!(
                *right <= status_left + 0.5,
                "trader column runs into the status column"
            );
        }

        let copy: Vec<f32> = ["Fixture_Seller", "bechee8", "Fixture.Third", LONG_TRADER]
            .iter()
            .map(|trader| {
                element(ui, &format!("Copy whisper to {trader}"))
                    .absolute_position()
                    .x
            })
            .collect();
        assert_aligned("copy button", &copy);
    }
    element(ui, &format!("Trader {LONG_TRADER}"));
    ui.hide().unwrap();
}

fn left_edges(cells: &[(f32, f32)]) -> Vec<f32> {
    cells.iter().map(|&(left, _)| left).collect()
}

#[test]
fn signed_out_buy_browses_the_catalogue_and_shows_statistics() {
    if !crate::in_subprocess(
        "market_listings::signed_out_buy_browses_the_catalogue_and_shows_statistics",
    ) {
        return;
    }
    harness::set_headless_platform(false);
    let requests = Arc::new(Requests::default());
    let fake = FakeBackend::new().with_market_transport(Transport(Arc::clone(&requests)));
    let runtime = Runtime::start(Arc::new(fake).backends()).unwrap();
    let shell = Shell::new(
        runtime,
        ShellOptions {
            page: Page::Market,
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.show().unwrap();
    ui.window().set_size(PhysicalSize::new(900, 560));
    click(ui, "Buy");
    ui.invoke_market_buy_search("".into());
    wait(&shell, || ui.get_market_buy_items().row_count() == 1);
    assert!(!ui.get_market_linked());
    assert_eq!(ui.get_market_buy_items().row_data(0).unwrap().name, NAME);
    assert_eq!(ui.invoke_market_buy_open(0), "");
    assert!(ui.get_public_listings_open());
    assert!(!ui.get_public_listings_buy(), "show sellers first");
    assert!(
        ui.get_public_listings_order_buy(),
        "composer starts as Want to Buy"
    );
    wait(&shell, || ui.get_public_listings_sells().row_count() == 2);
    click(ui, "Statistics");
    wait(&shell, || ui.get_public_history_points().row_count() == 2);
    assert!(ui.get_public_listings_statistics());
    assert!(ui.get_public_history_median_path().contains("L "));
    click(ui, "90 days");
    assert_eq!(ui.get_public_history_points().row_count(), 1);
    assert!(
        ui.get_public_history_points()
            .row_data(0)
            .unwrap()
            .detail
            .contains("Volume 20")
    );
    click(ui, "‹ Listings");
    assert!(!ui.get_public_listings_statistics());
    assert_eq!(requests.writes.load(Ordering::SeqCst), 0);
}
