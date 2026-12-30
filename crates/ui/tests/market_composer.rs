//! The order composer beside the public listings, against a mock market server only: no live
//! session, no live account, no clipboard but the testing backend's own.
use crate::harness;
use crate::harness::{click, click_at, press, wait};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

use i_slint_backend_testing::ElementHandle;
use runtime::Runtime;
use runtime::access::{AccessMode, PersistedSetup, Preferences};
use runtime::collection::{CollectionIntent, CollectionRow};
use runtime::fake::FakeBackend;
use runtime::market::MarketBackend;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, PhysicalSize};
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
    books: Mutex<Vec<String>>,
    writes: Mutex<Vec<Value>>,
    orders: Mutex<Vec<Value>>,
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
        let generated: String;
        let body = match (request.method, path) {
            (Method::Get, "/v2/items") => {
                // Forty fillers between "Creeping" and "Paris" make a list longer than its popup.
                let fillers: String = (0..40)
                    .map(|n| {
                        format!(
                            r#",{{"id":"filler-{n:02}","slug":"filler_item_{n:02}","gameRef":"/Lotus/Fixture/Filler{n:02}","i18n":{{"en":{{"name":"Filler Item {n:02}"}}}}}}"#
                        )
                    })
                    .collect();
                generated = format!(
                    r#"{{"data":[
                    {{"id":"fixture-part","slug":"braton_prime_blueprint","gameRef":"/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint","i18n":{{"en":{{"name":"Braton Prime Blueprint"}}}}}},
                    {{"id":"fixture-paris","slug":"paris_prime_blueprint","gameRef":"/Lotus/Types/Recipes/Weapons/ParisPrimeBlueprint","i18n":{{"en":{{"name":"Paris Prime Blueprint"}}}}}},
                    {{"id":"fixture-mod","slug":"creeping_bullseye","gameRef":"/Lotus/Upgrades/Mods/Pistol/DualStat/CorruptedCritChanceFireRatePistol","maxRank":5,"i18n":{{"en":{{"name":"Creeping Bullseye"}}}}}}{fillers}
                ]}}"#
                );
                generated.as_str()
            }
            (Method::Get, "/v2/me") => "{}",
            (Method::Get, "/v2/orders/my") => {
                generated = json!({"data": *self.0.orders.lock().unwrap()}).to_string();
                generated.as_str()
            }
            (Method::Get, "/v2/orders/itemId/fixture-part/top") => {
                assert!(request.token.is_none());
                self.0.books.lock().unwrap().push("fixture-part".into());
                r#"{"data":{"sell":[{"id":"s1","type":"sell","platinum":14,"quantity":2,"perTrade":1,"visible":true,"user":{"status":"ingame","ingameName":"Fixture_Seller"}},{"id":"s2","type":"sell","platinum":9,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online","ingameName":"Bad Name"}},{"id":"s3","type":"sell","platinum":11,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online","ingameName":"Fixture.Third"}}],"buy":[{"id":"b1","type":"buy","platinum":5,"quantity":4,"perTrade":1,"visible":true,"user":{"status":"online","ingameName":"Fixture-Buyer"}},{"id":"b2","type":"buy","platinum":7,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"ingame","ingameName":"Fixture_Top"}}]}}"#
            }
            (Method::Get, "/v2/orders/itemId/fixture-paris/top") => {
                self.0.books.lock().unwrap().push("fixture-paris".into());
                r#"{"data":{"sell":[{"id":"p1","type":"sell","platinum":30,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online","ingameName":"Paris_Seller"}}],"buy":[]}}"#
            }
            (Method::Get, "/v2/orders/itemId/fixture-mod/top?rank=0") => {
                self.0.books.lock().unwrap().push("fixture-mod".into());
                r#"{"data":{"sell":[{"id":"m0","type":"sell","platinum":10,"quantity":1,"perTrade":1,"visible":true,"rank":0,"user":{"status":"online","ingameName":"Mod_Zero"}}],"buy":[]}}"#
            }
            (Method::Get, "/v2/orders/itemId/fixture-mod/top?rank=5") => {
                self.0.books.lock().unwrap().push("fixture-mod".into());
                r#"{"data":{"sell":[{"id":"m5","type":"sell","platinum":40,"quantity":1,"perTrade":1,"visible":true,"rank":5,"user":{"status":"online","ingameName":"Mod_Five"}}],"buy":[]}}"#
            }
            (Method::Post, "/v2/order") => {
                assert!(request.token.is_some());
                let order: Value =
                    serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
                self.0.writes.lock().unwrap().push(order);
                self.0.gate.wait();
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
/// The focus ring's colour: gold, except on the gold Post order button, where it is platinum.
fn ring_colour(label: &str) -> [u8; 3] {
    if label == "Post order" {
        [232, 235, 239]
    } else {
        [216, 176, 74]
    }
}

fn ringed(ui: &MainWindow, label: &str) -> bool {
    let image = ui.window().take_snapshot().unwrap();
    let Some(item) = ElementHandle::find_by_accessible_label(ui, label).next() else {
        return false;
    };
    let position = item.absolute_position();
    let size = item.size();
    let x = (position.x + size.width / 2.0) as usize;
    let y = position.y as usize + 1;
    let offset = (y * image.width() as usize + x) * 4;
    image.as_bytes()[offset..offset + 3] == ring_colour(label)
}

/// Whether the control is drawn entirely inside the open dialog.
#[track_caller]
fn inside_dialog(ui: &MainWindow, label: &str) -> bool {
    let dialog = element(ui, "Public listings for Braton Prime Blueprint");
    let (origin, extent) = (dialog.absolute_position(), dialog.size());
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
    if !harness::screenshots_enabled() {
        return;
    }
    let image = ui.window().take_snapshot().unwrap();
    let directory = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-tests");
    harness::write_png(&image, &directory.join(name));
}

struct World {
    requests: Arc<Requests>,
    shell: Shell,
}

/// A window on the Market page with two held parts and, when `linked`, a stored account.
fn world(linked: bool, mode: AccessMode) -> World {
    world_with_orders(linked, mode, Vec::new())
}

fn world_with_orders(linked: bool, mode: AccessMode, orders: Vec<Value>) -> World {
    harness::set_headless_platform(false);
    let requests = Arc::new(Requests {
        orders: Mutex::new(orders),
        ..Requests::default()
    });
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
fn duplicate_sell_is_blocked_until_price_changes() {
    if !super::in_subprocess("market_composer::duplicate_sell_is_blocked_until_price_changes") {
        return;
    }
    let world = world_with_orders(
        true,
        AccessMode::Full,
        vec![json!({
            "id":"000000000000000000000001", "itemId":"fixture-part", "type":"sell",
            "platinum":9, "quantity":1, "perTrade":1, "visible":false
        })],
    );
    let ui = world.shell.window();
    wait(&world.shell, || {
        !ui.get_market_busy() && world.shell.slices().market.orders.len() == 1
    });
    click(ui, &format!("Sell listings for {BRATON}"));
    wait(&world.shell, || {
        book_arrived(&world) && ui.get_public_listings_price() == "9"
    });
    assert!(!ui.get_public_listings_can_post());
    assert_eq!(
        ui.get_public_listings_order_message(),
        runtime::market::DUPLICATE_ORDER
    );
    ui.invoke_public_listings_post();
    assert!(world.requests.writes.lock().unwrap().is_empty());
    retype(ui, "Order price", "10");
    assert!(ui.get_public_listings_can_post());
    retype(ui, "Order price", "9");
    assert!(!ui.get_public_listings_can_post());
    click(ui, "Want to Buy");
    assert!(ui.get_public_listings_can_post());
    *world.requests.orders.lock().unwrap() = [9, 10, 11]
        .into_iter()
        .enumerate()
        .map(|(index, price)| {
            json!({
                "id": format!("{index:024}"), "itemId":"fixture-part", "type":"sell",
                "platinum":price, "quantity":1, "perTrade":1, "visible":true
            })
        })
        .collect();
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&world.shell, || {
        !ui.get_market_busy() && world.shell.slices().market.orders.len() == 3
    });
    assert!(!ui.get_public_listings_can_post());
    assert_eq!(
        ui.get_public_listings_order_message(),
        runtime::market::ORDER_LIMIT
    );
    click(ui, "Want to Sell");
    retype(ui, "Order price", "12");
    assert!(!ui.get_public_listings_can_post());
    assert_eq!(
        ui.get_public_listings_order_message(),
        runtime::market::ORDER_LIMIT
    );
    ui.invoke_public_listings_post();
    assert!(world.requests.writes.lock().unwrap().is_empty());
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
fn unselected_item_text_cannot_post_the_previous_item_on_either_side() {
    if !super::in_subprocess(
        "market_composer::unselected_item_text_cannot_post_the_previous_item_on_either_side",
    ) {
        return;
    }
    let edit_item = |ui: &MainWindow, text: &str| {
        click(ui, "Order item");
        press(ui, Key::End);
        for _ in 0..40 {
            press(ui, Key::Backspace);
        }
        type_text(ui, text);
    };
    let world = world(true, AccessMode::Full);
    let ui = world.shell.window();
    click(ui, &format!("Sell listings for {BRATON}"));
    wait(&world.shell, || {
        book_arrived(&world) && ui.get_public_listings_can_post()
    });

    edit_item(ui, "paris");
    assert!(!ui.get_public_listings_can_post());
    click(ui, "Post order");
    ui.invoke_public_listings_post();
    assert!(world.requests.writes.lock().unwrap().is_empty());
    click(ui, "Want to Buy");
    assert!(!ui.get_public_listings_can_post());
    ui.invoke_public_listings_post();
    assert!(world.requests.writes.lock().unwrap().is_empty());

    // Restoring the committed name works without selecting it again.
    edit_item(ui, BRATON);
    assert!(ui.get_public_listings_can_post());
    edit_item(ui, "paris");
    click(ui, &format!("Choose {PARIS}"));
    wait(&world.shell, || book_arrived(&world));
    retype(ui, "Order price", "21");
    assert!(ui.get_public_listings_can_post());
    click(ui, "Post order");
    wait(&world.shell, || {
        world.requests.writes.lock().unwrap().len() == 1
    });
    assert_eq!(
        world.requests.writes.lock().unwrap()[0],
        json!({"itemId":"fixture-paris","type":"buy","platinum":21,"quantity":1,"visible":true})
    );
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

    // Changing rank must not commit an unfinished item search.
    retype(ui, "Order item", "other");
    let unfinished = ui.get_public_listings_item_text();
    ui.set_public_listings_rank_index(5);
    ui.invoke_public_listings_rank_chosen(5);
    assert_eq!(ui.get_public_listings_item_text(), unfinished);
    assert!(!ui.get_public_listings_can_post());
    click(ui, "Order item");
    press(ui, Key::End);
    for _ in 0..40 {
        press(ui, Key::Backspace);
    }
    type_text(ui, "Creeping Bullseye");
    assert_eq!(ui.get_public_listings_variant(), "Rank 5");
    wait(&world.shell, || {
        book_arrived(&world)
            && ui
                .get_public_listings_sells()
                .row_data(0)
                .is_some_and(|row| row.unit == "40p / unit")
    });
    // One fetch per book identity: rank 0 and rank 5. This item is absent from inventory.
    assert_eq!(world.requests.books_for("fixture-mod"), 2);
    click(ui, "Want to Sell");
    retype(ui, "Order price", "33");
    assert!(ui.get_public_listings_can_post());
    click(ui, "Post order");
    wait(&world.shell, || {
        world.requests.writes.lock().unwrap().len() == 1
    });
    assert_eq!(
        world.requests.writes.lock().unwrap()[0],
        json!({"itemId":"fixture-mod","type":"sell","platinum":33,"quantity":1,"visible":true,"rank":5})
    );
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
    let gate = world.requests.gate.close();
    click(ui, "Post order");
    assert!(ui.get_public_listings_order_pending());
    assert!(ui.get_public_listings_open());
    assert!(!ui.get_public_listings_can_post() || ui.get_public_listings_order_pending());
    // Pressing again while pending sends nothing more.
    click(ui, "Post order");
    drop(gate);
    wait(&world.shell, || {
        ui.get_public_listings_order_result()
            .starts_with("Posted Want to Buy")
    });
    assert!(!ui.get_public_listings_order_pending());
    assert!(
        !ui.get_public_listings_open(),
        "the popup closes after confirmation"
    );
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

    // A manual sell may exceed inventory stock; the stock message is advisory.
    click(ui, &format!("Sell listings for {BRATON}"));
    wait(&world.shell, || {
        book_arrived(&world) && ui.get_public_listings_price() != ""
    });
    click(ui, "Want to Sell");
    click(ui, "Visible");
    retype(ui, "Order price", "12");
    retype(ui, "Order quantity", "6");
    assert!(ui.get_public_listings_can_post());
    assert!(
        ui.get_public_listings_order_message()
            .contains("quantity exceeds stock"),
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

    assert!(!ui.get_public_listings_open());

    // An item absent from inventory can still be sold or bought.
    click(ui, &format!("Sell listings for {BRATON}"));
    wait(&world.shell, || book_arrived(&world));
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
    assert!(ui.get_public_listings_can_post());
    click(ui, "Want to Buy");
    retype(ui, "Order price", "30");
    assert!(ui.get_public_listings_can_post());
    assert_eq!(world.requests.writes.lock().unwrap().len(), 2);
    ui.hide().unwrap();
}

#[test]
fn companion_can_sell_a_ranked_catalogue_item_without_inventory() {
    if !super::in_subprocess(
        "market_composer::companion_can_sell_a_ranked_catalogue_item_without_inventory",
    ) {
        return;
    }
    let world = world(true, AccessMode::Companion);
    let ui = world.shell.window();
    click(ui, "Buy");
    ui.set_market_buy_query("creeping bullseye".into());
    ui.invoke_market_buy_search("creeping bullseye".into());
    wait(&world.shell, || ui.get_market_buy_items().row_count() == 1);
    assert_eq!(
        ui.get_market_buy_items().row_data(0).unwrap().name,
        "Creeping Bullseye"
    );
    assert_eq!(ui.invoke_market_buy_open(0), "");
    wait(&world.shell, || book_arrived(&world));
    assert_eq!(ui.get_public_listings_variant(), "Rank 0");
    click(ui, "Want to Sell");
    retype(ui, "Order price", "17");
    retype(ui, "Order quantity", "3");
    assert!(
        ui.get_public_listings_can_post(),
        "{}",
        ui.get_public_listings_order_message()
    );
    click(ui, "Post order");
    wait(&world.shell, || {
        ui.get_public_listings_order_result()
            .starts_with("Posted Want to Sell")
    });
    let writes = world.requests.writes.lock().unwrap();
    assert_eq!(writes.len(), 1);
    assert_eq!(
        writes[0],
        json!({"itemId":"fixture-mod","type":"sell","platinum":17,"quantity":3,"visible":true,"rank":0})
    );
}

#[test]
fn finishing_a_post_does_not_close_a_new_composer() {
    if !super::in_subprocess("market_composer::finishing_a_post_does_not_close_a_new_composer") {
        return;
    }
    let world = world(true, AccessMode::Full);
    let ui = world.shell.window();
    click(ui, &format!("Buy listings for {BRATON}"));
    wait(&world.shell, || {
        book_arrived(&world) && ui.get_public_listings_can_post()
    });
    let gate = world.requests.gate.close();
    click(ui, "Post order");
    assert!(ui.get_public_listings_open());
    assert!(ui.get_public_listings_order_pending());
    click(ui, "‹ Back");
    click(ui, &format!("Buy listings for {PARIS}"));
    assert!(ui.get_public_listings_open());
    assert_eq!(ui.get_public_listings_title(), PARIS);
    drop(gate);
    wait(&world.shell, || !ui.get_public_listings_order_pending());
    assert!(ui.get_public_listings_open());
    assert_eq!(ui.get_public_listings_title(), PARIS);
    assert!(!ui.get_public_listings_order_result().starts_with("Posted"));
    assert_eq!(world.requests.writes.lock().unwrap().len(), 1);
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

    // Wide: the composer sits to the left of the listings.
    let title = element(ui, "Show sell listings").absolute_position();
    let wide = element(ui, "Order item").absolute_position();
    assert!(
        wide.x + 300.0 < title.x,
        "side by side: {wide:?} vs {title:?}"
    );

    ui.window().set_size(PhysicalSize::new(760, 700));
    let title = element(ui, "Show sell listings").absolute_position();
    let narrow = element(ui, "Order item").absolute_position();
    assert!(
        narrow.y + 100.0 < title.y,
        "stacked: {narrow:?} vs {title:?}"
    );
    assert!(
        (narrow.x - title.x).abs() < 100.0,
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

    // The dialog opens on the composer's first control; Tab walks the composer, then the listings.
    assert!(ringed(ui, "Want to Sell"));
    for _ in 0..3 {
        press(ui, Key::Tab);
    }
    assert!(ringed(ui, "Hidden"), "Tab reaches the visibility toggle");
    // Item, its list button, price and quantity follow, then Post.
    for _ in 0..5 {
        press(ui, Key::Tab);
    }
    assert!(ringed(ui, "Post order"));
    assert!(world.requests.writes.lock().unwrap().is_empty());
    press(ui, Key::Tab);
    assert!(
        ringed(ui, "‹ Back"),
        "Tab leaves the composer for the listings"
    );
    // The last listing control wraps back to the composer; Shift+Tab from it goes to Back.
    let mut wrapped = false;
    for _ in 0..40 {
        press(ui, Key::Tab);
        if ringed(ui, "Want to Sell") {
            wrapped = true;
            break;
        }
    }
    assert!(wrapped, "Tab wraps from the listings to the composer");
    press(ui, Key::Backtab);
    assert!(ringed(ui, "‹ Back"));
    retype(ui, "Order quantity", "5");
    assert!(ui.get_public_listings_quantity().contains('5'));
    press(ui, Key::Tab);
    assert!(ringed(ui, "Post order"));
    press(ui, " ");
    wait(&world.shell, || !ui.get_public_listings_open());
    assert_eq!(world.requests.writes.lock().unwrap().len(), 1);
    ui.hide().unwrap();
}

/// The vertical extent of a control, as `(top, bottom)`.
fn span(ui: &MainWindow, label: &str) -> (f32, f32) {
    let item = element(ui, label);
    let top = item.absolute_position().y;
    (top, top + item.size().height)
}

/// Whether the row is drawn inside the suggestion list's own viewport.
#[track_caller]
fn row_in_view(ui: &MainWindow, name: &str) -> bool {
    let (list_top, list_bottom) = span(ui, "Item suggestions");
    // Rows the viewport clips away are not reported at all.
    if !exists(ui, &format!("Choose {name}")) {
        return false;
    }
    let (top, bottom) = span(ui, &format!("Choose {name}"));
    top >= list_top - 0.5 && bottom <= list_bottom + 0.5
}

#[test]
fn the_item_dropdown_opens_on_focus_scrolls_and_follows_the_arrow_keys() {
    if !super::in_subprocess(
        "market_composer::the_item_dropdown_opens_on_focus_scrolls_and_follows_the_arrow_keys",
    ) {
        return;
    }
    let world = world(true, AccessMode::Full);
    let ui = world.shell.window();
    click(ui, &format!("Buy listings for {BRATON}"));
    wait(&world.shell, || book_arrived(&world));
    assert!(
        !exists(ui, "Item suggestions"),
        "closed until the field is used"
    );

    // Focusing the field with nothing typed lists the table, far more than eight rows.
    ui.set_public_listings_item_text("".into());
    click(ui, "Order item");
    let count = ui.get_public_listings_item_suggestions().row_count();
    assert_eq!(count, 43, "every fixture item is listed");
    snapshot(ui, "composer-dropdown-1280.png");

    // The list is capped at about eight rows and the rest is reached by the wheel.
    let (top, bottom) = span(ui, "Item suggestions");
    assert!(
        (100.0..=230.0).contains(&(bottom - top)),
        "capped height {}",
        bottom - top
    );
    assert!(row_in_view(ui, BRATON));
    assert!(!row_in_view(ui, PARIS), "the last row starts out of view");
    let list = element(ui, "Item suggestions");
    let position = list.absolute_position();
    let at = slint::LogicalPosition::new(position.x + 40.0, position.y + 40.0);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position: at });
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: at,
        delta_x: 0.0,
        delta_y: -10_000.0,
    });
    assert!(row_in_view(ui, PARIS), "scrolling reaches the last item");
    assert!(!row_in_view(ui, BRATON));

    // The chevron toggles the list even while the field keeps focus.
    click(ui, "Show item suggestions");
    assert!(
        !exists(ui, "Item suggestions"),
        "chevron closes the open list"
    );
    click(ui, "Show item suggestions");
    assert!(exists(ui, "Item suggestions"), "chevron reopens it");
    assert!(
        !ringed(ui, "Show item suggestions"),
        "no ring after a click"
    );
    click(ui, "Show item suggestions");
    assert!(!exists(ui, "Item suggestions"));
    click(ui, "Show item suggestions");
    assert!(exists(ui, "Item suggestions"));

    // Escape closes the list; Down reopens it at the first row and keeps the highlight in view.
    press(ui, Key::Escape);
    assert!(!exists(ui, "Item suggestions"));
    assert!(ui.get_public_listings_open(), "Escape closed only the list");
    press(ui, Key::DownArrow);
    assert!(exists(ui, "Item suggestions"));
    assert!(row_in_view(ui, BRATON));
    for _ in 0..12 {
        press(ui, Key::DownArrow);
    }
    // Index 12 is "Filler Item 10", past the eight rows that fit.
    assert!(
        row_in_view(ui, "Filler Item 10"),
        "highlight scrolled into view"
    );
    assert!(!row_in_view(ui, BRATON));
    for _ in 0..12 {
        press(ui, Key::UpArrow);
    }
    assert!(row_in_view(ui, BRATON), "and back up again");
    for _ in 0..12 {
        press(ui, Key::DownArrow);
    }
    press(ui, Key::Return);
    assert_eq!(ui.get_public_listings_item_text(), "Filler Item 10");
    assert!(!exists(ui, "Item suggestions"));
    ui.hide().unwrap();
}

#[test]
fn pointer_focus_and_hover_draw_no_gold_ring_but_tab_focus_does() {
    if !super::in_subprocess(
        "market_composer::pointer_focus_and_hover_draw_no_gold_ring_but_tab_focus_does",
    ) {
        return;
    }
    let world = world(true, AccessMode::Full);
    let ui = world.shell.window();
    click(ui, &format!("Buy listings for {BRATON}"));
    wait(&world.shell, || book_arrived(&world));
    let controls = [
        "Want to Buy",
        "Hidden",
        "Show item suggestions",
        "Refresh listings",
        "Show buy listings",
        "Post order",
    ];
    // Keyboard focus on open: the ring.
    assert!(ringed(ui, "Want to Sell"));
    // Tab after a click shows the ring on the next control.
    click(ui, "Want to Buy");
    press(ui, Key::Tab);
    assert!(ringed(ui, "Hidden") || ringed(ui, "Visible"));
    // Pointer clicks and hovers: no ring on the control or the composer's scroll area.
    for label in controls {
        let item = element(ui, label);
        let size = item.size();
        let mut at = item.absolute_position();
        at.x += size.width / 2.0;
        at.y += size.height / 2.0;
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position: at });
        assert!(!ringed(ui, label), "{label} hovered");
        click(ui, label);
        assert!(!ringed(ui, label), "{label} clicked");
        assert!(
            !ringed(
                ui,
                "Place order form. Use arrow keys, Page Up, Page Down, Home and End to scroll"
            ),
            "composer area after {label}"
        );
        press(ui, Key::Escape);
        if !ui.get_public_listings_open() {
            click(ui, &format!("Buy listings for {BRATON}"));
        }
    }
    for label in ["Order item", "Order price", "Order quantity"] {
        click(ui, label);
        assert!(
            !ringed(
                ui,
                "Place order form. Use arrow keys, Page Up, Page Down, Home and End to scroll"
            ),
            "composer area after clicking {label}"
        );
    }
    ui.hide().unwrap();
}

/// The open popup's panel, read from its accessible group: the origin and size.
#[track_caller]
fn panel(ui: &MainWindow) -> (LogicalPosition, LogicalSize) {
    let item = element(ui, "Public listings for Braton Prime Blueprint");
    (item.absolute_position(), item.size())
}

/// Controls of the popup. A click on bare panel space must land on none of them.
const CONTROLS: [&str; 14] = [
    "‹ Back",
    "Refresh listings",
    "Open item on warframe.market",
    "Show sell listings",
    "Show buy listings",
    "Want to Sell",
    "Want to Buy",
    "Visible",
    "Hidden",
    "Order item",
    "Show item suggestions",
    "Order price",
    "Order quantity",
    "Post order",
];

/// Whether an element with this label is drawn over `point`.
#[track_caller]
fn covers(ui: &MainWindow, label: &str, point: LogicalPosition) -> bool {
    ElementHandle::find_by_accessible_label(ui, label).any(|item| {
        let (at, size) = (item.absolute_position(), item.size());
        point.x >= at.x
            && point.x < at.x + size.width
            && point.y >= at.y
            && point.y < at.y + size.height
    })
}

/// A point inside the panel that is no control: the middle of the listing title.
#[track_caller]
fn bare_panel_point(ui: &MainWindow) -> LogicalPosition {
    let (origin, extent) = panel(ui);
    // The listing column starts where the Sell tab does, to the right of the composer. The market
    // page behind the popup has elements with the same label; the column tells them apart.
    let column = element(ui, "Show sell listings").absolute_position().x;
    let title = ElementHandle::find_by_accessible_label(ui, BRATON)
        .find(|item| {
            let (at, size) = (item.absolute_position(), item.size());
            at.x >= column - 0.5
                && at.x >= origin.x
                && at.y >= origin.y
                && at.x + size.width <= origin.x + extent.width
                && at.y + size.height <= origin.y + extent.height
        })
        .expect("the listing title is drawn in the listing column");
    let (at, size) = (title.absolute_position(), title.size());
    let point = LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    for label in CONTROLS {
        assert!(
            !covers(ui, label, point),
            "{label} is drawn over the bare point {point:?}"
        );
    }
    point
}

/// A point on the window, left of the panel.
#[track_caller]
fn outside_panel_point(ui: &MainWindow) -> LogicalPosition {
    let (origin, extent) = panel(ui);
    let point = LogicalPosition::new(origin.x / 2.0, origin.y + extent.height / 2.0);
    assert!(point.x < origin.x, "{point:?} is outside the panel");
    point
}

#[test]
fn a_click_outside_the_panel_closes_the_listings_like_the_recipe_dialog() {
    if !super::in_subprocess(
        "market_composer::a_click_outside_the_panel_closes_the_listings_like_the_recipe_dialog",
    ) {
        return;
    }
    let world = world(true, AccessMode::Full);
    let ui = world.shell.window();
    click(ui, &format!("Sell listings for {BRATON}"));
    wait(&world.shell, || book_arrived(&world));
    assert!(ui.get_public_listings_open());

    // Bare space inside the panel is not outside it: a click there dismisses nothing.
    click_at(ui, bare_panel_point(ui), true);
    assert!(
        ui.get_public_listings_open(),
        "bare panel space does not dismiss"
    );

    // A secondary click outside the panel leaves the listings open.
    let outside = outside_panel_point(ui);
    for event in [
        WindowEvent::PointerPressed {
            position: outside,
            button: PointerEventButton::Right,
        },
        WindowEvent::PointerReleased {
            position: outside,
            button: PointerEventButton::Right,
        },
    ] {
        ui.window().dispatch_event(event);
    }
    assert!(
        ui.get_public_listings_open(),
        "secondary click leaves it open"
    );

    // A primary press outside is consumed; the listings close on its release.
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: outside,
        button: PointerEventButton::Left,
    });
    assert!(
        ui.get_public_listings_open(),
        "dismiss on release, after consuming the press"
    );
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: outside,
        button: PointerEventButton::Left,
    });
    assert!(
        !ui.get_public_listings_open(),
        "outside click closes the listings"
    );

    // The Market page behind is unchanged: still on Market, and nothing was fetched again.
    assert_eq!(ui.get_page(), Page::Market.index() as i32);
    assert_eq!(world.requests.books_for("fixture-part"), 1);
    ui.hide().unwrap();
}

#[test]
fn a_click_on_bare_panel_space_closes_only_the_item_dropdown() {
    if !super::in_subprocess(
        "market_composer::a_click_on_bare_panel_space_closes_only_the_item_dropdown",
    ) {
        return;
    }
    let world = world(true, AccessMode::Full);
    let ui = world.shell.window();
    click(ui, &format!("Buy listings for {BRATON}"));
    wait(&world.shell, || book_arrived(&world));

    click(ui, "Order item");
    assert!(
        exists(ui, "Item suggestions"),
        "focusing the field opens the dropdown"
    );
    click_at(ui, bare_panel_point(ui), true);
    assert!(
        !exists(ui, "Item suggestions"),
        "bare panel space closes the dropdown"
    );
    assert!(
        ui.get_public_listings_open(),
        "and leaves the listings open"
    );

    // The chevron still reopens the list, and a row still chooses its item.
    click(ui, "Show item suggestions");
    assert!(exists(ui, "Item suggestions"));
    click(ui, &format!("Choose {BRATON}"));
    assert!(
        !exists(ui, "Item suggestions"),
        "choosing a row closes the list"
    );
    assert_eq!(ui.get_public_listings_item_text(), BRATON);
    assert!(ui.get_public_listings_open());

    // An outside click closes the dropdown with the listings; a reopened popup starts closed.
    click(ui, "Show item suggestions");
    assert!(exists(ui, "Item suggestions"));
    let outside = outside_panel_point(ui);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: outside,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: outside,
        button: PointerEventButton::Left,
    });
    assert!(!ui.get_public_listings_open());
    click(ui, &format!("Buy listings for {BRATON}"));
    assert!(ui.get_public_listings_open());
    assert!(
        !exists(ui, "Item suggestions"),
        "a reopened popup has no dropdown"
    );
    ui.hide().unwrap();
}

#[derive(Default)]
struct CompareFixture {
    orders: Mutex<Vec<Value>>,
    patches: Mutex<Vec<(String, Value)>>,
    reject: std::sync::atomic::AtomicBool,
    gate: harness::RequestGate,
}

struct CompareTransport(Arc<CompareFixture>);

impl MarketTransport for CompareTransport {
    fn send(&self, request: MarketRequest) -> Result<MarketResponse, MarketError> {
        let path = request
            .url
            .strip_prefix("https://api.warframe.market")
            .unwrap();
        let (status, body) = match (request.method, path) {
            (Method::Get, "/v2/me") => (200, "{}".to_owned()),
            (Method::Get, "/v2/items") => (200, r#"{"data":[{"id":"fixture-set","slug":"fixture_set","gameRef":"/Lotus/Fixture/Set","tags":["set"],"i18n":{"en":{"name":"Fixture Set"}}}]}"#.to_owned()),
            (Method::Get, "/v2/orders/my") => (200, json!({"data": *self.0.orders.lock().unwrap()}).to_string()),
            (Method::Get, "/v2/orders/itemId/fixture-set/top") => (200, r#"{"data":{"sell":[{"id":"competitor","type":"sell","platinum":25,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"ingame"}}],"buy":[]}}"#.to_owned()),
            (Method::Patch, path) if path.starts_with("/v2/order/") => {
                let patch: Value = serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
                self.0.patches.lock().unwrap().push((path.to_owned(), patch.clone()));
                self.0.gate.wait();
                if self.0.reject.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    (429, String::new())
                } else {
                    let id = path.strip_prefix("/v2/order/").unwrap();
                    let mut orders = self.0.orders.lock().unwrap();
                    let order = orders.iter_mut().find(|order| order["id"] == id).unwrap();
                    order["platinum"] = patch["platinum"].clone();
                    (200, "{}".into())
                }
            }
            _ => return Err(MarketError::Unreachable),
        };
        Ok(MarketResponse {
            status,
            authorization: None,
            body: body.into_bytes(),
        })
    }
}

#[test]
fn compare_and_inline_edit_update_the_existing_set_price() {
    if !super::in_subprocess(
        "market_composer::compare_and_inline_edit_update_the_existing_set_price",
    ) {
        return;
    }
    harness::set_headless_platform(false);
    let fixture = Arc::new(CompareFixture::default());
    *fixture.orders.lock().unwrap() = vec![
        json!({"id":"000000000000000000000001","itemId":"fixture-set","type":"sell","platinum":28,"quantity":2,"perTrade":1,"visible":false}),
        json!({"id":"000000000000000000000002","itemId":"fixture-set","type":"buy","platinum":31,"quantity":3,"perTrade":1,"visible":true}),
    ];
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Companion,
                preferences: Preferences::default(),
            })
            .with_market_transport(CompareTransport(Arc::clone(&fixture))),
    );
    fake.secrets()
        .store(&runtime::Secret::new("fixture-token"))
        .unwrap();
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Market,
            market_orders: true,
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.show().unwrap();
    wait(&shell, || ui.get_market_linked());
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || {
        !ui.get_market_busy() && ui.get_market_orders().row_count() == 2
    });
    let sell_id = "000000000000000000000001";
    ui.invoke_public_listings_compare(sell_id.into());
    assert!(ui.get_public_listings_open());
    assert_eq!(ui.get_public_listings_price(), "28");
    assert!(exists(ui, "Update order"));
    assert!(!exists(ui, "Post order"));
    assert!(exists(ui, "Sell · 2 listed · Hidden"));
    assert!(exists(ui, "Order quantity"));
    assert_eq!(ui.get_public_listings_quantity(), "2");
    assert!(ui.get_public_listings_can_post());
    assert!(ui.get_public_listings_order_message().is_empty());
    click(ui, "Update listing");
    ui.invoke_public_listings_post();
    retype(ui, "Order price", "028");
    retype(ui, "Order quantity", "02");
    assert!(ui.get_public_listings_can_post());
    press(ui, Key::Return);
    assert!(ui.get_public_listings_open());
    assert!(ui.get_public_listings_order_result().is_empty());
    assert!(!ui.get_public_listings_order_pending());
    assert!(fixture.patches.lock().unwrap().is_empty());
    retype(ui, "Order price", "0");
    assert!(!ui.get_public_listings_can_post());
    press(ui, Key::Return);
    assert!(fixture.patches.lock().unwrap().is_empty());
    retype(ui, "Order price", "24");
    fixture
        .reject
        .store(true, std::sync::atomic::Ordering::SeqCst);
    click(ui, "Update listing");
    wait(&shell, || !ui.get_public_listings_order_pending());
    assert!(ui.get_public_listings_open());
    assert_eq!(ui.get_public_listings_price(), "24");
    assert!(ui.get_public_listings_order_result().contains("limiting"));
    let gate = fixture.gate.close();
    click(ui, "Update listing");
    assert!(ui.get_public_listings_order_pending());
    assert!(ui.get_public_listings_open());
    drop(gate);
    wait(&shell, || !ui.get_public_listings_open());
    assert_eq!(
        fixture.patches.lock().unwrap().as_slice(),
        &[
            (format!("/v2/order/{sell_id}"), json!({"platinum":24})),
            (format!("/v2/order/{sell_id}"), json!({"platinum":24})),
        ]
    );
    assert_eq!(fixture.orders.lock().unwrap()[0]["quantity"], 2);
    assert_eq!(fixture.orders.lock().unwrap()[0]["visible"], false);
    ui.invoke_market_select_order(sell_id.into());
    ui.set_market_order_price("024".into());
    let result = ui.get_market_result();
    ui.invoke_market_action(ui::MarketAction::UpdateOrder);
    assert_eq!(ui.get_market_order_mode(), 1);
    assert_eq!(ui.get_market_order_price(), "024");
    assert_eq!(ui.get_market_result(), result);
    assert!(!ui.get_market_busy());
    assert_eq!(fixture.patches.lock().unwrap().len(), 2);
    ui.set_market_order_price("22".into());
    ui.invoke_market_action(ui::MarketAction::UpdateOrder);
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(
        fixture.patches.lock().unwrap().last().unwrap(),
        &(format!("/v2/order/{sell_id}"), json!({"platinum":22}))
    );
    let buy_id = "000000000000000000000002";
    ui.invoke_public_listings_compare(buy_id.into());
    assert_eq!(ui.get_public_listings_price(), "31");
    assert!(exists(ui, "Buy · 3 listed · Visible"));
    assert!(!exists(ui, "Order quantity"));
    retype(ui, "Order price", "30");
    press(ui, Key::Return);
    wait(&shell, || !ui.get_public_listings_open());
    assert_eq!(
        fixture.patches.lock().unwrap().last().unwrap(),
        &(format!("/v2/order/{buy_id}"), json!({"platinum":30}))
    );
    ui.hide().unwrap();
    runtime.shutdown();
}
