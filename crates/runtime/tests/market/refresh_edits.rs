use super::*;

const ORDER: &str = "000000000000000000000001";
const PATCH: &str = "PATCH /v2/order/000000000000000000000001";

fn held_refresh(h: &Harness) {
    h.fake.hold_inventory(true);
    h.observe(Observation::InventorySynced);
    wait_until("held inventory refresh", || h.fake.inventory_running() > 0);
    wait_until("stock verification withdrawn", || {
        !h.runtime.snapshot().slices.selling.inventory_verified
    });
}

#[test]
fn refresh_allows_price_and_reduction_but_not_increase() {
    let mut h = world().rows(vec![held(BRATON_PATH, 5, None)]).build();
    let mut order = sell(ORDER, BRATON_ID, 3);
    h.load(&[order.clone()]);
    held_refresh(&h);
    assert_eq!(
        h.run(edit(4)),
        Outcome::Failed(IntentError::Denied(NEEDS_VERIFIED_INVENTORY))
    );
    h.net.script(PATCH, ok("{}"));
    order.platinum = 30;
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[order.clone()])));
    assert_eq!(h.run(edit(3)), Outcome::Done);
    assert_eq!(h.net.bodies(PATCH), vec![r#"{"platinum":30}"#.to_owned()]);

    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[order.clone()])));
    h.net.script(PATCH, ok("{}"));
    order.quantity = 2;
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[order])));
    assert_eq!(h.run(edit(2)), Outcome::Done);
    assert_eq!(h.net.bodies(PATCH)[1], r#"{"platinum":30,"quantity":2}"#);
    assert!(h.fake.inventory_running() > 0);
    h.fake.hold_inventory(false);
}

#[test]
fn refresh_reduction_refuses_remote_changes_before_writing() {
    let mut h = world().rows(vec![held(BRATON_PATH, 5, None)]).build();
    let mut order = sell(ORDER, BRATON_ID, 3);
    h.load(&[order.clone()]);
    held_refresh(&h);
    order.quantity = 1;
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[order])));
    assert_eq!(h.run(edit(2)), market_error(MarketError::Rejected));
    assert_eq!(h.net.count(PATCH), 0);
    h.fake.hold_inventory(false);
}

#[test]
fn refresh_reduction_rejects_invalid_lot_sizes() {
    let mut h = world().rows(vec![held(BRATON_PATH, 5, None)]).build();
    let mut order = sell(ORDER, BRATON_ID, 4);
    order.per_trade = 2;
    h.load(&[order]);
    held_refresh(&h);
    assert_eq!(h.run(edit(3)), refused("Order lot size cannot be verified"));
    assert_eq!(h.net.count(PATCH), 0);
    h.fake.hold_inventory(false);
}
