//! Market UI-to-runtime integration using an entirely in-memory transport and fake game.
use crate::harness;
use crate::harness::wait;
use i_slint_backend_testing::ElementHandle;
use runtime::access::{AccessMode, PersistedSetup, Preferences};
use runtime::collection::{CollectionIntent, CollectionRow};
use runtime::fake::FakeBackend;
use runtime::market::{LinkState, MarketBackend};
use runtime::{Runtime, Secret, SecretBacking, SecretError, SecretStore};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use ui::shell::{Shell, ShellOptions};
use ui::view::Page;
use warframe_market::{MarketError, MarketRequest, MarketResponse, MarketTransport, Method};

fn first_trade(ui: &ui::MainWindow) -> ui::TradePromptRow {
    ui.get_trade_sale_prompts().row_data(0).unwrap_or_default()
}
fn confirm_trade(ui: &ui::MainWindow) {
    ui.invoke_trade_sale_yes_for(first_trade(ui).id);
}

const PATH: &str = "/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint";
const ITEM: &str = "54a73e65e779893a797fff33";
const ITEMS: &str = r#"{"apiVersion":"0.25.0","data":[{"id":"54a73e65e779893a797fff33","slug":"braton_prime_blueprint","gameRef":"/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint","i18n":{"en":{"name":"Braton Prime Blueprint"}}}],"error":null}"#;

#[derive(Default)]
struct FakeKeyring {
    secret: Mutex<Option<Secret>>,
    fail_clear: AtomicBool,
    fail_load: AtomicBool,
    loads: AtomicUsize,
}
struct Keyring(Arc<FakeKeyring>);
impl SecretStore for Keyring {
    fn load(&self) -> Result<Option<Secret>, SecretError> {
        self.0.loads.fetch_add(1, Ordering::SeqCst);
        if self.0.fail_load.load(Ordering::SeqCst) {
            return Err(SecretError("fake keyring unavailable".into()));
        }
        Ok(self.0.secret.lock().unwrap().clone())
    }
    fn store(&self, secret: &Secret) -> Result<(), SecretError> {
        *self.0.secret.lock().unwrap() = Some(secret.clone());
        Ok(())
    }
    fn clear(&self) -> Result<(), SecretError> {
        if self.0.fail_clear.load(Ordering::SeqCst) {
            return Err(SecretError("fake keyring unavailable".into()));
        }
        self.0.secret.lock().unwrap().take();
        Ok(())
    }
    fn backing(&self) -> SecretBacking {
        SecretBacking::Keyring
    }
}

#[derive(Default)]
struct Fixture {
    orders: Vec<Value>,
    writes: Vec<(String, Value)>,
    requests: usize,
    order_reads: usize,
    books: usize,
    public_orders: Vec<Value>,
    fail_token: bool,
    fail_next_patch: bool,
    fail_next_close: bool,
    hold_next_close: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
    uncertain_next_patch: bool,
    hold_next_patch: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
    fail_next_read: bool,
    hold_next_read: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
}
struct Transport(Arc<Mutex<Fixture>>);
impl MarketTransport for Transport {
    fn send(&self, request: MarketRequest) -> Result<MarketResponse, MarketError> {
        let mut state = self.0.lock().unwrap();
        state.requests += 1;
        let path = request
            .url
            .strip_prefix("https://api.warframe.market")
            .unwrap();
        let (status, body) = match (request.method, path) {
            (Method::Post, "/v1/auth/signin") => (401, String::new()),
            (Method::Get, "/v2/me") => {
                if state.fail_token {
                    state.fail_token = false;
                    (429, String::new())
                } else {
                    (200, "{}".into())
                }
            }
            (Method::Get, "/v2/items") => (200, ITEMS.into()),
            (Method::Get, "/v2/orders/itemId/54a73e65e779893a797fff33/top") => {
                assert!(request.token.is_none());
                state.books += 1;
                let side = |kind: &str| -> Vec<&Value> {
                    state
                        .public_orders
                        .iter()
                        .filter(|order| order["type"] == kind)
                        .collect()
                };
                (
                    200,
                    json!({ "data": { "sell": side("sell"), "buy": side("buy") } }).to_string(),
                )
            }
            (Method::Get, "/v2/orders/my") => {
                state.order_reads += 1;
                if state.fail_next_read {
                    state.fail_next_read = false;
                    return Ok(MarketResponse {
                        status: 429,
                        authorization: None,
                        body: Vec::new(),
                    });
                }
                let body =
                    json!({"apiVersion":"0.25.0", "data": state.orders, "error":null}).to_string();
                let hold = state.hold_next_read.take();
                drop(state);
                if let Some((entered, release)) = hold {
                    entered.send(()).unwrap();
                    release.recv_timeout(Duration::from_secs(10)).unwrap();
                }
                return Ok(MarketResponse {
                    status: 200,
                    authorization: None,
                    body: body.into_bytes(),
                });
            }
            (Method::Post, "/v2/order") => {
                let mut value: Value =
                    serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
                state.writes.push(("create".into(), value.clone()));
                value["id"] = json!("000000000000000000000007");
                value["perTrade"] = json!(1);
                value["updatedAt"] = json!("2026-07-30T10:00:00Z");
                state.orders.push(value);
                (200, "{}".into())
            }
            (Method::Patch, "/v2/order/000000000000000000000001") => {
                let value: Value =
                    serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
                state.writes.push(("update".into(), value.clone()));
                if let Some((entered, release)) = state.hold_next_patch.take() {
                    drop(state);
                    entered.send(()).unwrap();
                    release.recv_timeout(Duration::from_secs(10)).unwrap();
                    state = self.0.lock().unwrap();
                }
                if state.uncertain_next_patch {
                    state.uncertain_next_patch = false;
                    if let Some(price) = value.get("platinum") {
                        state.orders[0]["platinum"] = price.clone();
                    }
                    return Err(MarketError::Unreachable);
                }
                if state.fail_next_patch {
                    state.fail_next_patch = false;
                    (429, String::new())
                } else {
                    if let Some(price) = value.get("platinum") {
                        state.orders[0]["platinum"] = price.clone();
                    }
                    if let Some(quantity) = value.get("quantity") {
                        state.orders[0]["quantity"] = quantity.clone();
                    }
                    if let Some(visible) = value.get("visible") {
                        state.orders[0]["visible"] = visible.clone();
                    }
                    (200, "{}".into())
                }
            }
            (Method::Post, path) if path.starts_with("/v2/order/") && path.ends_with("/close") => {
                let order_id = path
                    .trim_start_matches("/v2/order/")
                    .trim_end_matches("/close");
                let value: Value =
                    serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
                state.writes.push(("close".into(), value.clone()));
                if let Some((entered, release)) = state.hold_next_close.take() {
                    drop(state);
                    entered.send(()).unwrap();
                    release.recv_timeout(Duration::from_secs(10)).unwrap();
                    state = self.0.lock().unwrap();
                }
                if state.fail_next_close {
                    state.fail_next_close = false;
                    (429, String::new())
                } else {
                    let index = state
                        .orders
                        .iter()
                        .position(|row| row["id"] == order_id)
                        .unwrap();
                    let remaining = state.orders[index]["quantity"].as_u64().unwrap()
                        - value["quantity"].as_u64().unwrap();
                    if remaining == 0 {
                        state.orders.remove(index);
                    } else {
                        state.orders[index]["quantity"] = json!(remaining);
                    }
                    (200, "{}".into())
                }
            }
            (Method::Delete, "/v2/order/000000000000000000000001") => {
                state.writes.push(("delete".into(), Value::Null));
                state
                    .orders
                    .retain(|value| value["id"] != "000000000000000000000001");
                (200, "{}".into())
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

#[track_caller]
fn type_into(ui: &ui::MainWindow, label: &str, text: &str) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let control = ElementHandle::find_by_accessible_label(ui, label)
        .next()
        .unwrap();
    let position = control.absolute_position();
    let size = control.size();
    let position = slint::LogicalPosition::new(
        position.x + size.width / 2.0,
        position.y + size.height / 2.0,
    );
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
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: text.into() });
}

fn field_pixels(ui: &ui::MainWindow, label: &str) -> Vec<u8> {
    let field = ElementHandle::find_by_accessible_label(ui, label)
        .next()
        .unwrap();
    let position = field.absolute_position();
    let size = field.size();
    let image = ui.window().take_snapshot().unwrap();
    let mut pixels = Vec::new();
    for y in position.y as usize..(position.y + size.height) as usize {
        let start = (y * image.width() as usize + position.x as usize) * 4;
        let end = start + size.width as usize * 4;
        pixels.extend_from_slice(&image.as_bytes()[start..end]);
    }
    pixels
}

#[test]
fn market_forms_dispatch_and_confirm_with_fake_account() {
    harness::set_headless_platform(false);
    let fixture = Arc::new(Mutex::new(Fixture {
        orders: vec![json!({
            "id":"000000000000000000000001", "itemId":ITEM, "type":"sell", "platinum":12, "quantity":1,
            "perTrade":1, "visible":true, "updatedAt":"2026-07-30T10:00:00Z"
        })],
        ..Fixture::default()
    }));
    let keyring = Arc::new(FakeKeyring::default());
    *keyring.secret.lock().unwrap() = Some(Secret::new("fixture-token"));
    keyring.fail_load.store(true, Ordering::SeqCst);
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_game_rows_at(
                vec![CollectionRow {
                    id: PATH.into(),
                    name: "Braton Prime Blueprint".into(),
                    quantity: 2,
                    ..Default::default()
                }],
                "2026-08-01T10:00:00Z",
            )
            .with_keyring(Box::new(Keyring(Arc::clone(&keyring))))
            .with_market_transport(Transport(Arc::clone(&fixture))),
    );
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
    ui.window().set_size(slint::PhysicalSize::new(900, 560));
    ui.window().take_snapshot().unwrap();
    wait(&shell, || {
        keyring.loads.load(Ordering::SeqCst) > 0
            && ui
                .get_market_result()
                .contains("credential store is unavailable")
            && !ui.get_market_busy()
    });
    assert!(!ui.get_market_linked());
    assert!(ui.get_market_account().contains("OS keyring"));
    assert_eq!(fake.secrets().backing(), SecretBacking::Keyring);
    assert_eq!(
        keyring.secret.lock().unwrap().as_ref().map(Secret::expose),
        Some("fixture-token")
    );
    let first_loads = keyring.loads.load(Ordering::SeqCst);
    keyring.fail_load.store(false, Ordering::SeqCst);
    let reenter_market = || {
        ui.set_page(Page::Collection.index() as i32);
        ui.invoke_page_changed(Page::Collection.index() as i32);
        ui.set_page(Page::Market.index() as i32);
        ui.invoke_page_changed(Page::Market.index() as i32);
    };
    reenter_market();
    wait(&shell, || ui.get_market_linked() && !ui.get_market_busy());
    assert!(keyring.loads.load(Ordering::SeqCst) > first_loads);
    assert!(ui.get_market_result().is_empty());
    fake.secrets().clear().unwrap();
    reenter_market();
    wait(&shell, || !ui.get_market_linked() && !ui.get_market_busy());

    assert!(ui.get_market_show_orders());
    assert!(!ui.get_market_account_open());
    type_into(ui, "Sign in", "");
    assert!(ui.get_market_account_open());

    for (width, height) in [(900, 560), (1280, 800)] {
        ui.window()
            .set_size(slint::PhysicalSize::new(width, height));
        ui.window().take_snapshot().unwrap();
        let email = ElementHandle::find_by_accessible_label(ui, "Account email")
            .next()
            .unwrap();
        let sign_in = ElementHandle::find_by_accessible_label(ui, "Sign in")
            .next()
            .unwrap();
        assert!(email.size().width <= 440.0);
        assert!(sign_in.absolute_position().y + sign_in.size().height < height as f32);
    }
    ui.window().set_size(slint::PhysicalSize::new(900, 560));
    ui.window().take_snapshot().unwrap();

    let requests = fixture.lock().unwrap().requests;
    ui.set_market_password("unsubmitted-password".into());
    ui.set_market_token("unsubmitted-token".into());
    ui.invoke_market_action(ui::MarketAction::SignIn);
    assert_eq!(ui.get_market_result().as_str(), "Enter your email.");
    assert!(ui.get_market_email().is_empty());
    assert!(ui.get_market_password().is_empty());
    assert!(ui.get_market_token().is_empty());
    assert_eq!(fixture.lock().unwrap().requests, requests);

    ui.set_market_email("unsubmitted-address".into());
    ui.set_market_token("unsubmitted-token".into());
    ui.invoke_market_action(ui::MarketAction::SignIn);
    assert_eq!(ui.get_market_result().as_str(), "Enter your password.");
    assert!(ui.get_market_email().is_empty());
    assert!(ui.get_market_password().is_empty());
    assert!(ui.get_market_token().is_empty());
    assert_eq!(fixture.lock().unwrap().requests, requests);
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Market token")
            .next()
            .is_none()
    );
    let token_toggle = ElementHandle::find_by_accessible_label(ui, "Link with token")
        .next()
        .unwrap();
    assert_eq!(token_toggle.accessible_expanded(), Some(false));
    token_toggle.invoke_accessible_default_action();
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Market token")
            .next()
            .is_some()
    );
    type_into(ui, "Account email", "");
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    for _ in 0..4 {
        ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Tab.into(),
        });
        ui.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Tab.into(),
        });
    }
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: "x".into() });
    assert_eq!(ui.get_market_token().as_str(), "x");
    ui.set_market_token("".into());
    ui.set_market_email("unsubmitted-address".into());
    ui.set_market_password("unsubmitted-password".into());
    for key in [Key::Tab, Key::Return] {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    }
    assert_eq!(ui.get_market_result().as_str(), "Enter your market token.");
    assert!(ui.get_market_email().is_empty());
    assert!(ui.get_market_password().is_empty());
    assert!(ui.get_market_token().is_empty());
    assert_eq!(fixture.lock().unwrap().requests, requests);
    ui.window().take_snapshot().unwrap();
    for label in ["Market token", "Link token", "Enter your market token."] {
        let element = ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap();
        assert!(
            element.absolute_position().y + element.size().height <= 518.0,
            "{label} must fit in the compact viewport"
        );
    }
    let long_error = "Failed: warframe.market is limiting requests; try again shortly";
    fixture.lock().unwrap().fail_token = true;
    ui.set_market_token("fake-token".into());
    ui.invoke_market_action(ui::MarketAction::LinkToken);
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(ui.get_market_result().as_str(), long_error);
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.6 });
    ui.window().set_size(slint::PhysicalSize::new(1440, 896));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(900.0, 560.0),
    });
    ui.window().take_snapshot().unwrap();
    for label in ["Market token", "Link token", long_error] {
        let element = ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap_or_else(|| panic!("{label} must be visible at 1.6 scale"));
        assert!(
            element.absolute_position().y + element.size().height <= 518.0,
            "{label} must fit in the compact viewport at 1.6 scale"
        );
    }
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    ui.window().set_size(slint::PhysicalSize::new(1280, 800));
    ui.window().take_snapshot().unwrap();
    ui.set_market_email("aaaaaa".into());
    ui.set_market_password("aaaaaa".into());
    ui.set_market_token("aaaaaa".into());
    let email_pixels = field_pixels(ui, "Account email");
    let password_pixels = field_pixels(ui, "Account password");
    let token_pixels = field_pixels(ui, "Market token");
    ui.set_market_email("WWWWWW".into());
    ui.set_market_password("WWWWWW".into());
    ui.set_market_token("WWWWWW".into());
    assert!(email_pixels != field_pixels(ui, "Account email"));
    assert!(password_pixels == field_pixels(ui, "Account password"));
    assert!(token_pixels == field_pixels(ui, "Market token"));
    ui.set_market_email("".into());
    ui.set_market_password("".into());
    ui.set_market_token("temporary-draft".into());
    let hide_toggle = ElementHandle::find_by_accessible_label(ui, "Hide token link")
        .next()
        .unwrap();
    assert_eq!(hide_toggle.accessible_expanded(), Some(true));
    let pos = hide_toggle.absolute_position();
    let size = hide_toggle.size();
    let position = slint::LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    assert!(ui.get_market_token().is_empty());
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: " ".into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: " ".into() });
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Market token")
            .next()
            .is_some()
    );

    type_into(ui, "Account email", "fake-address");
    let password_field = ElementHandle::find_by_accessible_label(ui, "Account password")
        .next()
        .unwrap();
    password_field.set_accessible_value("fake-password");
    assert_eq!(ui.get_market_email().as_str(), "fake-address");
    assert_eq!(ui.get_market_password().as_str(), "fake-password");
    for label in ["Account email", "Account password"] {
        let element = ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap();
        assert!(
            !element
                .accessible_value()
                .unwrap_or_default()
                .contains("fake-")
        );
    }
    ui.set_market_token("unused-token".into());
    ui.invoke_market_action(ui::MarketAction::SignIn);
    assert!(ui.get_market_email().is_empty());
    assert!(ui.get_market_password().is_empty());
    assert!(ui.get_market_token().is_empty());
    // A second action rejected while busy must scrub all its scratch properties too.
    ui.set_market_email("unused-address".into());
    ui.set_market_password("unused-password".into());
    ui.set_market_token("unused-token".into());
    ui.invoke_market_action(ui::MarketAction::LinkToken);
    assert!(ui.get_market_email().is_empty());
    assert!(ui.get_market_password().is_empty());
    assert!(ui.get_market_token().is_empty());
    wait(&shell, || !ui.get_market_busy());
    assert!(ui.get_market_result().contains("Failed"));
    assert!(!ui.get_market_result().contains("fake-password"));

    ui.set_market_token("fake-token".into());
    assert_eq!(ui.get_market_token().as_str(), "fake-token");
    let token_field = ElementHandle::find_by_accessible_label(ui, "Market token")
        .next()
        .unwrap();
    assert!(
        !token_field
            .accessible_value()
            .unwrap_or_default()
            .contains("fake-token")
    );
    ui.invoke_market_action(ui::MarketAction::LinkToken);
    assert!(ui.get_market_token().is_empty());
    wait(&shell, || {
        ui.window().take_snapshot().unwrap();
        !ui.get_market_busy() && ui.get_market_linked() && ui.get_market_orders().row_count() == 1
    });
    assert!(!ui.get_market_account_open());
    assert!(ui.get_market_summary().contains("12p listed"));
    runtime.dispatch(CollectionIntent::RefreshInventory);
    wait(&shell, || {
        runtime.snapshot().slices.selling.inventory_verified
    });
    // Selection must retain keyboard focus through the model publication, and
    // each following field/action must be scrolled into the compact viewport.
    ui.window().set_size(slint::PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(900.0, 560.0),
    });
    ui.window().take_snapshot().unwrap();
    type_into(ui, "Edit Braton Prime Blueprint", "");
    ui.window().take_snapshot().unwrap();
    let key = |key: Key| {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        ui.window().take_snapshot().unwrap();
    };
    // Editing happens in the row: the price field takes focus with its value selected.
    let editing = ui.get_market_orders().row_data(0).unwrap();
    let row = ElementHandle::find_by_accessible_label(
        ui,
        &format!("{}, {}", editing.name, editing.detail),
    )
    .next()
    .unwrap();
    let price = ElementHandle::find_by_accessible_label(ui, "Order platinum")
        .next()
        .unwrap();
    let quantity = ElementHandle::find_by_accessible_label(ui, "Order quantity")
        .next()
        .unwrap();
    let row_bottom = row.absolute_position().y + row.size().height;
    for field in [&price, &quantity] {
        assert!(field.absolute_position().y + field.size().height <= row_bottom);
        assert!(field.absolute_position().y + field.size().height <= 518.0);
    }
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "3".into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: "3".into() });
    assert_eq!(ui.get_market_order_price().as_str(), "3");
    let update = ElementHandle::find_by_accessible_label(ui, "Update Braton Prime Blueprint")
        .next()
        .unwrap();
    assert!(update.absolute_position().y + update.size().height <= 518.0);
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Cancel editing Braton Prime Blueprint")
            .next()
            .is_some()
    );
    ui.set_market_order_price("37".into());
    ui.set_market_order_quantity("2".into());
    type_into(ui, "Remove Braton Prime Blueprint", "");
    ui.window().take_snapshot().unwrap();
    assert!(ui.get_market_confirm_remove());
    key(Key::Tab); // Confirm remove
    let confirm = ElementHandle::find_by_accessible_label(ui, "Confirm remove")
        .next()
        .unwrap();
    assert!(
        confirm.absolute_position().y + confirm.size().height <= 518.0,
        "the focused confirmation must remain in view after the prompt expands"
    );
    let published = ui.get_market_orders().row_data(0).unwrap();
    let prompt = format!(
        "Remove published {}? The order lists {} units.",
        published.name, published.quantity
    );
    assert!(
        ElementHandle::find_by_accessible_label(ui, &prompt)
            .next()
            .is_some()
    );
    assert!(published.detail.contains("12p"));
    assert!(published.detail.contains("1 units"));
    assert_eq!(ui.get_market_order_price().as_str(), "37");
    assert_eq!(ui.get_market_order_quantity().as_str(), "2");
    key(Key::Tab); // Cancel
    let cancel = ElementHandle::find_by_accessible_label(ui, "Cancel")
        .next()
        .unwrap();
    assert!(cancel.absolute_position().y + cancel.size().height <= 518.0);
    key(Key::Return);
    assert!(!ui.get_market_confirm_remove());
    assert_eq!(ui.get_market_order_price().as_str(), "37");
    assert_eq!(ui.get_market_order_quantity().as_str(), "2");
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Order platinum")
            .next()
            .is_some()
    );
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Order quantity")
            .next()
            .is_some()
    );
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Confirm remove")
            .next()
            .is_none()
    );
    key(Key::Return); // Focus returns to the row's Remove after cancelling.
    assert!(ui.get_market_confirm_remove());
    assert!(
        ElementHandle::find_by_accessible_label(ui, &prompt)
            .next()
            .is_some()
    );
    ui.invoke_market_action(ui::MarketAction::CancelRemove);
    let selected_order = ui.get_market_selected_order();
    type_into(ui, "Inventory", "");
    assert!(!ui.get_market_show_orders());
    ui.set_page(Page::Collection.index() as i32);
    ui.invoke_page_changed(Page::Collection.index() as i32);
    ui.set_page(Page::Market.index() as i32);
    ui.invoke_page_changed(Page::Market.index() as i32);
    assert!(!ui.get_market_show_orders());
    type_into(ui, "My orders", "");
    assert!(ui.get_market_show_orders());
    assert!(
        ElementHandle::find_by_accessible_label(ui, "List item")
            .next()
            .is_none()
    );
    assert_eq!(ui.get_market_selected_order(), selected_order);
    assert_eq!(ui.get_market_order_price(), "37");
    ui.window().set_size(slint::PhysicalSize::new(1280, 800));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(1280.0, 800.0),
    });

    wait(&shell, || !ui.get_market_busy());
    ui.invoke_market_select_order("000000000000000000000001".into());
    ui.set_market_order_price("25".into());
    ui.set_market_order_quantity("2".into());
    fake.fail_inventory(Some(runtime::BackendError::Refused("fixture unavailable")));
    runtime.dispatch(CollectionIntent::RefreshInventory);
    wait(&shell, || {
        runtime.snapshot().slices.collection.inventory == runtime::collection::RefreshState::Failed
    });
    ui.invoke_market_action(ui::MarketAction::UpdateOrder);
    wait(&shell, || !ui.get_market_busy());
    assert!(ui.get_market_result().contains("refresh inventory"));
    assert!(fixture.lock().unwrap().writes.is_empty());
    fake.fail_inventory(None);
    runtime.dispatch(CollectionIntent::RefreshInventory);
    wait(&shell, || {
        runtime.snapshot().slices.collection.inventory == runtime::collection::RefreshState::Idle
    });
    fixture.lock().unwrap().fail_next_patch = true;
    ui.invoke_market_action(ui::MarketAction::UpdateOrder);
    wait(&shell, || !ui.get_market_busy());
    assert!(ui.get_market_result().contains("limiting"));
    assert_eq!(ui.get_market_orders().row_count(), 1);
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || {
        !ui.get_market_busy() && ui.get_market_orders().row_count() == 1
    });
    ui.invoke_market_select_order("000000000000000000000001".into());
    ui.set_market_order_price("25".into());
    ui.set_market_order_quantity("1".into());
    let writes_before_patch = fixture.lock().unwrap().writes.len();
    fixture.lock().unwrap().fail_next_read = true;
    ui.invoke_market_action(ui::MarketAction::UpdateOrder);
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(
        fixture.lock().unwrap().writes.len(),
        writes_before_patch + 1
    );
    assert_eq!(
        fixture.lock().unwrap().writes.last().unwrap().1,
        json!({"platinum":25})
    );
    assert!(ui.get_market_result().contains("Order change succeeded"));
    assert_eq!(ui.get_market_orders().row_count(), 0);
    let writes_before_refresh = fixture.lock().unwrap().writes.len();
    ui.invoke_market_action(ui::MarketAction::UpdateOrder);
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(fixture.lock().unwrap().writes.len(), writes_before_refresh);
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || !ui.get_market_busy());
    assert!(
        ui.get_market_summary().contains("25p listed"),
        "summary: {}, result: {}",
        ui.get_market_summary(),
        ui.get_market_result()
    );
    // A successful inline update leaves edit mode.
    ui.invoke_market_select_order("000000000000000000000001".into());
    assert_eq!(ui.get_market_order_mode(), 1);
    ui.set_market_order_price("26".into());
    let writes_before_update = fixture.lock().unwrap().writes.len();
    ui.invoke_market_action(ui::MarketAction::UpdateOrder);
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(
        fixture.lock().unwrap().writes.len(),
        writes_before_update + 1,
        "result: {}",
        ui.get_market_result()
    );
    assert_eq!(ui.get_market_order_mode(), 0);
    assert!(ui.get_market_selected_order().is_empty());
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Order platinum")
            .next()
            .is_none()
    );
    ui.invoke_market_select_order("000000000000000000000001".into());
    let writes = fixture.lock().unwrap().writes.len();
    {
        let mut state = fixture.lock().unwrap();
        let mut second = state.orders[0].clone();
        second["id"] = json!("000000000000000000000007");
        state.orders.push(second);
    }
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(ui.get_market_orders().row_count(), 2);

    // Many unrelated orders must not insert gaps between the selected identity
    // and its editor.
    {
        let mut state = fixture.lock().unwrap();
        let template = state.orders[0].clone();
        for id in 16..64 {
            let mut row = template.clone();
            row["id"] = json!(format!("{id:024x}"));
            state.orders.push(row);
        }
    }
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || !ui.get_market_busy());
    ui.invoke_market_select_order(format!("{:024x}", 63).into());
    assert_eq!(ui.get_market_order_page(), 1);
    ui.window().take_snapshot().unwrap();
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: slint::LogicalPosition::new(500.0, 300.0),
        delta_x: 0.0,
        delta_y: -10000.0,
    });
    ui.window().take_snapshot().unwrap();
    let selected = ElementHandle::find_by_accessible_label(ui, "Braton Prime Blueprint")
        .last()
        .unwrap();
    let price = ElementHandle::find_by_accessible_label(ui, "Order platinum")
        .next()
        .unwrap();
    assert!(price.absolute_position().y - selected.absolute_position().y < 120.0);
    fixture.lock().unwrap().orders.retain(|row| {
        row["id"] == "000000000000000000000001" || row["id"] == "000000000000000000000007"
    });
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || !ui.get_market_busy());

    ui.invoke_market_select_order("000000000000000000000001".into());
    // A refresh may reorder or remove orders while a draft or confirmation is open.
    // Selection stays tied to the order ID and never moves to a different row.
    ui.set_market_order_price("37".into());
    fixture.lock().unwrap().orders.reverse();
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(
        ui.get_market_selected_order().as_str(),
        "000000000000000000000001"
    );
    assert_eq!(ui.get_market_order_price().as_str(), "37");
    ui.invoke_market_action(ui::MarketAction::RemoveOrder);
    assert!(ui.get_market_confirm_remove());
    let removed = {
        let mut state = fixture.lock().unwrap();
        let index = state
            .orders
            .iter()
            .position(|row| row["id"] == "000000000000000000000001")
            .unwrap();
        state.orders.remove(index)
    };
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || !ui.get_market_busy());
    assert!(ui.get_market_selected_order().is_empty());
    assert!(!ui.get_market_confirm_remove());
    ui.invoke_market_action(ui::MarketAction::ConfirmRemove);
    assert_eq!(fixture.lock().unwrap().writes.len(), writes);
    fixture.lock().unwrap().orders.insert(0, removed);
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || !ui.get_market_busy());
    ui.invoke_market_select_order("000000000000000000000001".into());

    ui.invoke_market_action(ui::MarketAction::ConfirmRemove);
    assert_eq!(fixture.lock().unwrap().writes.len(), writes);
    ui.invoke_market_action(ui::MarketAction::RemoveOrder);
    assert!(ui.get_market_confirm_remove());
    ui.invoke_market_action(ui::MarketAction::CancelRemove);
    assert!(!ui.get_market_confirm_remove());
    ui.invoke_market_action(ui::MarketAction::RemoveOrder);
    ui.invoke_market_action(ui::MarketAction::ConfirmRemove);
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(fixture.lock().unwrap().writes.last().unwrap().0, "delete");
    assert_eq!(ui.get_market_orders().row_count(), 1);

    ui.window().set_size(slint::PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(900.0, 560.0),
    });
    shell.pump();
    let orders_tab = ElementHandle::find_by_accessible_label(ui, "My orders")
        .next()
        .unwrap();
    let presence = ElementHandle::find_by_accessible_label(ui, "Set market presence")
        .next()
        .unwrap();
    let account = ElementHandle::find_by_accessible_label(ui, "Market account")
        .next()
        .unwrap();
    assert!(presence.size().width <= 136.0);
    assert!(
        presence.absolute_position().x
            - (orders_tab.absolute_position().x + orders_tab.size().width)
            >= 16.0
    );
    assert!(
        presence.absolute_position().x + presence.size().width <= account.absolute_position().x
    );
    assert!(account.absolute_position().x + account.size().width <= 900.0);
    assert!(
        presence
            .accessible_description()
            .unwrap()
            .contains("Presence:")
    );
    let saved_status = ui.get_market_presence_name();
    let saved_index = ui.get_market_presence_index();
    for (status, index, value) in [
        ("Unconfirmed", -1, "Set status"),
        ("Unconfirmed", 0, "Offline…"),
        ("Online", 0, "Offline…"),
        ("Offline", 0, "Offline"),
        ("Online", 3, "Follow game"),
    ] {
        ui.set_market_presence_name(status.into());
        ui.set_market_presence_index(index);
        assert_eq!(presence.accessible_value().as_deref(), Some(value));
    }
    ui.set_market_presence_name(saved_status);
    ui.set_market_presence_index(saved_index);
    for (orders, expected) in [(false, "Online"), (true, "In game")] {
        ui.set_market_account_open(false);
        ui.set_market_show_orders(orders);
        shell.pump();
        let selector = ElementHandle::find_by_accessible_label(ui, "Set market presence")
            .next()
            .unwrap();
        selector.invoke_accessible_expand_action();
        shell.pump();
        assert_eq!(selector.accessible_expanded(), Some(true));
        ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        ui.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Escape.into(),
        });
        shell.pump();
        assert_eq!(selector.accessible_expanded(), Some(false));
        selector.invoke_accessible_expand_action();
        shell.pump();
        if !orders {
            let outside = slint::LogicalPosition::new(1.0, 1.0);
            ui.window()
                .dispatch_event(WindowEvent::PointerMoved { position: outside });
            ui.window().dispatch_event(WindowEvent::PointerPressed {
                position: outside,
                button: PointerEventButton::Left,
            });
            ui.window().dispatch_event(WindowEvent::PointerReleased {
                position: outside,
                button: PointerEventButton::Left,
            });
            shell.pump();
            assert_eq!(selector.accessible_expanded(), Some(false));
            selector.invoke_accessible_expand_action();
            shell.pump();
        }
        if orders {
            let origin = selector.absolute_position();
            let position = slint::LogicalPosition::new(
                origin.x + 20.0,
                origin.y + 32.0 + 3.0 + 2.0 * 33.0 + 16.0,
            );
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
        } else {
            for key in [Key::DownArrow, Key::Return] {
                ui.window()
                    .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
                ui.window()
                    .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
            }
        }
        wait(&shell, || !ui.get_market_busy());
        wait(&shell, || ui.get_market_presence_name() == expected);
        assert_eq!(selector.accessible_expanded(), Some(false));
        assert_eq!(ui.get_market_show_orders(), orders);
        assert!(!ui.get_market_account_open());
    }
    ui.invoke_market_set_presence(ui::MarketPresence::Offline);
    wait(&shell, || {
        runtime.snapshot().slices.market.presence.wanted
            == Some(warframe_status::Presence::Invisible)
    });
    wait(&shell, || ui.get_market_presence_name() == "Offline");
    assert_eq!(ui.get_market_presence_index(), 0);
    assert!(!ui.get_market_presence().contains("not yet confirmed"));
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    fixture.lock().unwrap().hold_next_read = Some((entered_tx, release_rx));
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    entered_rx.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(ui.get_market_busy());
    keyring.fail_clear.store(true, Ordering::SeqCst);
    ui.invoke_market_action(ui::MarketAction::SignOut);
    wait(&shell, || {
        !ui.get_market_busy() && runtime.snapshot().slices.market.link == LinkState::Unlinked
    });
    assert!(!ui.get_market_linked());
    assert!(ui.get_market_can_sign_out());
    assert!(ui.get_market_account().contains("may return after restart"));
    release_tx.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    shell.pump();
    assert!(!ui.get_market_linked());
    ui.invoke_market_action(ui::MarketAction::RefreshStatus);
    wait(&shell, || !ui.get_market_busy());
    assert!(!ui.get_market_linked());
    keyring.fail_clear.store(false, Ordering::SeqCst);
    ui.invoke_market_action(ui::MarketAction::SignOut);
    wait(&shell, || !ui.get_market_busy());
    assert!(!ui.get_market_can_sign_out());
    ui.set_market_password("fake-password".into());
    ui.set_market_token("fake-token".into());
    ui.invoke_close_clicked();
    assert!(ui.get_market_password().is_empty());
    assert!(ui.get_market_token().is_empty());
    runtime.shutdown();
}

#[test]
fn order_cards_compare_and_match_only_the_displayed_terms() {
    use slint::platform::WindowEvent;
    harness::set_headless_platform(false);
    let fixture = Arc::new(Mutex::new(Fixture {
        orders: vec![
            json!({"id":"000000000000000000000001","itemId":ITEM,"type":"sell","platinum":9,"quantity":3,"perTrade":1,"visible":true}),
            json!({"id":"000000000000000000000002","itemId":ITEM,"type":"buy","platinum":4,"quantity":2,"perTrade":1,"visible":false}),
        ],
        public_orders: vec![
            json!({"id":"000000000000000000000001","type":"sell","platinum":1,"quantity":3,"perTrade":1,"visible":true,"user":{"status":"online"}}),
            json!({"type":"sell","platinum":2,"quantity":3,"perTrade":1,"visible":true,"user":{"status":"online"}}),
            json!({"id":"","type":"sell","platinum":3,"quantity":3,"perTrade":1,"visible":true,"user":{"status":"online"}}),
            json!({"id":"competitor-sell","type":"sell","platinum":7,"quantity":3,"perTrade":1,"visible":true,"user":{"status":"ingame"}}),
            json!({"id":"competitor-buy","type":"buy","platinum":5,"quantity":2,"perTrade":1,"visible":true,"user":{"status":"online"}}),
        ],
        ..Default::default()
    }));
    let art_root = tempfile::tempdir().unwrap();
    let paths = platform::paths::Paths::under(art_root.path());
    let art_fixture = std::env::var_os("VOIDVIEW_TEST_ORDER_ART");
    if let Some(source) = art_fixture.as_ref() {
        let directory = paths.thumbnails_dir();
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::copy(
            source,
            directory
                .join("v1-ac89132c0a7869a9cc43e4b3ad1027ee383d8428ba8b978efb5190045f37bb69.rgba"),
        )
        .unwrap();
    }
    let catalog = Arc::new(warframe_acquisition::CatalogIndex::from_wfcd_json(
        &serde_json::to_vec(&json!([{"uniqueName": PATH, "name": "Braton Prime Blueprint", "imageName":"blueprint.png", "type":"Blueprint", "category":"Misc"}])).unwrap()
    ).unwrap());
    let fake = Arc::new(
        FakeBackend::new()
            .with_catalog(catalog)
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_game_rows_at(
                vec![CollectionRow {
                    id: PATH.into(),
                    name: "Braton Prime Blueprint".into(),
                    quantity: 8,
                    equipped: Some(0),
                    ..Default::default()
                }],
                "2020-01-01T00:00:00Z",
            )
            .with_keyring(Box::new(Keyring(Arc::new(FakeKeyring::default()))))
            .with_market_transport(Transport(Arc::clone(&fixture))),
    );
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Market,
            market_orders: true,
            artwork: art_fixture.is_some(),
            paths: art_fixture.as_ref().map(|_| paths),
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.show().unwrap();
    wait(&shell, || !ui.get_market_busy());
    ui.set_market_token("fixture-token".into());
    ui.invoke_market_action(ui::MarketAction::LinkToken);
    runtime.dispatch(CollectionIntent::RefreshInventory);
    let sell = || ui.get_market_orders().iter().find(|row| !row.buy).unwrap();
    let available = || {
        ui.get_market_orders()
            .iter()
            .any(|row| !row.buy && row.can_match)
    };
    wait(&shell, available);
    if art_fixture.is_some() {
        wait(&shell, || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(25));
            sell().has_image
        });
    }
    assert_eq!(sell().market_price, "7p");
    assert_eq!(sell().unit_price, "9p");
    assert_eq!(sell().add_hint, "+1: refresh inventory/orders");
    assert!(
        ElementHandle::find_by_accessible_label(ui, "+1: refresh inventory/orders")
            .next()
            .is_some()
    );
    assert_eq!(sell().match_label, "Match lowest sell, 9 → 7 Platinum");
    assert_eq!(ui.get_market_order_sell_value(), "27p");
    assert_eq!(ui.get_market_order_buy_value(), "8p");
    assert_eq!(ui.get_market_order_visible_count(), "1/2");
    assert_eq!(fixture.lock().unwrap().books, 1);

    for (width, height, scale, filename) in [
        (1280, 800, 1.0, "my-orders-1280.png"),
        (900, 560, 1.0, "my-orders-900.png"),
        (900, 560, 1.6, "my-orders-900-scale-1-6.png"),
    ] {
        ui.window().dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        ui.window().set_size(slint::PhysicalSize::new(
            (width as f32 * scale) as u32,
            (height as f32 * scale) as u32,
        ));
        ui.window().dispatch_event(WindowEvent::Resized {
            size: slint::LogicalSize::new(width as f32, height as f32),
        });
        let image = ui.window().take_snapshot().unwrap();
        for label in [
            "Match lowest sell, 9 → 7 Platinum",
            "Match highest buy, 4 → 5 Platinum",
            "Compare listings for Braton Prime Blueprint",
            "Remove Braton Prime Blueprint",
        ] {
            let item = ElementHandle::find_by_accessible_label(ui, label)
                .next()
                .unwrap();
            let position = item.absolute_position();
            let size = item.size();
            assert!(position.x >= 0.0 && position.x + size.width <= width as f32);
            assert!(position.y >= 0.0 && position.y + size.height <= height as f32);
        }
        if std::env::var_os("VOIDVIEW_TEST_SCREENSHOTS").is_some() {
            let directory = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-tests");
            harness::write_png(&image, &directory.join(filename));
        }
    }

    // Visibility changes immediately and stays changed after the server confirms it.
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    fixture.lock().unwrap().hold_next_patch = Some((entered_tx, release_rx));
    ui.invoke_market_row_action(ui::MarketRowAction::Visibility, sell());
    assert!(!sell().visible);
    assert!(sell().pending);
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    release_tx.send(()).unwrap();
    wait(&shell, || !ui.get_market_busy());
    assert!(!sell().visible);
    ui.invoke_market_row_action(ui::MarketRowAction::Visibility, sell());
    wait(&shell, || !ui.get_market_busy());
    assert!(sell().visible);
    fixture.lock().unwrap().writes.clear();

    // Saving closes the editor and displays its draft immediately. Rejection restores the
    // editor and its draft without changing a neighbouring order.
    let (read_entered_tx, read_entered_rx) = std::sync::mpsc::channel();
    let (read_release_tx, read_release_rx) = std::sync::mpsc::channel();
    fixture.lock().unwrap().hold_next_read = Some((read_entered_tx, read_release_rx));
    runtime.dispatch(runtime::market::MarketIntent::RefreshOrders);
    read_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    ui.invoke_market_row_action(ui::MarketRowAction::Edit, sell());
    ui.set_market_order_price("8".into());
    ui.set_market_order_quantity("2".into());
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    {
        let mut state = fixture.lock().unwrap();
        state.fail_next_patch = true;
        state.hold_next_patch = Some((entered_tx, release_rx));
    }
    ui.invoke_market_action(ui::MarketAction::UpdateOrder);
    assert_eq!(sell().unit_price, "8p");
    assert_eq!(sell().quantity, 2);
    assert_eq!(ui.get_market_order_mode(), 0);
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    release_tx.send(()).unwrap();
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(sell().unit_price, "9p");
    assert_eq!(ui.get_market_order_mode(), 1);
    assert_eq!(ui.get_market_order_price(), "8");
    read_release_tx.send(()).unwrap();
    ui.invoke_market_action(ui::MarketAction::CancelRemove);

    // A matched value appears before the server replies. A rejected write restores
    // only its own row, while uncertain delivery requires an authoritative read.
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    {
        let mut state = fixture.lock().unwrap();
        state.fail_next_patch = true;
        state.hold_next_patch = Some((entered_tx, release_rx));
    }
    let original = sell();
    ui.invoke_market_row_action(ui::MarketRowAction::MatchPrice, original.clone());
    assert_eq!(sell().unit_price, "7p");
    assert!(sell().pending);
    assert_eq!(ui.get_market_order_sell_value(), "21p");
    let buy = ui.get_market_orders().iter().find(|row| row.buy).unwrap();
    assert_eq!(buy.unit_price, "4p");
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    release_tx.send(()).unwrap();
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(sell().unit_price, "9p");
    assert_eq!(ui.get_market_order_buy_value(), "8p");

    fixture.lock().unwrap().uncertain_next_patch = true;
    ui.invoke_market_row_action(ui::MarketRowAction::MatchPrice, sell());
    assert_eq!(sell().unit_price, "7p");
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(ui.get_market_orders().row_count(), 0);
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || {
        !ui.get_market_busy() && ui.get_market_orders().row_count() == 2
    });
    assert_eq!(sell().unit_price, "7p");
    {
        let mut state = fixture.lock().unwrap();
        state.orders[0]["platinum"] = json!(9);
        state.writes.clear();
    }
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || {
        !ui.get_market_busy() && sell().unit_price == "9p"
    });

    let original = sell();
    ui.invoke_market_row_action(ui::MarketRowAction::Edit, original.clone());
    ui.invoke_market_action(ui::MarketAction::CancelRemove);
    ui.invoke_public_listings_compare(original.id.clone());
    assert!(ui.get_public_listings_open());
    ui.invoke_public_listings_close();
    assert!(fixture.lock().unwrap().writes.is_empty());

    // The green check records one unit immediately. A definite failure restores its quantity.
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    {
        let mut state = fixture.lock().unwrap();
        state.fail_next_close = true;
        state.hold_next_close = Some((entered_tx, release_rx));
    }
    type_into(
        ui,
        "Mark one unit sold on listing: Braton Prime Blueprint",
        "",
    );
    assert_eq!(sell().quantity, 2);
    assert_eq!(ui.get_market_order_sell_value(), "18p");
    assert_eq!(ui.get_market_order_mode(), 0);
    assert!(ui.get_market_sales_queued());
    assert!(fixture.lock().unwrap().writes.is_empty());
    ui.invoke_market_send_sales();
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    release_tx.send(()).unwrap();
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(sell().quantity, 3);
    assert_eq!(ui.get_market_order_sell_value(), "27p");
    assert!(ui.get_market_result().contains("limiting"));
    assert_eq!(
        fixture.lock().unwrap().writes,
        vec![("close".into(), json!({"quantity":1}))]
    );
    fixture.lock().unwrap().writes.clear();

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    fixture.lock().unwrap().hold_next_close = Some((entered_tx, release_rx));
    ui.invoke_market_row_action(ui::MarketRowAction::Sold, sell());
    assert_eq!(sell().quantity, 2);
    ui.invoke_market_send_sales();
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    release_tx.send(()).unwrap();
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(sell().quantity, 2);
    assert_eq!(
        fixture.lock().unwrap().writes,
        vec![("close".into(), json!({"quantity":1}))]
    );

    // Closing the final unit still requires the separate confirmation.
    {
        let mut state = fixture.lock().unwrap();
        state.orders[0]["quantity"] = json!(1);
        state.writes.clear();
    }
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || !ui.get_market_busy() && sell().quantity == 1);
    ui.invoke_market_row_action(ui::MarketRowAction::Sold, sell());
    assert_eq!(ui.get_market_order_mode(), 3);
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Close final lot")
            .next()
            .is_some()
    );
    assert!(fixture.lock().unwrap().writes.is_empty());
    ui.invoke_market_action(ui::MarketAction::CancelRemove);

    fixture.lock().unwrap().orders[0]["quantity"] = json!(3);
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || {
        !ui.get_market_busy() && sell().quantity == 3 && sell().lot == 1
    });

    // A pointer match removes the first row from the filtered list. The next row may
    // not exist in Slint until the model is rendered; focus must still reach it.
    fixture.lock().unwrap().orders.push(json!({"id":"000000000000000000000003","itemId":ITEM,"type":"sell","platinum":10,"quantity":1,"perTrade":1,"visible":true}));
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || {
        !ui.get_market_busy() && ui.get_market_orders().row_count() == 3
    });
    ui.set_market_order_side(1);
    ui.set_market_order_visibility(1);
    ui.set_market_order_position(1);
    ui.invoke_market_order_query(true);
    assert_eq!(ui.get_market_orders().row_count(), 2);
    type_into(ui, "Match lowest sell, 9 → 7 Platinum", "");
    wait(&shell, || {
        !ui.get_market_busy() && ui.get_market_orders().row_count() == 1
    });
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(10));
    let _ = ui.window().take_snapshot().unwrap();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(10));
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: " ".into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: " ".into() });
    assert_eq!(ui.get_market_selected_order(), "000000000000000000000003");
    assert_eq!(ui.get_market_order_mode(), 1);
    assert!(!ui.get_market_result().contains("left the current results"));
    ui.invoke_market_action(ui::MarketAction::CancelRemove);
    {
        let mut state = fixture.lock().unwrap();
        state
            .orders
            .retain(|row| row["id"] != "000000000000000000000003");
        state.orders[0]["platinum"] = json!(9);
        state.writes.clear();
    }
    ui.set_market_order_position(0);
    ui.invoke_market_order_query(true);
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || {
        !ui.get_market_busy() && available() && sell().unit_price == "9p"
    });

    ui.set_market_order_side(1);
    ui.set_market_order_visibility(1);
    ui.set_market_order_position(1);
    ui.invoke_market_order_query(true);
    assert_eq!(ui.get_market_orders().row_count(), 1);
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    ui.window().set_size(slint::PhysicalSize::new(1280, 800));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(1280.0, 800.0),
    });
    let match_button =
        ElementHandle::find_by_accessible_label(ui, "Match lowest sell, 9 → 7 Platinum")
            .next()
            .unwrap();
    let mut focused = false;
    for _ in 0..100 {
        ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: slint::platform::Key::Tab.into(),
        });
        ui.window().dispatch_event(WindowEvent::KeyReleased {
            text: slint::platform::Key::Tab.into(),
        });
        let position = match_button.absolute_position();
        let size = match_button.size();
        let image = ui.window().take_snapshot().unwrap();
        let x = (position.x + size.width / 2.0) as usize;
        let y = position.y as usize + 1;
        let offset = (y * image.width() as usize + x) * 4;
        if image.as_bytes()[offset..offset + 3] == [216, 176, 74] {
            focused = true;
            break;
        }
    }
    assert!(focused, "keyboard traversal reaches the match control");
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: " ".into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: " ".into() });
    wait(&shell, || {
        !ui.get_market_busy() && ui.get_market_orders().row_count() == 0
    });
    assert!(ui.get_market_result().contains("left the current results"));
    // Let the new model render before the deferred focus request is delivered.
    let _ = ui.window().take_snapshot().unwrap();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(10));
    assert_eq!(ui.get_market_order_focus_id(), "@search");
    assert!(ui.get_market_order_focus_revision() > 0);
    // Typing goes to the search field when the last matching row disappears.
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: "x".into() });
    assert_eq!(ui.get_market_order_search(), "x");
    assert!(!ui.get_market_result().contains("left the current results"));
    ui.set_market_order_search("".into());
    {
        let state = fixture.lock().unwrap();
        assert_eq!(
            state.writes.as_slice(),
            &[("update".to_owned(), json!({"platinum":7}))]
        );
        assert_eq!(state.orders[0]["quantity"], 3);
        assert_eq!(state.orders[0]["visible"], true);
    }
    ui.set_market_order_position(0);
    ui.invoke_market_order_query(true);
    assert_eq!(sell().unit_price, "7p");
    assert!(!sell().can_match);
    ui.invoke_market_row_action(ui::MarketRowAction::MatchPrice, original);
    wait(&shell, || !ui.get_market_busy());
    assert!(ui.get_market_result().contains("Order terms changed"));
    assert_eq!(fixture.lock().unwrap().writes.len(), 1);

    {
        let mut state = fixture.lock().unwrap();
        state.orders[0]["platinum"] = json!(5);
        state.fail_next_patch = true;
    }
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || !ui.get_market_busy() && available());
    assert_eq!(sell().match_label, "Match lowest sell, 5 → 7 Platinum");
    ui.invoke_market_row_action(ui::MarketRowAction::MatchPrice, sell());
    wait(&shell, || !ui.get_market_busy());
    assert!(ui.get_market_result().contains("limiting"));
    assert_eq!(fixture.lock().unwrap().orders[0]["platinum"], 5);
    assert_eq!(fixture.lock().unwrap().writes.len(), 2);

    {
        let mut state = fixture.lock().unwrap();
        state.orders[0]["perTrade"] = json!(0);
        state.orders[1]["perTrade"] = json!(2);
    }
    ui.set_market_order_side(0);
    ui.set_market_order_visibility(0);
    ui.invoke_market_order_query(true);
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || {
        !ui.get_market_busy() && ui.get_market_orders().row_count() == 2
    });
    assert_eq!(ui.get_market_order_sell_value(), "0p known");
    assert_eq!(ui.get_market_order_buy_value(), "0p known");
    for row in ui.get_market_orders().iter() {
        assert_eq!(row.unit_price, "—");
        assert_eq!(row.lot_price, "Invalid lot terms");
        if !row.buy {
            assert_eq!(row.add_hint, "+1: invalid lot terms");
        }
        assert_eq!(row.owned, "8 owned (saved)");
        assert!(
            !row.can_compare && !row.can_match && !row.can_edit && !row.can_add && !row.can_sold
        );
        ui.invoke_public_listings_compare(row.id.clone());
        assert!(!ui.get_public_listings_open());
    }
    let malformed_sell = sell().id;
    type_into(ui, "Inventory", "");
    assert!(!ui.get_market_show_orders());
    wait(&shell, || {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(10));
        ui.get_selling_rows().iter().any(|row| row.id == PATH)
    });
    assert!(ui.get_selling_status().contains("Saved inventory"));
    // Existing listings are edited from My orders.
    ui.set_market_show_orders(true);
    ui.invoke_market_select_order(malformed_sell.clone());
    assert!(ui.get_market_show_orders());
    assert_eq!(ui.get_market_selected_order(), malformed_sell);
    assert_eq!(ui.get_market_order_mode(), 0);
    assert!(ui.get_market_result().contains("invalid lot terms"));
    assert_eq!(fixture.lock().unwrap().writes.len(), 2);

    fixture.lock().unwrap().orders = (1..=65)
        .map(|id| {
            json!({
                "id": format!("{id:024x}"), "itemId": ITEM, "type": "sell",
                "platinum": 9, "quantity": 1, "perTrade": 1, "visible": id % 2 == 1,
            })
        })
        .collect();
    ui.set_market_order_side(0);
    ui.set_market_order_visibility(0);
    ui.set_market_order_position(0);
    ui.invoke_market_order_query(true);
    ui.invoke_market_action(ui::MarketAction::RefreshOrders);
    wait(&shell, || {
        !ui.get_market_busy() && ui.get_market_order_page_count() == 3
    });
    assert_eq!(ui.get_market_order_sell_value(), "585p");
    assert_eq!(ui.get_market_order_visible_count(), "33/65");

    ui.set_market_order_position(1);
    ui.invoke_market_order_query(true);
    wait(&shell, || ui.get_market_orders().row_count() == 32);
    assert_eq!(ui.get_market_order_sell_value(), "288p (page)");
    assert_eq!(ui.get_market_order_buy_value(), "0p (page)");
    assert_eq!(ui.get_market_order_visible_count(), "16/32 (page)");
    assert!(ui.get_market_summary().contains("288p (page)"));
    ui.set_market_order_page(2);
    ui.invoke_market_order_query(false);
    wait(&shell, || ui.get_market_orders().row_count() == 1);
    assert_eq!(ui.get_market_order_sell_value(), "9p (page)");
    assert_eq!(ui.get_market_order_visible_count(), "1/1 (page)");

    ui.hide().unwrap();
    runtime.shutdown();
}

#[test]
fn order_row_geometry_stays_stable_during_edit_and_save() {
    use slint::{ModelRc, VecModel};
    use ui::view::{ViewContext, pages};

    harness::set_headless_platform(false);
    let ui = ui::MainWindow::new().unwrap();
    ui.set_pages(ModelRc::new(VecModel::from(pages(
        &runtime::Slices::default(),
        &ViewContext::default(),
    ))));
    ui.set_page(Page::Market.index() as i32);
    ui.set_market_linked(true);
    ui.set_market_show_orders(true);
    let first = ui::MarketOrderCard {
        id: "first".into(),
        name: "First fixture".into(),
        detail: "first order".into(),
        quantity: 2,
        lot: 2,
        owned: "3 owned".into(),
        unit_price: "12".into(),
        lot_price: "24 per lot".into(),
        add_hint: "+1: available to list".into(),
        market_price: "13".into(),
        visible: true,
        can_edit: true,
        ..Default::default()
    };
    let second = ui::MarketOrderCard {
        id: "second".into(),
        name: "Second fixture".into(),
        detail: "second order".into(),
        ..first.clone()
    };
    let set_rows = |first: ui::MarketOrderCard| {
        ui.set_market_orders(ModelRc::new(VecModel::from(vec![first, second.clone()])))
    };
    set_rows(first.clone());
    ui.show().unwrap();
    for (width, height) in [(900, 560), (1600, 900)] {
        ui.window()
            .set_size(slint::PhysicalSize::new(width, height));
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::Resized {
                size: slint::LogicalSize::new(width as f32, height as f32),
            });
        ui.set_market_order_mode(0);
        ui.set_market_result("".into());
        ui.set_market_busy(false);
        set_rows(first.clone());
        ui.window().take_snapshot().unwrap();
        let geometry = || {
            let row = harness::element(&ui, "First fixture, first order");
            let neighbor = harness::element(&ui, "Second fixture, second order");
            (
                row.size().height,
                row.absolute_position().y,
                neighbor.absolute_position().y,
            )
        };
        let baseline = geometry();
        ui.set_market_selected_order("first".into());
        ui.set_market_order_mode(1);
        ui.window().take_snapshot().unwrap();
        assert_eq!(geometry(), baseline, "edit at {width}");
        let mut pending = first.clone();
        pending.pending = true;
        pending.add_hint = "+1: update in progress".into();
        set_rows(pending);
        ui.set_market_busy(true);
        // The selected order remains available for rollback while the editor closes.
        ui.set_market_order_mode(0);
        ui.set_market_result("Updating order…".into());
        ui.window().take_snapshot().unwrap();
        assert_eq!(geometry(), baseline, "pending at {width}");
        assert!(
            ElementHandle::find_by_accessible_label(&ui, "Cancel")
                .next()
                .is_none(),
            "no removal controls while the edit is pending at {width}"
        );
        let mut saved = first.clone();
        saved.feedback = "Order updated successfully".into();
        set_rows(saved);
        ui.set_market_busy(false);
        ui.set_market_selected_order("".into());
        ui.set_market_order_mode(0);
        ui.set_market_result("Order updated successfully".into());
        ui.window().take_snapshot().unwrap();
        assert_eq!(geometry(), baseline, "saved at {width}");
    }
    ui.hide().unwrap();
}

#[test]
fn pending_sale_preserves_another_order_draft() {
    harness::set_headless_platform(false);
    let fixture = Arc::new(Mutex::new(Fixture {
        orders: vec![
            json!({"id":"000000000000000000000001","itemId":ITEM,"type":"sell","platinum":9,"quantity":1,"perTrade":1,"visible":true}),
            json!({"id":"000000000000000000000002","itemId":ITEM,"type":"sell","platinum":4,"quantity":1,"perTrade":1,"visible":true}),
        ],
        ..Default::default()
    }));
    let fake = Arc::new(
        FakeBackend::new()
            .with_keyring(Box::new(Keyring(Arc::new(FakeKeyring::default()))))
            .with_market_transport(Transport(Arc::clone(&fixture))),
    );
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
    wait(&shell, || !ui.get_market_busy());
    ui.set_market_token("fixture-token".into());
    ui.invoke_market_action(ui::MarketAction::LinkToken);
    wait(&shell, || {
        !ui.get_market_busy() && ui.get_market_orders().row_count() == 2
    });
    let row = |id: &str| {
        ui.get_market_orders()
            .iter()
            .find(|row| row.id == id)
            .unwrap()
    };
    for fail in [true, false] {
        let first = row("000000000000000000000001");
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        {
            let mut state = fixture.lock().unwrap();
            state.fail_next_close = fail;
            state.hold_next_close = Some((entered_tx, release_rx));
            state.writes.clear();
        }
        ui.invoke_market_row_action(ui::MarketRowAction::Sold, first.clone());
        ui.invoke_market_row_action(ui::MarketRowAction::ConfirmSold, first.clone());
        ui.invoke_market_send_sales();
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        ui.invoke_market_row_action(ui::MarketRowAction::ConfirmSold, first);
        let second = row("000000000000000000000002");
        ui.window().take_snapshot().unwrap();
        type_into(
            ui,
            "Mark one lot sold on listing: Braton Prime Blueprint",
            "",
        );
        assert_eq!(ui.get_market_order_mode(), 3);
        ui.invoke_market_action(ui::MarketAction::CancelRemove);
        ui.window().take_snapshot().unwrap();
        type_into(ui, "Edit Braton Prime Blueprint", "");
        assert_eq!(second.id, ui.get_market_selected_order());
        assert_eq!(ui.get_market_order_mode(), 1);
        ui.set_market_order_price("42".into());
        ui.invoke_market_action(ui::MarketAction::UpdateOrder);
        release_tx.send(()).unwrap();
        wait(&shell, || !ui.get_market_busy());
        assert_eq!(ui.get_market_order_mode(), 1);
        assert_eq!(ui.get_market_order_price(), "42");
        assert_eq!(fixture.lock().unwrap().writes.len(), 1);
        ui.invoke_market_action(ui::MarketAction::CancelRemove);
    }
    runtime.shutdown();
}

#[test]
fn sales_coalesce_across_orders_after_last_click() {
    harness::set_headless_platform(false);
    let fixture = Arc::new(Mutex::new(Fixture {
        orders: vec![
            json!({"id":"000000000000000000000001","itemId":ITEM,"type":"sell","platinum":9,"quantity":3,"perTrade":1,"visible":true}),
            json!({"id":"000000000000000000000002","itemId":ITEM,"type":"sell","platinum":4,"quantity":1,"perTrade":1,"visible":true}),
        ],
        ..Default::default()
    }));
    let fake = Arc::new(
        FakeBackend::new()
            .with_keyring(Box::new(Keyring(Arc::new(FakeKeyring::default()))))
            .with_market_transport(Transport(Arc::clone(&fixture))),
    );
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
    wait(&shell, || !ui.get_market_busy());
    ui.set_market_token("fixture-token".into());
    ui.invoke_market_action(ui::MarketAction::LinkToken);
    wait(&shell, || {
        !ui.get_market_busy() && ui.get_market_orders().row_count() == 2
    });
    let row = |id: &str| {
        ui.get_market_orders()
            .iter()
            .find(|row| row.id == id)
            .unwrap()
    };
    let first = row("000000000000000000000001");
    ui.invoke_market_row_action(ui::MarketRowAction::Sold, first.clone());
    assert!(ui.get_market_sales_queued());
    assert_eq!(row("000000000000000000000001").quantity, 2);
    let reads = fixture.lock().unwrap().order_reads;
    ui.set_market_show_orders(false);
    ui.set_market_show_buy(true);
    shell.pump();
    ui.set_market_show_buy(false);
    ui.set_market_show_orders(true);
    shell.pump();
    assert!(ui.get_market_sales_queued());
    assert_eq!(row("000000000000000000000001").quantity, 2);
    assert_eq!(fixture.lock().unwrap().order_reads, reads);
    ui.invoke_market_cancel_sales();
    assert_eq!(row("000000000000000000000001").quantity, 3);
    assert!(fixture.lock().unwrap().writes.is_empty());
    ui.invoke_market_row_action(ui::MarketRowAction::Sold, first.clone());
    ui.invoke_market_row_action(ui::MarketRowAction::Sold, first);
    assert_eq!(row("000000000000000000000001").quantity, 2);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(9));
    shell.pump();
    assert!(fixture.lock().unwrap().writes.is_empty());
    ui.invoke_market_row_action(ui::MarketRowAction::Sold, row("000000000000000000000001"));
    assert_eq!(row("000000000000000000000001").quantity, 1);
    let final_row = row("000000000000000000000002");
    ui.invoke_market_row_action(ui::MarketRowAction::Sold, final_row.clone());
    assert_eq!(ui.get_market_order_mode(), 3);
    assert!(fixture.lock().unwrap().writes.is_empty());
    ui.invoke_market_row_action(ui::MarketRowAction::ConfirmSold, final_row);
    assert_eq!(ui.get_market_orders().row_count(), 1);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(9));
    shell.pump();
    assert!(fixture.lock().unwrap().writes.is_empty());
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(2));
    shell.pump();
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(
        fixture.lock().unwrap().writes,
        vec![
            ("close".into(), json!({"quantity":2})),
            ("close".into(), json!({"quantity":1}))
        ]
    );
    assert_eq!(row("000000000000000000000001").quantity, 1);
    fixture.lock().unwrap().writes.clear();
    let final_row = row("000000000000000000000001");
    ui.invoke_market_row_action(ui::MarketRowAction::Sold, final_row.clone());
    ui.invoke_market_row_action(ui::MarketRowAction::ConfirmSold, final_row);
    assert!(ui.get_market_sales_queued());
    ui.invoke_market_action(ui::MarketAction::SignOut);
    wait(&shell, || !ui.get_market_linked());
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(11));
    shell.pump();
    assert!(fixture.lock().unwrap().writes.is_empty());
    runtime.shutdown();
}

#[test]
fn trade_prompt_crosses_pages_and_confirms_each_sale() {
    harness::set_headless_platform(false);
    let fixture = Arc::new(Mutex::new(Fixture {
        orders: vec![
            json!({"id":"000000000000000000000001", "itemId":ITEM, "type":"sell", "platinum":9, "quantity":2, "perTrade":1, "visible":true}),
        ],
        ..Fixture::default()
    }));
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_keyring(Box::new(Keyring(Arc::new(FakeKeyring::default()))))
            .with_market_transport(Transport(Arc::clone(&fixture))),
    );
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
    wait(&shell, || {
        !ui.get_market_busy() && !fake.monitor_sinks().is_empty()
    });
    ui.set_market_token("fixture-token".into());
    ui.invoke_market_action(ui::MarketAction::LinkToken);
    wait(&shell, || {
        !ui.get_market_busy() && ui.get_market_orders().row_count() == 1
    });
    ui.set_page(Page::Collection.index() as i32);
    ui.invoke_page_changed(Page::Collection.index() as i32);
    let sink = fake.monitor_sinks().pop().unwrap();
    let trade = |uptime_ms| {
        runtime::Observation::TradeCompleted(runtime::CompletedTrade {
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + 2,
            uptime_ms,
            partner: "fixture".into(),
            offered: vec![
                ("Braton Prime Blueprint".into(), 1),
                ("Goopolla (S)".into(), 1),
            ],
            received: vec![("Platinum".into(), 9)],
        })
    };
    ui.invoke_setup_trade_sale_prompts_changed(false);
    wait(&shell, || {
        !shell.slices().setup.preferences.trade_sale_prompts
    });
    assert!(sink.send(trade(1)));
    runtime.flush().unwrap();
    shell.pump();
    assert!(first_trade(ui).item.is_empty());
    assert!(fixture.lock().unwrap().writes.is_empty());
    ui.invoke_setup_trade_sale_prompts_changed(true);
    wait(&shell, || {
        shell.slices().setup.preferences.trade_sale_prompts
    });
    assert!(sink.send(trade(2)));
    wait(&shell, || !first_trade(ui).item.is_empty());
    assert!(first_trade(ui).question.contains("Expect 1 left"));
    assert!(fixture.lock().unwrap().writes.is_empty());
    ui.set_page(Page::Data.index() as i32);
    ui.invoke_page_changed(Page::Data.index() as i32);
    assert!(!first_trade(ui).item.is_empty());
    confirm_trade(ui);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(9));
    shell.pump();
    assert!(fixture.lock().unwrap().writes.is_empty());
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(2));
    shell.pump();
    wait(&shell, || fixture.lock().unwrap().writes.len() == 1);
    assert_eq!(
        fixture.lock().unwrap().writes[0],
        ("close".into(), json!({"quantity":1}))
    );
    wait(&shell, || {
        !ui.get_market_busy()
            && shell
                .slices()
                .market
                .orders
                .first()
                .is_some_and(|o| o.quantity == 1)
    });
    assert!(sink.send(trade(3)));
    wait(&shell, || !first_trade(ui).item.is_empty());
    assert!(first_trade(ui).question.contains("close this listing"));
    confirm_trade(ui);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(11));
    shell.pump();
    wait(&shell, || fixture.lock().unwrap().writes.len() == 2);
    assert_eq!(
        fixture.lock().unwrap().writes[1],
        ("close".into(), json!({"quantity":1}))
    );
    runtime.shutdown();
}

#[path = "market/refresh.rs"]
mod refresh;
