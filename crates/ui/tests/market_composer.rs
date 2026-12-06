//! The order composer beside the public listings, against a mock market server only: no live
//! session, no live account, no clipboard but the testing backend's own.
use serde_json::{Value, json};
use std::fs::File;
use std::io::BufWriter;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use i_slint_backend_testing::{ElementHandle, TestingBackend, TestingBackendOptions};
use runtime::Runtime;
use runtime::access::{AccessMode, PersistedSetup, Preferences};
use runtime::collection::{CollectionIntent, CollectionRow};
use runtime::fake::FakeBackend;
use runtime::market::MarketBackend;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Model, PhysicalSize};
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
    books: Mutex<Vec<String>>,
    writes: Mutex<Vec<Value>>,
}

impl Requests {
    fn books_for(&self, id: &str) -> usize {
        self.books
            .lock()
            .unwrap()
            .iter()
            .filter(|b| *b == id)
            .count()
    }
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
                    {"id":"fixture-part","slug":"braton_prime_blueprint","gameRef":"/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint","i18n":{"en":{"name":"Braton Prime Blueprint"}}},
                    {"id":"fixture-paris","slug":"paris_prime_blueprint","gameRef":"/Lotus/Types/Recipes/Weapons/ParisPrimeBlueprint","i18n":{"en":{"name":"Paris Prime Blueprint"}}},
                    {"id":"fixture-mod","slug":"creeping_bullseye","gameRef":"/Lotus/Upgrades/Mods/Pistol/DualStat/CorruptedCritChanceFireRatePistol","maxRank":5,"i18n":{"en":{"name":"Creeping Bullseye"}}}
                ]}"#
            }
            (Method::Get, "/v2/me") => "{}",
            (Method::Get, "/v2/orders/my") => r#"{"data":[]}"#,
            (Method::Get, "/v2/orders/itemId/fixture-part") => {
                assert!(request.token.is_none());
                self.0.books.lock().unwrap().push("fixture-part".into());
                r#"{"data":[
                    {"id":"s1","type":"sell","platinum":14,"quantity":2,"perTrade":1,"visible":true,"user":{"status":"ingame","ingameName":"Fixture_Seller"}},
                    {"id":"s2","type":"sell","platinum":9,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online","ingameName":"Bad Name"}},
                    {"id":"s3","type":"sell","platinum":11,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online","ingameName":"Fixture.Third"}},
                    {"id":"b1","type":"buy","platinum":5,"quantity":4,"perTrade":1,"visible":true,"user":{"status":"online","ingameName":"Fixture-Buyer"}},
                    {"id":"b2","type":"buy","platinum":7,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"ingame","ingameName":"Fixture_Top"}}
                ]}"#
            }
            (Method::Get, "/v2/orders/itemId/fixture-paris") => {
                self.0.books.lock().unwrap().push("fixture-paris".into());
                r#"{"data":[
                    {"id":"p1","type":"sell","platinum":30,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online","ingameName":"Paris_Seller"}}
                ]}"#
            }
            (Method::Get, "/v2/orders/itemId/fixture-mod") => {
                self.0.books.lock().unwrap().push("fixture-mod".into());
                r#"{"data":[
                    {"id":"m0","type":"sell","platinum":10,"quantity":1,"perTrade":1,"visible":true,"rank":0,"user":{"status":"online","ingameName":"Mod_Zero"}},
                    {"id":"m5","type":"sell","platinum":40,"quantity":1,"perTrade":1,"visible":true,"rank":5,"user":{"status":"online","ingameName":"Mod_Five"}}
                ]}"#
            }
            (Method::Post, "/v2/order") => {
                assert!(request.token.is_some());
                let order: Value =
                    serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
                self.0.writes.lock().unwrap().push(order);
                std::thread::sleep(Duration::from_millis(150));
                "{}"
            }
            (Method::Get, _) => return Err(MarketError::Unreachable),
            other => panic!("unexpected request {other:?}"),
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
    ui.window().take_snapshot().unwrap();
    ElementHandle::find_by_accessible_label(ui, label)
        .next()
        .unwrap_or_else(|| panic!("missing {label}"))
}

fn exists(ui: &MainWindow, label: &str) -> bool {
    ui.window().take_snapshot().unwrap();
    ElementHandle::find_by_accessible_label(ui, label)
        .next()
        .is_some()
}

fn click(ui: &MainWindow, label: &str) {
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

fn press(ui: &MainWindow, key: impl Into<slint::SharedString>) {
    let text = key.into();
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

fn type_text(ui: &MainWindow, text: &str) {
    for c in text.chars() {
        press(ui, c.to_string());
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

/// Whether the control draws the gold keyboard focus ring.
fn ringed(ui: &MainWindow, label: &str) -> bool {
    ui.window().take_snapshot().unwrap();
    let Some(item) = ElementHandle::find_by_accessible_label(ui, label).next() else {
        return false;
    };
    let position = item.absolute_position();
    let size = item.size();
    let image = ui.window().take_snapshot().unwrap();
    let x = (position.x + size.width / 2.0) as usize;
    let y = position.y as usize + 1;
    let offset = (y * image.width() as usize + x) * 4;
    image.as_bytes()[offset..offset + 3] == [216, 176, 74]
}

/// Whether the control is drawn entirely inside the open dialog.
#[track_caller]
fn inside_dialog(ui: &MainWindow, label: &str) -> bool {
    let dialog = element(ui, "Public listings for Braton Prime Blueprint");
    let (origin, extent) = (dialog.absolute_position(), dialog.size());
    ui.window().take_snapshot().unwrap();
    let Some(item) = ElementHandle::find_by_accessible_label(ui, label).next() else {
        return false;
    };
    let (at, size) = (item.absolute_position(), item.size());
    at.x >= origin.x
        && at.y >= origin.y
        && at.x + size.width <= origin.x + extent.width
        && at.y + size.height <= origin.y + extent.height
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

struct World {
    requests: Arc<Requests>,
    shell: Shell,
}

/// A window on the Market page with two held parts and, when `linked`, a stored account.
fn world(linked: bool, mode: AccessMode) -> World {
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
                mode,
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
    if linked {
        fake.secrets()
            .store(&runtime::Secret::new("fixture-token"))
            .unwrap();
    }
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
    if mode == AccessMode::Full {
        wait(&shell, || ui.get_selling_rows().row_count() == 2);
    }
    if linked {
        wait(&shell, || ui.get_market_linked());
    }
    World { requests, shell }
}

fn book_arrived(world: &World) -> bool {
    world.shell.window().get_public_listings_status() == "Current listings"
}

#[test]
fn opening_from_a_side_preselects_the_item_the_side_and_the_top_of_that_book() {
    if !super::in_subprocess(
        "market_composer::opening_from_a_side_preselects_the_item_the_side_and_the_top_of_that_book",
    ) {
        return;
    }
    let world = world(true, AccessMode::Full);
    let ui = world.shell.window();

    click(ui, &format!("Sell listings for {BRATON}"));
    assert!(ui.get_public_listings_open());
    assert!(!ui.get_public_listings_order_buy());
    assert_eq!(ui.get_public_listings_item_text(), BRATON);
    wait(&world.shell, || {
        book_arrived(&world) && ui.get_public_listings_price() != ""
    });
    assert_eq!(ui.get_public_listings_price(), "9", "lowest ask");
    assert_eq!(ui.get_public_listings_quantity(), "1");
    assert_eq!(ui.get_public_listings_price_label(), "Price per unit");
    assert!(
        element(ui, "Show sell listings")
            .accessible_checked()
            .unwrap()
    );
    snapshot(ui, "composer-sell-1280.png");

    // Changing the order type moves the listing tab and the default price to the other side.
    click(ui, "Want to Buy");
    assert!(ui.get_public_listings_order_buy());
    assert_eq!(ui.get_public_listings_price(), "7", "highest bid");
    assert!(
        element(ui, "Show buy listings")
            .accessible_checked()
            .unwrap()
    );
    assert!(
        !element(ui, "Show sell listings")
            .accessible_checked()
            .unwrap()
    );
    snapshot(ui, "composer-buy-1280.png");
    click(ui, "Want to Sell");
    assert_eq!(ui.get_public_listings_price(), "9");

    // The listing tabs do not drive the order type.
    click(ui, "Show buy listings");
    assert!(!ui.get_public_listings_order_buy());
    assert_eq!(ui.get_public_listings_price(), "9");

    // A typed price survives a refreshed book and an order type switch.
    retype(ui, "Order price", "11");
    assert_eq!(ui.get_public_listings_price(), "11");
    click(ui, "Refresh listings");
    wait(&world.shell, || {
        world.requests.books_for("fixture-part") == 2
    });
    wait(&world.shell, || book_arrived(&world));
    assert_eq!(ui.get_public_listings_price(), "11");
    click(ui, "Want to Buy");
    assert_eq!(ui.get_public_listings_price(), "11");
    assert_eq!(world.requests.writes.lock().unwrap().len(), 0);

    // Opening from the buy side starts as a buyer on the buy book, with a fresh default.
    press(ui, Key::Escape);
    assert!(!ui.get_public_listings_open());
    click(ui, &format!("Buy listings for {BRATON}"));
    assert!(ui.get_public_listings_open());
    assert!(ui.get_public_listings_order_buy());
    assert!(
        element(ui, "Show buy listings")
            .accessible_checked()
            .unwrap()
    );
    wait(&world.shell, || {
        book_arrived(&world) && ui.get_public_listings_price() != ""
    });
    assert_eq!(ui.get_public_listings_price(), "7");
    assert_eq!(ui.get_public_listings_quantity(), "1");
    ui.hide().unwrap();
}

#[test]
fn selecting_another_item_or_variant_retargets_the_open_book() {
    if !super::in_subprocess(
        "market_composer::selecting_another_item_or_variant_retargets_the_open_book",
    ) {
        return;
    }
    let world = world(true, AccessMode::Full);
    let ui = world.shell.window();
    click(ui, &format!("Buy listings for {BRATON}"));
    wait(&world.shell, || book_arrived(&world));
    assert_eq!(world.requests.books_for("fixture-part"), 1);

    click(ui, "Order item");
    press(ui, Key::End);
    for _ in 0..BRATON.len() {
        press(ui, Key::Backspace);
    }
    type_text(ui, "paris");
    assert_eq!(ui.get_public_listings_item_suggestions().row_count(), 1);
    snapshot(ui, "composer-suggestions-1280.png");
    click(ui, &format!("Choose {PARIS}"));
    assert_eq!(ui.get_public_listings_title(), PARIS);
    assert_eq!(ui.get_public_listings_item_text(), PARIS);
    assert_eq!(
        ui.get_public_listings_url(),
        "https://warframe.market/items/paris_prime_blueprint"
    );
    wait(&world.shell, || {
        world.requests.books_for("fixture-paris") == 1 && book_arrived(&world)
    });
    assert_eq!(ui.get_public_listings_sells().row_count(), 1);
    assert_eq!(
        ui.get_public_listings_sells().row_data(0).unwrap().unit,
        "30p / unit"
    );
    // Selecting does not touch the previous item's book again.
    assert_eq!(world.requests.books_for("fixture-part"), 1);

    // A ranked item shows a rank selector and the ranks quote different books.
    click(ui, "Order item");
    press(ui, Key::End);
    for _ in 0..PARIS.len() {
        press(ui, Key::Backspace);
    }
    type_text(ui, "bull");
    press(ui, Key::DownArrow);
    press(ui, Key::UpArrow);
    press(ui, Key::Return);
    assert_eq!(ui.get_public_listings_title(), "Creeping Bullseye");
    assert_eq!(ui.get_public_listings_variant(), "Rank 0");
    assert_eq!(ui.get_public_listings_rank_options().row_count(), 6);
    assert!(exists(ui, "Order rank"));
    wait(&world.shell, || {
        world.requests.books_for("fixture-mod") == 1 && book_arrived(&world)
    });
    assert_eq!(ui.get_public_listings_sells().row_count(), 1);
    assert_eq!(
        ui.get_public_listings_sells().row_data(0).unwrap().unit,
        "10p / unit"
    );

    ui.set_public_listings_rank_index(5);
    ui.invoke_public_listings_rank_chosen(5);
    assert_eq!(ui.get_public_listings_variant(), "Rank 5");
    wait(&world.shell, || {
        book_arrived(&world)
            && ui
                .get_public_listings_sells()
                .row_data(0)
                .is_some_and(|row| row.unit == "40p / unit")
    });
    // One fetch per book identity: rank 0 and rank 5.
    assert_eq!(world.requests.books_for("fixture-mod"), 2);
    ui.hide().unwrap();
}

#[test]
fn posting_sends_exactly_one_write_for_each_side_and_explains_every_disabled_state() {
    if !super::in_subprocess(
        "market_composer::posting_sends_exactly_one_write_for_each_side_and_explains_every_disabled_state",
    ) {
        return;
    }
    let world = world(true, AccessMode::Full);
    let ui = world.shell.window();
    click(ui, &format!("Buy listings for {BRATON}"));
    wait(&world.shell, || {
        book_arrived(&world) && ui.get_public_listings_price() != ""
    });

    // Hidden 1p-style buy: a different price and visibility than the defaults.
    retype(ui, "Order price", "6");
    retype(ui, "Order quantity", "3");
    click(ui, "Hidden");
    assert!(ui.get_public_listings_can_post());
    assert_eq!(ui.get_public_listings_total(), "Total: 18p (3 × 6p)");
    click(ui, "Post order");
    assert!(ui.get_public_listings_order_pending());
    assert!(!ui.get_public_listings_can_post() || ui.get_public_listings_order_pending());
    // Pressing again while pending sends nothing more.
    click(ui, "Post order");
    wait(&world.shell, || {
        ui.get_public_listings_order_result()
            .starts_with("Posted Want to Buy")
    });
    assert!(!ui.get_public_listings_order_pending());
    assert!(ui.get_public_listings_open(), "the popup stays open");
    {
        let writes = world.requests.writes.lock().unwrap();
        assert_eq!(writes.len(), 1);
        assert_eq!(
            writes[0],
            json!({"itemId":"fixture-part","type":"buy","platinum":6,"quantity":3,"visible":false})
        );
    }
    assert!(
        ui.get_public_listings_order_result().contains("Hidden"),
        "{}",
        ui.get_public_listings_order_result()
    );

    // A sell goes through the existing authorized path: the held row, lot rounding and limit.
    click(ui, "Want to Sell");
    click(ui, "Visible");
    retype(ui, "Order price", "12");
    retype(ui, "Order quantity", "6");
    assert!(!ui.get_public_listings_can_post(), "only 5 are held");
    assert!(
        ui.get_public_listings_order_message().contains("Up to 5"),
        "{}",
        ui.get_public_listings_order_message()
    );
    retype(ui, "Order quantity", "2");
    assert!(ui.get_public_listings_can_post());
    click(ui, "Post order");
    wait(&world.shell, || {
        ui.get_public_listings_order_result()
            .starts_with("Posted Want to Sell")
    });
    {
        let writes = world.requests.writes.lock().unwrap();
        assert_eq!(writes.len(), 2);
        assert_eq!(
            writes[1],
            json!({"itemId":"fixture-part","type":"sell","platinum":12,"quantity":2,"visible":true})
        );
    }

    // Something not held cannot be sold, with the reason shown; it can still be bought.
    click(ui, "Order item");
    press(ui, Key::End);
    for _ in 0..BRATON.len() {
        press(ui, Key::Backspace);
    }
    type_text(ui, "bull");
    press(ui, Key::Return);
    wait(&world.shell, || {
        book_arrived(&world) && ui.get_public_listings_price() != ""
    });
    assert!(!ui.get_public_listings_order_buy());
    assert!(!ui.get_public_listings_can_post());
    assert_eq!(
        ui.get_public_listings_order_message(),
        "This device's collection does not hold that item."
    );
    click(ui, "Want to Buy");
    retype(ui, "Order price", "30");
    assert!(ui.get_public_listings_can_post());
    assert_eq!(world.requests.writes.lock().unwrap().len(), 2);
    ui.hide().unwrap();
}

#[test]
fn without_an_account_post_is_disabled_with_the_existing_wording() {
    if !super::in_subprocess(
        "market_composer::without_an_account_post_is_disabled_with_the_existing_wording",
    ) {
        return;
    }
    let world = world(false, AccessMode::Full);
    let ui = world.shell.window();
    click(ui, &format!("Sell listings for {BRATON}"));
    wait(&world.shell, || book_arrived(&world));
    for side in ["Want to Sell", "Want to Buy"] {
        click(ui, side);
        assert!(!ui.get_public_listings_can_post(), "{side}");
        assert_eq!(
            ui.get_public_listings_order_message(),
            "No warframe.market account is linked"
        );
        assert!(!element(ui, "Post order").accessible_enabled().unwrap());
    }
    assert!(world.requests.writes.lock().unwrap().is_empty());
    ui.hide().unwrap();
}

#[test]
fn trader_names_fill_a_column_and_copy_the_composed_whisper() {
    if !super::in_subprocess(
        "market_composer::trader_names_fill_a_column_and_copy_the_composed_whisper",
    ) {
        return;
    }
    let world = world(true, AccessMode::Full);
    let ui = world.shell.window();
    click(ui, &format!("Sell listings for {BRATON}"));
    wait(&world.shell, || book_arrived(&world));

    let sells = ui.get_public_listings_sells();
    let rows: Vec<_> = sells.iter().collect();
    assert_eq!(rows.len(), 3);
    // Cheapest first; the 9p trader's name is not a plain name, so nothing can be copied.
    assert_eq!(rows[0].unit, "9p / unit");
    assert_eq!(rows[0].trader, "");
    assert_eq!(
        ui.invoke_public_listings_whisper(false, 0),
        "",
        "nameless row"
    );
    assert_eq!(
        ui.invoke_public_listings_whisper(false, 9),
        "",
        "no such row"
    );
    assert_eq!(rows[1].trader, "Fixture.Third");
    assert_eq!(
        ui.invoke_public_listings_whisper(false, 1),
        "/w Fixture.Third Hi! I want to buy: \"Braton Prime Blueprint\" for 11 platinum. (warframe.market)"
    );
    let buys: Vec<_> = ui.get_public_listings_buys().iter().collect();
    assert_eq!(buys[0].trader, "Fixture_Top");
    assert_eq!(
        ui.invoke_public_listings_whisper(true, 0),
        "/w Fixture_Top Hi! I want to sell: \"Braton Prime Blueprint\" for 7 platinum. (warframe.market)"
    );
    assert!(exists(ui, "Trader Fixture.Third"));
    assert!(exists(ui, "Trader unavailable"));
    assert!(
        !element(ui, "Copy whisper unavailable")
            .accessible_enabled()
            .unwrap()
    );
    snapshot(ui, "composer-whisper-1280.png");

    click(ui, "Copy whisper to Fixture.Third");
    assert!(exists(ui, "Copied whisper for Fixture.Third"));
    // Read the testing backend's clipboard back by pasting into the item field.
    click(ui, "Order item");
    press(ui, Key::End);
    for _ in 0..BRATON.len() {
        press(ui, Key::Backspace);
    }
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    press(ui, "v");
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
    assert_eq!(
        ui.get_public_listings_item_text(),
        ui.invoke_public_listings_whisper(false, 1)
    );
    assert!(world.requests.writes.lock().unwrap().is_empty());
    ui.hide().unwrap();
}

#[test]
fn a_narrow_window_stacks_the_composer_and_tab_reaches_it_and_comes_back() {
    if !super::in_subprocess(
        "market_composer::a_narrow_window_stacks_the_composer_and_tab_reaches_it_and_comes_back",
    ) {
        return;
    }
    let world = world(true, AccessMode::Full);
    let ui = world.shell.window();
    click(ui, &format!("Buy listings for {BRATON}"));
    wait(&world.shell, || {
        book_arrived(&world) && ui.get_public_listings_price() != ""
    });

    // Wide: the composer sits to the right of the listings.
    let title = element(ui, BRATON).absolute_position();
    let wide = element(ui, "Order item").absolute_position();
    assert!(
        wide.x > title.x + 300.0,
        "side by side: {wide:?} vs {title:?}"
    );

    ui.window().set_size(PhysicalSize::new(760, 700));
    let title = element(ui, BRATON).absolute_position();
    let narrow = element(ui, "Order item").absolute_position();
    assert!(
        narrow.y > title.y + 100.0,
        "stacked: {narrow:?} vs {title:?}"
    );
    assert!(
        narrow.x < title.x + 100.0,
        "stacked: {narrow:?} vs {title:?}"
    );
    snapshot(ui, "composer-stacked-760.png");
    for label in ["Order item", "Order price", "Order quantity", "Post order"] {
        assert!(inside_dialog(ui, label), "{label} is visible when stacked");
    }

    // The smallest window the app allows keeps every control visible or reachable by Tab.
    ui.window().set_size(PhysicalSize::new(900, 560));
    snapshot(ui, "composer-min-900x560.png");
    assert!(inside_dialog(ui, "Order item"));
    ui.window().set_size(PhysicalSize::new(760, 700));

    // Tab from Back walks through the listings and the composer; the last control wraps to Back.
    assert!(ringed(ui, "‹ Back"));
    let mut reached = false;
    for _ in 0..40 {
        press(ui, Key::Tab);
        if ringed(ui, "Hidden") {
            reached = true;
            break;
        }
    }
    assert!(reached, "Tab reaches the composer's visibility toggle");
    // Item, price and quantity follow, then Post: Space on it posts the order.
    for _ in 0..4 {
        press(ui, Key::Tab);
    }
    assert!(world.requests.writes.lock().unwrap().is_empty());
    press(ui, " ");
    wait(&world.shell, || {
        ui.get_public_listings_order_result()
            .starts_with("Posted Want to Buy")
    });
    assert_eq!(world.requests.writes.lock().unwrap().len(), 1);
    press(ui, Key::Tab);
    assert!(ringed(ui, "‹ Back"), "Tab wraps from Post to Back");
    // Shift+Tab goes back to Post, then the quantity field.
    press(ui, Key::Backtab);
    press(ui, Key::Backtab);
    type_text(ui, "5");
    assert!(ui.get_public_listings_quantity().contains('5'));
    ui.hide().unwrap();
}
