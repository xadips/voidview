//! Daily price estimates stand in for live books until an item is opened.
use crate::harness::wait;
use runtime::Runtime;
use runtime::access::{AccessMode, PersistedSetup, Preferences};
use runtime::collection::{CollectionIntent, CollectionRow};
use runtime::fake::FakeBackend;
use runtime::market::MarketBackend;
use slint::{ComponentHandle, Model};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use ui::shell::{Shell, ShellOptions};
use ui::view::Page;
use warframe_acquisition::PriceTable;
use warframe_market::{MarketError, MarketRequest, MarketResponse, MarketTransport, Method};

const BRATON_PATH: &str = "/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint";
const PARIS_PATH: &str = "/Lotus/Types/Recipes/Weapons/ParisPrimeBlueprint";
const SOMA_PATH: &str = "/Lotus/Types/Recipes/Weapons/SomaPrimeBlueprint";
const BRATON: &str = "Braton Prime Blueprint";
const PARIS: &str = "Paris Prime Blueprint";
const SOMA: &str = "Soma Prime Blueprint";
const ITEMS: &str = r#"{"data":[
    {"id":"fixture-braton","slug":"braton_prime_blueprint","gameRef":"/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint","i18n":{"en":{"name":"Braton Prime Blueprint"}}},
    {"id":"fixture-paris","slug":"paris_prime_blueprint","gameRef":"/Lotus/Types/Recipes/Weapons/ParisPrimeBlueprint","i18n":{"en":{"name":"Paris Prime Blueprint"}}},
    {"id":"fixture-soma","slug":"soma_prime_blueprint","gameRef":"/Lotus/Types/Recipes/Weapons/SomaPrimeBlueprint","i18n":{"en":{"name":"Soma Prime Blueprint"}}}
]}"#;
const DUMP: &str = r#"{
    "Braton Prime Blueprint":[{"order_type":"sell","median":14}],
    "Paris Prime Blueprint":[{"order_type":"sell","median":4}],
    "Soma Prime Blueprint":[{"order_type":"sell","median":20}]
}"#;

#[derive(Default)]
struct Fixture {
    books: Mutex<Vec<String>>,
    hold_books: AtomicBool,
}

struct Transport(Arc<Fixture>);

impl MarketTransport for Transport {
    fn send(&self, request: MarketRequest) -> Result<MarketResponse, MarketError> {
        let path = request
            .url
            .strip_prefix("https://api.warframe.market")
            .unwrap();
        let body = match (request.method, path) {
            (Method::Get, "/v2/items") => ITEMS.to_owned(),
            (Method::Get, "/v2/me") => "{}".to_owned(),
            (Method::Get, "/v2/orders/my") => {
                r#"{"data":[{"id":"own-sell","itemId":"fixture-braton","type":"sell","platinum":25,"quantity":1,"perTrade":1,"visible":true}]}"#.to_owned()
            }
            (Method::Get, book) if book.starts_with("/v2/orders/itemId/") && book.ends_with("/top") => {
                self.0
                    .books
                    .lock()
                    .unwrap()
                    .push(book.rsplit('/').nth(1).unwrap().to_owned());
                for _ in 0..2000 {
                    if !self.0.hold_books.load(Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                let ask = if book.ends_with("braton/top") { 19 } else { 3 };
                format!(
                    r#"{{"data":{{"sell":[
                        {{"id":"own-sell","type":"sell","platinum":25,"quantity":1,"perTrade":1,"visible":true,"user":{{"status":"online"}}}},
                        {{"id":"competitor","type":"sell","platinum":{ask},"quantity":2,"perTrade":1,"visible":true,"user":{{"status":"ingame"}}}}
                    ],"buy":[]}}}}"#
                )
            }
            _ => return Err(MarketError::Unreachable),
        };
        Ok(MarketResponse {
            status: 200,
            authorization: None,
            body: body.into_bytes(),
        })
    }
}

fn start(fixture: &Arc<Fixture>, options: ShellOptions) -> (Runtime, Shell) {
    crate::harness::set_headless_platform(false);
    let rows = [
        (BRATON_PATH, BRATON),
        (PARIS_PATH, PARIS),
        (SOMA_PATH, SOMA),
    ]
    .map(|(path, name)| CollectionRow {
        id: path.into(),
        name: name.into(),
        quantity: 2,
        equipped: Some(0),
        ..Default::default()
    })
    .to_vec();
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_game_rows(rows)
            .with_cached_prices(PriceTable::from_dump_json(DUMP.as_bytes(), "2026-12-05").unwrap())
            .with_market_transport(Transport(Arc::clone(fixture))),
    );
    fake.secrets()
        .store(&runtime::Secret::new("fixture-token"))
        .unwrap();
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Market,
            ..options
        },
    )
    .unwrap();
    shell.window().show().unwrap();
    runtime.dispatch(CollectionIntent::RefreshInventory);
    (runtime, shell)
}

fn card(ui: &ui::MainWindow, name: &str) -> ui::SellingCard {
    ui.get_selling_rows()
        .iter()
        .find(|row| row.name == name)
        .unwrap_or_else(|| panic!("no card for {name}"))
}

fn names(ui: &ui::MainWindow) -> Vec<String> {
    ui.get_selling_rows()
        .iter()
        .map(|row| row.name.to_string())
        .collect()
}

fn settle(shell: &Shell) {
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(10));
        shell.pump();
    }
}

#[test]
fn inventory_shows_labelled_estimates_and_only_the_opened_item_fetches_a_book() {
    let fixture = Arc::new(Fixture::default());
    let (runtime, shell) = start(&fixture, ShellOptions::default());
    let ui = shell.window();
    wait(&shell, || {
        ui.get_selling_rows().row_count() == 3 && card(ui, BRATON).best_sell == "~14p"
    });
    settle(&shell);
    let braton = card(ui, BRATON);
    assert_eq!(card(ui, PARIS).best_sell, "~4p");
    assert_eq!(card(ui, SOMA).best_sell, "~20p");
    assert_eq!(braton.best_buy, "", "a buy price is never estimated");
    assert!(braton.best_sell_note.contains("Estimate"));
    assert!(braton.best_sell_note.contains("daily statistics"));
    assert!(braton.best_sell_note.contains("2026-12-05"));
    assert_eq!(
        ui.get_selling_coverage(),
        "3 of 3 prices are daily estimates. Open an item for its live price."
    );
    assert!(fixture.books.lock().unwrap().is_empty());

    // The ask filter and the price sort read the estimates without a single request.
    ui.invoke_selling_inventory_filter(7, 5);
    settle(&shell);
    assert_eq!(names(ui), [BRATON, SOMA]);
    assert_eq!(
        ui.get_selling_coverage(),
        "2 of 2 prices are daily estimates. Open an item for its live price."
    );
    ui.invoke_selling_inventory_filter(7, 5);
    ui.invoke_selling_set_sort(5);
    settle(&shell);
    assert_eq!(names(ui), [SOMA, BRATON, PARIS]);
    ui.invoke_selling_set_sort(0);
    assert!(fixture.books.lock().unwrap().is_empty());

    // Opening an item requests exactly its book; the live price then replaces the estimate.
    ui.invoke_public_listings_inventory(BRATON_PATH.into(), false);
    wait(&shell, || card(ui, BRATON).best_sell == "19p");
    assert!(card(ui, BRATON).best_sell_note.is_empty());
    assert_eq!(*fixture.books.lock().unwrap(), ["fixture-braton"]);
    assert_eq!(card(ui, PARIS).best_sell, "~4p");
    ui.invoke_public_listings_close();
    settle(&shell);
    assert_eq!(card(ui, BRATON).best_sell, "19p", "the held quote stays");
    assert_eq!(
        ui.get_selling_coverage(),
        "2 of 3 prices are daily estimates. Open an item for its live price."
    );
    assert_eq!(*fixture.books.lock().unwrap(), ["fixture-braton"]);
    ui.hide().unwrap();
    runtime.shutdown();
}

#[test]
fn my_orders_show_the_estimate_until_the_live_comparison_arrives() {
    let fixture = Arc::new(Fixture::default());
    fixture.hold_books.store(true, Ordering::SeqCst);
    let (runtime, shell) = start(
        &fixture,
        ShellOptions {
            market_orders: true,
            ..Default::default()
        },
    );
    let ui = shell.window();
    let order = || ui.get_market_orders().iter().next();
    wait(&shell, || !ui.get_market_busy());
    ui.set_market_token("fixture-token".into());
    ui.invoke_market_action(ui::MarketAction::LinkToken);
    wait(&shell, || {
        order().is_some_and(|row| row.market_price == "~14p")
    });
    let row = order().unwrap();
    assert_eq!(row.market_lot, "Estimate");
    assert!(row.market_estimate.contains("2026-12-05"));
    assert!(!row.can_match);
    assert_eq!(row.match_label, "Match lowest sell unavailable");
    assert_eq!(row.benchmark_id, "");
    assert!(
        ui.get_market_order_incomplete(),
        "an estimate is not a comparison"
    );

    fixture.hold_books.store(false, Ordering::SeqCst);
    wait(&shell, || order().is_some_and(|row| row.can_match));
    let row = order().unwrap();
    assert_eq!(row.market_price, "19p");
    assert_eq!(row.market_estimate, "");
    assert_eq!(row.match_label, "Match lowest sell, 25 → 19 Platinum");
    assert!(!ui.get_market_order_incomplete());
    ui.hide().unwrap();
    runtime.shutdown();
}
