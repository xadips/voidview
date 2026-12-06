use super::*;
use std::time::Duration;
#[test]
fn the_item_table_is_fetched_once() {
    let mut h = world().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    h.net.script("GET /v2/orders/my", ok(&orders_json(&[])));
    h.net.script("GET /v2/orders/my", ok(&orders_json(&[])));

    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(h.refresh(), Outcome::Done);

    assert_eq!(h.net.count("GET /v2/items"), 1);
    assert_eq!(h.net.count("GET /v2/orders/my"), 2);
}

#[test]
fn concurrent_first_reads_share_one_item_fetch() {
    let mut h = world().build();
    let release = h.net.script_held("GET /v2/items", ok(ITEMS));
    h.net.script("GET /v2/orders/my", ok(&orders_json(&[])));
    h.net.script("GET /v2/orders/my", ok(&orders_json(&[])));
    let a = h.runtime.dispatch(MarketIntent::RefreshOrders);
    h.net.wait_for("GET /v2/items", 1);
    let b = h.runtime.dispatch(MarketIntent::RefreshOrders);
    thread::sleep(Duration::from_millis(50));
    release.send(()).unwrap();

    assert_eq!(h.probe.finish(a), Outcome::Done);
    assert_eq!(h.probe.finish(b), Outcome::Done);
    assert_eq!(h.net.count("GET /v2/items"), 1);
}

#[test]
fn refresh_status_reads_the_store_and_asks_the_network_for_nothing() {
    let mut linked = world().build();
    assert_eq!(linked.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(linked.market().link, LinkState::Linked);

    let mut unlinked = world().unlinked().build();
    assert_eq!(unlinked.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(unlinked.market().link, LinkState::Unlinked);

    assert_eq!(linked.net.total() + unlinked.net.total(), 0);
}

#[test]
fn a_failed_fetch_keeps_the_orders_already_held() {
    let mut h = world().build();
    h.load(&[sell("000000000000000000000001", BRATON_ID, 1)]);
    let fetched_at = h.market().fetched_at;
    h.net
        .script("GET /v2/orders/my", Err(MarketError::Unreachable));

    assert_eq!(h.refresh(), market_error(MarketError::Unreachable));

    let market = h.market();
    assert_eq!(market.orders.len(), 1);
    assert_eq!(market.link, LinkState::Linked);
    assert_eq!(market.fetched_at, fetched_at);
    let health = h.market_health();
    assert_eq!(health.state, HealthState::Degraded);
    assert_eq!(health.message, failure_message(MarketError::Unreachable));
    assert!(health.last_success.is_some(), "the last success is kept");
}

#[test]
fn a_failed_item_fetch_keeps_the_held_orders_and_is_retried() {
    let mut h = world().build();
    h.net.script("GET /v2/items", Err(MarketError::Unreachable));
    assert_eq!(h.refresh(), market_error(MarketError::Unreachable));
    assert!(h.orders().is_empty());

    h.load(&[sell("000000000000000000000001", BRATON_ID, 1)]);
    assert_eq!(h.net.count("GET /v2/items"), 2);
}

#[test]
fn a_panicking_transport_fails_its_intent_and_the_runtime_survives() {
    let mut h = world().build();
    h.net.script_panic("GET /v2/items");
    assert_eq!(h.refresh(), Outcome::Failed(IntentError::WorkerPanicked));
    h.load(&[]);
    assert_eq!(h.market().link, LinkState::Linked);
}

#[test]
fn an_edit_price_outside_the_markets_bounds_is_refused_without_a_request() {
    let mut h = editing(
        vec![held(BRATON_PATH, 3, None)],
        sell("000000000000000000000001", BRATON_ID, 1),
    );
    let outcome = h.run(MarketIntent::UpdateOrder {
        order_id: "000000000000000000000001".into(),
        platinum: 0,
        quantity: 1,
    });
    assert_eq!(outcome, refused(runtime::market::OUT_OF_BOUNDS));
    assert!(!h.net.wrote());
}

#[test]
fn selling_signed_out_fetches_public_items_once_and_withdraws_lost_inventory() {
    use runtime::selling::{Listings, SellingIntent, SellingQuery};
    // This case has no saved snapshot to fall back to when the live read fails.
    let mut h = world().unlinked().snapshot(None).build();
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert_eq!(
        h.runtime.snapshot().slices.selling.listings,
        Listings::Available
    );
    assert!(!h.runtime.snapshot().slices.selling.inventory_verified);
    assert!(h.runtime.snapshot().slices.selling.rows.is_empty());
    h.fake.set_game_read(InventoryRead {
        rows: vec![held(BRATON_PATH, 2, None)],
        ..InventoryRead::default()
    });
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    let s = h.runtime.snapshot().slices.selling;
    assert!(s.inventory_verified);
    assert_eq!(s.rows.len(), 1);
    assert_eq!(s.rows[0].item.platinum, None);
    assert_eq!(
        h.run(SellingIntent::SetQuery(SellingQuery {
            duplicates_only: true,
            highest_platinum: true,
            ..Default::default()
        })),
        Outcome::Done
    );
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert_eq!(h.net.count("GET /v2/items"), 1);
    assert_eq!(h.net.tokens("GET /v2/items"), [None]);
    assert_eq!(h.net.count("GET /v2/orders/my"), 0);
    assert!(!h.net.wrote());
    h.fake
        .fail_inventory(Some(BackendError::Refused("fixture failure")));
    assert!(matches!(
        h.run(CollectionIntent::RefreshInventory),
        Outcome::Failed(_)
    ));
    let selling = h.runtime.snapshot().slices.selling;
    assert!(!selling.inventory_verified);
    assert_eq!(selling.inventory_saved_at, None);
    assert_eq!(selling.listings, Listings::Available);
    assert!(selling.rows.is_empty());
    h.fake.fail_inventory(None);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert_eq!(
        h.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Done
    );
    assert!(h.runtime.snapshot().slices.selling.rows.is_empty());
    assert!(!h.runtime.snapshot().slices.selling.inventory_verified);
}

#[test]
fn selling_failed_inventory_read_keeps_saved_preview_until_downgrade() {
    use runtime::selling::{Listings, SellingIntent};
    let mut h = world()
        .unlinked()
        .rows(vec![held(BRATON_PATH, 2, None)])
        .build();
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert!(h.runtime.snapshot().slices.selling.inventory_verified);

    h.fake
        .fail_inventory(Some(BackendError::Refused("fixture failure")));
    assert!(matches!(
        h.run(CollectionIntent::RefreshInventory),
        Outcome::Failed(_)
    ));
    let preview = h.runtime.snapshot().slices.selling;
    assert!(!preview.inventory_verified);
    assert_eq!(preview.inventory_saved_at, Some(SNAPSHOT_TIME as u64));
    assert_eq!(preview.listings, Listings::Available);
    assert_eq!(preview.rows.len(), 1);
    assert_eq!(preview.rows[0].item.id, BRATON_PATH);
    assert_eq!(preview.rows[0].item.quantity, 2);
    assert_eq!(preview.rows[0].listing_id, BRATON_ID);
    assert_eq!(h.net.count("GET /v2/items"), 1);
    assert_eq!(h.net.tokens("GET /v2/items"), [None]);
    assert_eq!(h.net.count("GET /v2/orders/my"), 0);
    assert!(!h.net.wrote());

    assert_eq!(
        h.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Done
    );
    let withdrawn = h.runtime.snapshot().slices.selling;
    assert!(!withdrawn.inventory_verified);
    assert_eq!(withdrawn.inventory_saved_at, None);
    assert!(withdrawn.rows.is_empty());
    assert_eq!(withdrawn.listings, Listings::Available);
}

#[test]
fn selling_refreshes_join_the_public_fetch_in_flight() {
    use runtime::selling::SellingIntent;
    let mut h = world().unlinked().build();
    let release = h.net.script_held("GET /v2/items", ok(ITEMS));
    let first = h.runtime.dispatch(SellingIntent::EnsureListings);
    h.net.wait_for("GET /v2/items", 1);
    let second = h.runtime.dispatch(SellingIntent::RefreshListings);
    thread::sleep(Duration::from_millis(50));
    release.send(()).unwrap();
    assert_eq!(h.probe.finish(first), Outcome::Done);
    assert_eq!(h.probe.finish(second), Outcome::Done);
    assert_eq!(h.net.count("GET /v2/items"), 1);
    assert_eq!(h.net.tokens("GET /v2/items"), [None]);
    assert_eq!(h.net.count("GET /v2/orders/my"), 0);
}

#[test]
fn public_set_requests_do_not_depend_on_inventory_access_or_query() {
    use runtime::selling::{SellingIntent, SellingQuery};
    let mut without_inventory = selling_set_world();
    let mut with_inventory = selling_set_world();
    assert_eq!(
        without_inventory.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Done
    );
    assert_eq!(
        with_inventory.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert_eq!(
        with_inventory.run(SellingIntent::SetQuery(SellingQuery {
            search: "unrelated search".into(),
            duplicates_only: true,
            ..SellingQuery::default()
        })),
        Outcome::Done
    );
    for h in [&mut without_inventory, &mut with_inventory] {
        h.net.script("GET /v2/items", ok(SELLING_SET_ITEMS));
        h.net
            .script("GET /v2/item/a_prime_set/set", ok(SELLING_SET_A));
        h.net
            .script("GET /v2/item/b_prime_set/set", ok(SELLING_SET_B));
        assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
        wait_until("public set details", || {
            h.runtime
                .snapshot()
                .slices
                .selling
                .set_progress
                .as_ref()
                .is_some_and(|p| p.checked == 2)
        });
    }
    let routes = |h: &Harness| {
        lock(&h.net.seen)
            .iter()
            .map(|s| s.route.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(routes(&without_inventory), routes(&with_inventory));
    assert_eq!(
        routes(&without_inventory),
        [
            "GET /v2/items",
            "GET /v2/item/a_prime_set/set",
            "GET /v2/item/b_prime_set/set"
        ]
    );
    assert!(
        !without_inventory
            .runtime
            .snapshot()
            .slices
            .selling
            .inventory_verified
    );
    assert_eq!(
        without_inventory.net.tokens("GET /v2/item/a_prime_set/set"),
        [None]
    );
    assert_eq!(
        without_inventory.net.tokens("GET /v2/item/b_prime_set/set"),
        [None]
    );
}

#[test]
fn shutdown_completes_every_joined_selling_request() {
    use runtime::selling::SellingIntent;
    let mut h = world().unlinked().build();
    let release = h.net.script_held("GET /v2/items", ok(ITEMS));
    let first = h.runtime.dispatch(SellingIntent::EnsureListings);
    h.net.wait_for("GET /v2/items", 1);
    let second = h.runtime.dispatch(SellingIntent::RefreshListings);
    while !h
        .probe
        .outcomes
        .iter()
        .any(|(id, outcome)| *id == second && *outcome == Outcome::Accepted)
    {
        h.probe.pull();
    }
    let unblock = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        release.send(()).unwrap();
    });
    h.runtime.shutdown();
    unblock.join().unwrap();
    assert_eq!(
        h.probe.finish(first),
        Outcome::Failed(IntentError::Shutdown)
    );
    assert_eq!(
        h.probe.finish(second),
        Outcome::Failed(IntentError::Shutdown)
    );
}
