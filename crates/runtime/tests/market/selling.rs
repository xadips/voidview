use super::*;
#[test]
fn a_removal_needs_no_inventory_access() {
    let mut h = world().mode(AccessMode::Companion).build();
    h.load(&[sell("000000000000000000000001", BRATON_ID, 1)]);
    write_ok(&h, "DELETE /v2/order/000000000000000000000001");

    let outcome = h.run(MarketIntent::RemoveOrder {
        order_id: "000000000000000000000001".into(),
    });

    assert_eq!(outcome, Outcome::Done);
}

#[test]
fn selling_unavailable_public_table_can_be_retried() {
    use runtime::selling::{Listings, SellingIntent};
    let mut h = world().unlinked().build();
    h.net.script("GET /v2/items", ok("{\"data\":[]}"));
    assert_eq!(
        h.run(SellingIntent::EnsureListings),
        market_error(MarketError::Malformed)
    );
    assert_eq!(
        h.runtime.snapshot().slices.selling.listings,
        Listings::Unavailable
    );
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert_eq!(h.net.count("GET /v2/items"), 1);
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::RefreshListings), Outcome::Done);
    assert_eq!(
        h.runtime.snapshot().slices.selling.listings,
        Listings::Available
    );
    assert_eq!(h.net.count("GET /v2/items"), 2);
}

#[test]
fn a_read_started_before_game_exit_cannot_restore_selling_evidence() {
    use runtime::selling::SellingIntent;
    let mut h = world().unlinked().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    h.fake.set_game_read(InventoryRead {
        rows: vec![held(BRATON_PATH, 2, None)],
        ..InventoryRead::default()
    });
    h.observe(Observation::GameProcess { running: true });
    wait_until("game observed", || {
        h.runtime.snapshot().slices.health.game_running
    });
    h.fake.hold_inventory(true);
    let id = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("inventory reader started", || {
        h.fake.inventory_running() > 0
    });
    h.observe(Observation::GameProcess { running: false });
    wait_until("game stopped", || {
        !h.runtime.snapshot().slices.health.game_running
    });
    h.fake.hold_inventory(false);
    assert_eq!(h.probe.finish(id), Outcome::Failed(IntentError::Cancelled));
    assert!(!h.runtime.snapshot().slices.selling.inventory_verified);
    assert!(h.runtime.snapshot().slices.selling.rows.is_empty());
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert!(h.runtime.snapshot().slices.selling.inventory_verified);
}

#[test]
fn concurrent_inventory_refresh_is_refused_until_the_first_finishes() {
    let mut h = world().unlinked().build();
    h.fake.hold_inventory(true);
    let first = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("first inventory reader", || h.fake.inventory_running() == 1);
    assert_eq!(
        h.run(CollectionIntent::RefreshInventory),
        Outcome::Failed(IntentError::Denied("an inventory read is already running"))
    );
    assert_eq!(h.fake.inventory_running(), 1);
    h.fake.hold_inventory(false);
    assert_eq!(h.probe.finish(first), Outcome::Done);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
}

#[test]
fn inventory_worker_panic_withdraws_selling_and_allows_a_retry() {
    use runtime::selling::SellingIntent;
    let mut h = world().unlinked().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert!(h.runtime.snapshot().slices.selling.inventory_verified);
    h.fake.panic_inventory(true);
    assert_eq!(
        h.run(CollectionIntent::RefreshInventory),
        Outcome::Failed(IntentError::WorkerPanicked)
    );
    assert!(!h.runtime.snapshot().slices.selling.inventory_verified);
    h.fake.panic_inventory(false);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert!(h.runtime.snapshot().slices.selling.inventory_verified);
}

#[test]
fn public_set_details_are_bounded_anonymous_and_retry_a_missing_set() {
    use runtime::selling::{SellingIntent, SetEvidence};
    let mut h = selling_set_world();
    h.net.script("GET /v2/items", ok(SELLING_SET_ITEMS));
    h.net.script(
        "GET /v2/item/a_prime_set/set",
        Ok(MarketResponse {
            status: 404,
            authorization: None,
            body: Vec::new(),
        }),
    );
    h.net
        .script("GET /v2/item/b_prime_set/set", ok(SELLING_SET_B));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    wait_until("second set processed", || {
        h.runtime
            .snapshot()
            .slices
            .selling
            .rows
            .iter()
            .any(|row| row.listing_id == "sb" && row.set == SetEvidence::Complete(2))
    });
    assert_eq!(
        h.runtime
            .snapshot()
            .slices
            .selling
            .rows
            .iter()
            .find(|r| r.listing_id == "sa")
            .unwrap()
            .set,
        SetEvidence::Unavailable
    );
    assert_eq!(h.net.tokens("GET /v2/item/a_prime_set/set"), [None]);
    assert_eq!(h.net.tokens("GET /v2/item/b_prime_set/set"), [None]);
    assert_eq!(h.net.count("GET /v2/orders/my"), 0);
    h.net
        .script("GET /v2/item/a_prime_set/set", ok(SELLING_SET_A));
    assert_eq!(h.run(SellingIntent::RetrySetDetails), Outcome::Done);
    wait_until("retried set", || {
        h.runtime
            .snapshot()
            .slices
            .selling
            .rows
            .iter()
            .any(|row| row.listing_id == "sa" && row.set == SetEvidence::Complete(2))
    });
    assert_eq!(h.net.count("GET /v2/item/b_prime_set/set"), 1);
}

#[test]
fn set_rate_limit_pauses_batch_until_explicit_refresh() {
    use runtime::selling::{SellingIntent, SetEvidence};
    let mut h = selling_set_world();
    h.net.script("GET /v2/items", ok(SELLING_SET_ITEMS));
    h.net.script(
        "GET /v2/item/a_prime_set/set",
        Ok(MarketResponse {
            status: 429,
            authorization: None,
            body: Vec::new(),
        }),
    );
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    h.net.wait_for("GET /v2/item/a_prime_set/set", 1);
    wait_until("rate limit recorded", || {
        h.runtime
            .snapshot()
            .slices
            .selling
            .set_progress
            .as_ref()
            .is_some_and(|p| p.paused)
    });
    assert_eq!(h.net.count("GET /v2/item/b_prime_set/set"), 0);
    h.net
        .script("GET /v2/item/a_prime_set/set", ok(SELLING_SET_A));
    h.net
        .script("GET /v2/item/b_prime_set/set", ok(SELLING_SET_B));
    assert_eq!(h.run(SellingIntent::RetrySetDetails), Outcome::Done);
    wait_until("sets after retry", || {
        h.runtime
            .snapshot()
            .slices
            .selling
            .rows
            .iter()
            .any(|row| row.listing_id == "sb" && row.set == SetEvidence::Complete(2))
    });
}

#[test]
fn panicking_set_lookup_pauses_batch_until_retry() {
    use runtime::selling::{SellingIntent, SetEvidence};
    let mut h = selling_set_world();
    h.net.script("GET /v2/items", ok(SELLING_SET_ITEMS));
    h.net.script_panic("GET /v2/item/a_prime_set/set");
    let original_health = h.market_health();
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    wait_until("panicking set lookup recorded", || {
        h.runtime
            .snapshot()
            .slices
            .selling
            .set_progress
            .as_ref()
            .is_some_and(|p| p.paused)
    });
    assert_eq!(h.market_health().state, HealthState::Degraded);
    h.net
        .script("GET /v2/item/a_prime_set/set", ok(SELLING_SET_A));
    h.net
        .script("GET /v2/item/b_prime_set/set", ok(SELLING_SET_B));
    assert_eq!(h.run(SellingIntent::RetrySetDetails), Outcome::Done);
    wait_until("sets after retry", || {
        h.runtime
            .snapshot()
            .slices
            .selling
            .rows
            .iter()
            .any(|row| row.listing_id == "sb" && row.set == SetEvidence::Complete(2))
    });
    assert_eq!(h.market_health(), original_health);
}

#[test]
fn a_panicking_selling_listings_worker_allows_a_retry() {
    use runtime::selling::SellingIntent;
    let mut h = world().build();
    let original_health = h.market_health();
    h.net.script_panic("GET /v2/items");
    assert_eq!(
        h.run(SellingIntent::RefreshListings),
        Outcome::Failed(IntentError::WorkerPanicked)
    );
    assert_eq!(h.market_health().state, HealthState::Failed);
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::RefreshListings), Outcome::Done);
    assert_eq!(h.market_health(), original_health);
}

#[test]
fn selling_recovery_preserves_newer_authenticated_health() {
    use runtime::selling::SellingIntent;
    let mut h = world().build();
    h.net.script_panic("GET /v2/items");
    assert_eq!(
        h.run(SellingIntent::RefreshListings),
        Outcome::Failed(IntentError::WorkerPanicked)
    );
    h.script_account(&[]);
    assert_eq!(h.refresh(), Outcome::Done);
    let authenticated = h.market_health();
    assert_ne!(authenticated.state, HealthState::Failed);
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::RefreshListings), Outcome::Done);
    assert_eq!(h.market_health(), authenticated);
}

#[test]
fn guarded_complete_set_create_requires_live_components_and_reservations() {
    use runtime::selling::{SellingIntent, SetEvidence};
    let mut h = selling_set_world();
    h.fake.set_game_read(InventoryRead {
        rows: vec![
            held("/Lotus/Types/Recipes/ABp", 2, None),
            held("/Lotus/Types/Recipes/ABlade", 4, None),
            held("/Lotus/Types/Recipes/BBp", 2, None),
            held("/Lotus/Types/Recipes/BBlade", 2, None),
        ],
        meta: Some(snapshot(SNAPSHOT_TIME)),
        ..InventoryRead::default()
    });
    h.net.script("GET /v2/items", ok(SELLING_SET_ITEMS));
    h.net
        .script("GET /v2/item/a_prime_set/set", ok(SELLING_SET_A));
    h.net
        .script("GET /v2/item/b_prime_set/set", ok(SELLING_SET_B));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    wait_until("set details", || {
        h.runtime
            .snapshot()
            .slices
            .selling
            .rows
            .iter()
            .any(|row| row.listing_id == "sa" && row.set == SetEvidence::Complete(2))
    });
    assert!(h.market().listable_sets.is_empty());
    h.net.script("GET /v2/me", ok("{}"));
    let set_order = sell("000000000000000000000001", "sb", 1);
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[set_order])));
    assert_eq!(
        h.run(MarketIntent::LinkToken {
            token: Secret::new("fake-token")
        }),
        Outcome::Done
    );
    let market = h.market();
    assert!(
        market
            .set_commitments
            .contains(&("/Lotus/Types/Recipes/ABlade".into(), Some(0)))
    );
    assert!(
        market
            .set_commitments
            .contains(&("/Lotus/Types/Recipes/BBlade".into(), Some(1)))
    );
    let sets = market.listable_sets.clone();
    let a = sets
        .iter()
        .find(|row| row.row_id == "/Lotus/Weapons/A#set")
        .unwrap();
    assert_eq!(a.quantity, 2);
    assert!(
        a.components
            .contains(&("/Lotus/Types/Recipes/ABlade".into(), 2, 4))
    );
    let create = |quantity| MarketIntent::CreateSetOrder {
        row_id: "/Lotus/Weapons/A#set".into(),
        platinum: 20,
        quantity,
        visible: true,
    };
    assert_eq!(
        h.run(create(3)),
        refused("Not enough verified unreserved inventory")
    );
    let mut existing = sell("000000000000000000000002", "sa", 1);
    existing.platinum = 20;
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[existing])));
    assert_eq!(h.run(MarketIntent::RefreshOrders), Outcome::Done);
    let before = h.orders();
    assert_eq!(h.run(create(1)), refused(runtime::market::DUPLICATE_ORDER));
    assert_eq!(h.net.count("POST /v2/order"), 0);
    assert_eq!(h.market().link, LinkState::Linked);
    assert_eq!(h.orders(), before);
    h.net.script(
        "GET /v2/orders/my",
        ok(&orders_json(&[sell("000000000000000000000001", "sb", 1)])),
    );
    assert_eq!(h.run(MarketIntent::RefreshOrders), Outcome::Done);
    write_ok(&h, "POST /v2/order");
    assert_eq!(h.run(create(2)), Outcome::Done);
    assert_eq!(
        h.net.bodies("POST /v2/order"),
        vec![r#"{"itemId":"sa","type":"sell","platinum":20,"quantity":2,"visible":true}"#]
    );
}

#[test]
fn set_order_quantity_updates_use_components_and_exclude_the_order_itself() {
    use runtime::selling::{SellingIntent, SetEvidence};
    let mut h = selling_set_world();
    h.fake.set_game_read(InventoryRead {
        rows: vec![
            held("/Lotus/Types/Recipes/ABp", 2, None),
            held("/Lotus/Types/Recipes/ABlade", 4, None),
        ],
        meta: Some(snapshot(SNAPSHOT_TIME)),
        ..InventoryRead::default()
    });
    let stropha_items = SELLING_SET_ITEMS
        .replace("a_prime", "stropha")
        .replace("A Prime", "Stropha");
    let stropha_set = SELLING_SET_A.replace("a_prime", "stropha");
    h.net.script("GET /v2/items", ok(&stropha_items));
    h.net
        .script("GET /v2/item/stropha_set/set", ok(&stropha_set));
    h.net
        .script("GET /v2/item/b_prime_set/set", ok(SELLING_SET_B));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    wait_until("set details", || {
        h.runtime
            .snapshot()
            .slices
            .selling
            .rows
            .iter()
            .any(|row| row.listing_id == "sa" && row.set == SetEvidence::Complete(2))
    });
    h.net.script("GET /v2/me", ok("{}"));
    h.net.script(
        "GET /v2/orders/my",
        ok(&orders_json(&[sell("000000000000000000000001", "sa", 1)])),
    );
    assert_eq!(
        h.run(MarketIntent::LinkToken {
            token: Secret::new("fake-token")
        }),
        Outcome::Done
    );
    assert_eq!(h.orders()[0].display_owned, Some(2));
    assert_eq!(h.orders()[0].owned, None);
    assert_eq!(h.orders()[0].row_id, None);
    assert_eq!(
        h.run(edit(3)),
        refused("Not enough verified unreserved inventory")
    );
    write_ok(&h, "PATCH /v2/order/000000000000000000000001");
    assert_eq!(h.run(edit(2)), Outcome::Done);
    assert_eq!(
        h.net.bodies("PATCH /v2/order/000000000000000000000001"),
        vec![r#"{"platinum":30,"quantity":2}"#]
    );
    let mut listing = sell("000000000000000000000001", "sa", 2);
    listing.platinum = 30;
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[listing.clone()])));
    assert_eq!(h.refresh(), Outcome::Done);
    listing.quantity = 1;
    h.net
        .script("POST /v2/order/000000000000000000000001/close", ok("{}"));
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[listing])));
    assert_eq!(
        h.run(MarketIntent::CloseOrderLot {
            order_id: "000000000000000000000001".into(),
            old_quantity: 2,
            per_trade: 1,
            confirm_last: false,
        }),
        Outcome::Done
    );
    assert!(!h.runtime.snapshot().slices.selling.inventory_verified);
    assert_eq!(
        h.run(edit(2)),
        Outcome::Failed(IntentError::Denied(NEEDS_VERIFIED_INVENTORY))
    );
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
}

#[test]
fn decreasing_a_set_order_needs_no_single_inventory_row() {
    let mut h = world().mode(AccessMode::Companion).build();
    h.net.script("GET /v2/items", ok(SELLING_SET_ITEMS));
    h.net.script(
        "GET /v2/orders/my",
        ok(&orders_json(&[sell("000000000000000000000001", "sa", 2)])),
    );
    assert_eq!(h.refresh(), Outcome::Done);
    write_ok(&h, "PATCH /v2/order/000000000000000000000001");
    assert_eq!(h.run(edit(1)), Outcome::Done);
    assert_eq!(
        h.net.bodies("PATCH /v2/order/000000000000000000000001"),
        vec![r#"{"platinum":30,"quantity":1}"#]
    );
}

#[test]
fn set_order_increase_counts_competing_component_orders() {
    use runtime::selling::{SellingIntent, SetEvidence};
    let mut h = selling_set_world();
    h.fake.set_game_read(InventoryRead {
        rows: vec![
            held("/Lotus/Types/Recipes/ABp", 2, None),
            held("/Lotus/Types/Recipes/ABlade", 4, None),
        ],
        meta: Some(snapshot(SNAPSHOT_TIME)),
        ..InventoryRead::default()
    });
    h.net.script("GET /v2/items", ok(SELLING_SET_ITEMS));
    h.net
        .script("GET /v2/item/a_prime_set/set", ok(SELLING_SET_A));
    h.net
        .script("GET /v2/item/b_prime_set/set", ok(SELLING_SET_B));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    wait_until("set details", || {
        h.runtime
            .snapshot()
            .slices
            .selling
            .rows
            .iter()
            .any(|row| row.listing_id == "sa" && row.set == SetEvidence::Complete(2))
    });
    h.net.script("GET /v2/me", ok("{}"));
    let mut component = sell("000000000000000000000002", "ap", 1);
    component.visible = false;
    h.net.script(
        "GET /v2/orders/my",
        ok(&orders_json(&[
            sell("000000000000000000000001", "sa", 1),
            component,
        ])),
    );
    assert_eq!(
        h.run(MarketIntent::LinkToken {
            token: Secret::new("fake-token")
        }),
        Outcome::Done
    );
    assert_eq!(h.orders()[0].display_owned, Some(2));
    assert_eq!(
        h.run(edit(2)),
        refused("Not enough verified unreserved inventory")
    );
    assert_eq!(h.net.count("PATCH /v2/order/000000000000000000000001"), 0);
}

#[test]
fn unverified_set_members_or_order_variant_refuse_quantity_changes() {
    let mut h = world().build();
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    h.net.script("GET /v2/items", ok(SELLING_SET_ITEMS));
    h.net.script(
        "GET /v2/orders/my",
        ok(&orders_json(&[sell("000000000000000000000001", "sa", 1)])),
    );
    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(h.orders()[0].display_owned, None);
    assert_eq!(h.run(edit(2)), refused("Set components are not verified"));
    assert_eq!(h.net.count("PATCH /v2/order/000000000000000000000001"), 0);

    let mut malformed = sell("000000000000000000000001", "sa", 2);
    malformed.subtype = Some("crafted");
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[malformed])));
    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(h.orders()[0].display_owned, None);
    assert_eq!(
        h.run(edit(1)),
        refused("Set listing variant cannot be verified")
    );
    assert_eq!(h.net.count("PATCH /v2/order/000000000000000000000001"), 0);
}
