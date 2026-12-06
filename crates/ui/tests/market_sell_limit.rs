//! The inventory card and the order composer must agree on how many copies can be listed.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use i_slint_backend_testing::{ElementHandle, TestingBackend, TestingBackendOptions};
use runtime::Runtime;
use runtime::access::{AccessMode, PersistedSetup, Preferences};
use runtime::collection::{CollectionIntent, CollectionRow};
use runtime::fake::FakeBackend;
use runtime::market::MarketBackend;
use serde_json::Value;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Model, PhysicalSize};
use ui::MainWindow;
use ui::shell::{Shell, ShellOptions};
use ui::view::Page;
use warframe_market::{MarketError, MarketRequest, MarketResponse, MarketTransport, Method};

const GRACE_PATH: &str = "/Lotus/Upgrades/CosmeticEnhancers/Defensive/HealthRegenOnDamage";
const GRACE: &str = "Arcane Grace";

#[derive(Default)]
struct Requests {
    writes: Mutex<Vec<Value>>,
}

/// The public warframe.market entry for Arcane Grace and an account with no orders.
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
                    {"id":"55a46a58e77989027c23b89c","slug":"arcane_grace","gameRef":"/Lotus/Upgrades/CosmeticEnhancers/Defensive/HealthRegenOnDamage","bulkTradable":true,"maxRank":5,"i18n":{"en":{"name":"Arcane Grace"}}}
                ]}"#
            }
            (Method::Get, "/v2/me") => "{}",
            (Method::Get, "/v2/orders/my") => r#"{"data":[]}"#,
            (Method::Get, "/v2/orders/itemId/55a46a58e77989027c23b89c") => {
                r#"{"data":[{"id":"s1","type":"sell","platinum":20,"quantity":1,"perTrade":1,"visible":true,"rank":0,"user":{"status":"online","ingameName":"Fixture_Seller"}},
                    {"id":"s5","type":"sell","platinum":50,"quantity":1,"perTrade":1,"visible":true,"rank":5,"user":{"status":"online","ingameName":"Fixture_Maxed"}}]}"#
            }
            (Method::Post, "/v2/order") => {
                self.0
                    .writes
                    .lock()
                    .unwrap()
                    .push(serde_json::from_slice(request.body.as_deref().unwrap()).unwrap());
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

fn click(ui: &MainWindow, label: &str) {
    ui.window().take_snapshot().unwrap();
    let item = ElementHandle::find_by_accessible_label(ui, label)
        .next()
        .unwrap_or_else(|| panic!("missing {label}"));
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

/// Replaces what a text field holds with `text`, through the keyboard.
fn retype(ui: &MainWindow, label: &str, text: &str) {
    click(ui, label);
    press(ui, Key::End);
    for _ in 0..16 {
        press(ui, Key::Backspace);
    }
    for c in text.chars() {
        press(ui, c.to_string());
    }
}

/// A linked account with no orders and the given holdings on the Market page.
fn world(rows: Vec<CollectionRow>) -> Shell {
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
            .with_game_rows_at(rows, "2026-12-05T08:00:00Z")
            .with_market_transport(Transport(requests)),
    );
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
    wait(&shell, || ui.get_selling_rows().row_count() == 1);
    wait(&shell, || ui.get_market_linked());
    shell
}

/// Arcane Grace as the inventory reads it: no fusion limit in the catalogue, so a maxed copy
/// carries its rank but no ceiling.
fn grace(id: &str, quantity: u32, equipped: u32, rank: Option<u32>) -> CollectionRow {
    CollectionRow {
        id: id.into(),
        name: GRACE.into(),
        category: Some(runtime::collection::Category::Arcane),
        quantity,
        equipped: Some(equipped),
        rank,
        ..Default::default()
    }
}

/// Opens the composer for the one held row on its Want to Sell side; returns the card's stock.
fn open_composer(shell: &Shell) -> String {
    let ui = shell.window();
    wait(shell, || {
        ui.get_selling_rows()
            .iter()
            .any(|row| row.stock.contains(" to list"))
    });
    let card = ui.get_selling_rows().row_data(0).unwrap().stock.to_string();
    click(ui, &format!("Sell listings for {GRACE}"));
    wait(shell, || {
        ui.get_public_listings_status() == "Current listings"
            && ui.get_public_listings_price() != ""
    });
    card
}

fn check(name: &str, test: impl FnOnce()) {
    if super::in_subprocess(&format!("market_sell_limit::{name}")) {
        test();
    }
}

#[test]
fn a_spare_arcane_the_card_offers_is_listable() {
    check("a_spare_arcane_the_card_offers_is_listable", || {
        let shell = world(vec![grace(GRACE_PATH, 1, 0, None)]);
        let ui = shell.window();
        assert_eq!(open_composer(&shell), "1 to list");
        assert!(
            ui.get_public_listings_can_post(),
            "{}",
            ui.get_public_listings_order_message()
        );
    });
}

#[test]
fn a_maxed_arcane_without_a_catalogue_ceiling_is_listable() {
    check(
        "a_maxed_arcane_without_a_catalogue_ceiling_is_listable",
        || {
            let shell = world(vec![grace(&format!("{GRACE_PATH}#5"), 1, 0, Some(5))]);
            let ui = shell.window();
            assert_eq!(open_composer(&shell), "1 to list");
            assert!(
                ui.get_public_listings_can_post(),
                "{}",
                ui.get_public_listings_order_message()
            );
        },
    );
}

#[test]
fn the_composer_limit_equals_the_cards_spare_count() {
    check("the_composer_limit_equals_the_cards_spare_count", || {
        let shell = world(vec![grace(GRACE_PATH, 3, 1, None)]);
        let ui = shell.window();
        assert_eq!(open_composer(&shell), "2 to list");
        retype(ui, "Order quantity", "2");
        assert!(ui.get_public_listings_can_post());
        retype(ui, "Order quantity", "3");
        assert!(!ui.get_public_listings_can_post());
        assert!(
            ui.get_public_listings_order_message().contains("Up to 2"),
            "{}",
            ui.get_public_listings_order_message()
        );
    });
}

#[test]
fn a_refusal_names_what_is_equipped() {
    check("a_refusal_names_what_is_equipped", || {
        let shell = world(vec![grace(GRACE_PATH, 2, 2, None)]);
        let ui = shell.window();
        assert_eq!(open_composer(&shell), "0 to list");
        assert!(!ui.get_public_listings_can_post());
        let message = ui.get_public_listings_order_message();
        assert!(
            message.contains("of 2 held, 2 are equipped, 0 are in sell orders"),
            "{message}"
        );
    });
}
