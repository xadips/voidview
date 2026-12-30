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

#[test]
fn selling_shows_snapshot_during_refresh_and_retry_after_failure() {
    use runtime::collection::RefreshState;
    use runtime::selling::SellingIntent;

    let mut h = world()
        .unlinked()
        .rows(vec![held(BRATON_PATH, 2, None)])
        .build();
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    h.fake.hold_inventory(true);
    let first = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("initial refresh shows saved inventory", || {
        let slices = h.runtime.snapshot().slices;
        slices.collection.inventory == RefreshState::Running
            && slices.selling.inventory_saved_at == Some(SNAPSHOT_TIME as u64)
            && !slices.selling.inventory_verified
            && slices.selling.rows.len() == 1
    });
    h.fake.hold_inventory(false);
    assert_eq!(h.probe.finish(first), Outcome::Done);
    assert!(h.runtime.snapshot().slices.selling.inventory_verified);

    h.fake.hold_inventory(true);
    let read = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("inventory refresh started", || {
        let slices = h.runtime.snapshot().slices;
        slices.collection.inventory == RefreshState::Running
            && slices.selling.inventory_saved_at == Some(SNAPSHOT_TIME as u64)
            && !slices.selling.inventory_verified
    });
    let preview = h.runtime.snapshot().slices.selling;
    assert_eq!(preview.rows.len(), 1);
    assert_eq!(preview.rows[0].item.quantity, 2);
    h.fake.hold_inventory(false);
    assert_eq!(h.probe.finish(read), Outcome::Done);
    let current = h.runtime.snapshot().slices.selling;
    assert!(current.inventory_verified);
    assert_eq!(current.inventory_saved_at, None);

    h.fake
        .fail_inventory(Some(BackendError::Refused("fixture failure")));
    assert!(matches!(
        h.run(CollectionIntent::RefreshInventory),
        Outcome::Failed(_)
    ));
    h.fake.fail_inventory(None);
    h.fake.hold_inventory(true);
    let retry = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("inventory retry started", || {
        let slices = h.runtime.snapshot().slices;
        slices.collection.inventory == RefreshState::Running
            && slices.selling.inventory_saved_at == Some(SNAPSHOT_TIME as u64)
            && !slices.selling.inventory_verified
    });
    let preview = h.runtime.snapshot().slices.selling;
    assert_eq!(preview.rows.len(), 1);
    assert_eq!(preview.rows[0].item.quantity, 2);
    h.fake.hold_inventory(false);
    assert_eq!(h.probe.finish(retry), Outcome::Done);
    assert!(h.runtime.snapshot().slices.selling.inventory_verified);

    h.fake.hold_inventory(true);
    let pending = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("refresh before access downgrade", || {
        h.runtime.snapshot().slices.collection.inventory == RefreshState::Running
    });
    assert_eq!(
        h.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Done
    );
    assert_eq!(
        h.probe.finish(pending),
        Outcome::Failed(IntentError::Cancelled)
    );
    h.fake.hold_inventory(false);
    let withdrawn = h.runtime.snapshot().slices.selling;
    assert!(!withdrawn.inventory_verified);
    assert_eq!(withdrawn.inventory_saved_at, None);
    assert!(withdrawn.rows.is_empty());
}

#[test]
fn selling_keeps_verified_rows_during_refresh_without_a_snapshot() {
    use runtime::collection::RefreshState;
    use runtime::selling::SellingIntent;

    let mut h = world().unlinked().snapshot(None).build();
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    h.fake.set_game_read(InventoryRead {
        rows: vec![held(BRATON_PATH, 2, None)],
        ..InventoryRead::default()
    });
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    h.fake.hold_inventory(true);
    let read = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("inventory refresh started", || {
        h.runtime.snapshot().slices.collection.inventory == RefreshState::Running
    });
    let current = h.runtime.snapshot().slices.selling;
    assert!(current.inventory_verified);
    assert_eq!(current.inventory_saved_at, None);
    assert_eq!(current.rows[0].item.quantity, 2);
    h.fake.hold_inventory(false);
    assert_eq!(h.probe.finish(read), Outcome::Done);
}

#[test]
fn managed_refresh_projects_preview_when_market_opens_during_read() {
    use runtime::selling::SellingIntent;

    let mut h = world()
        .managed()
        .unlinked()
        .rows(vec![held(BRATON_PATH, 2, None)])
        .build();
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    h.managed_hold.store(true, Ordering::SeqCst);
    let read = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("managed read begins", || {
        h.managed_running.load(Ordering::SeqCst) == 1
    });
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    let preview = h.runtime.snapshot().slices.selling;
    assert_eq!(preview.inventory_saved_at, Some(SNAPSHOT_TIME as u64));
    assert!(!preview.inventory_verified);
    assert_eq!(preview.rows[0].item.quantity, 2);
    h.managed_quantity.store(5, Ordering::SeqCst);
    h.managed_hold.store(false, Ordering::SeqCst);
    assert_eq!(h.probe.finish(read), Outcome::Done);
    let completed = h.runtime.snapshot().slices.selling;
    assert!(completed.inventory_verified);
    assert_eq!(completed.rows[0].item.quantity, 5);
}

#[test]
fn first_managed_read_populates_open_market_after_catalogue_loads() {
    use runtime::selling::SellingIntent;

    let mut h = world()
        .managed()
        .unlinked()
        .rows(vec![held(BRATON_PATH, 2, None)])
        .build();
    h.managed_hold.store(true, Ordering::SeqCst);
    let read = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("first managed read begins", || {
        h.managed_running.load(Ordering::SeqCst) == 1
    });
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert!(h.runtime.snapshot().slices.selling.rows.is_empty());
    h.managed_hold.store(false, Ordering::SeqCst);
    assert_eq!(h.probe.finish(read), Outcome::Done);
    let selling = h.runtime.snapshot().slices.selling;
    assert!(selling.inventory_verified);
    assert_eq!(selling.rows[0].item.quantity, 2);
}

#[test]
fn managed_market_retains_display_preview_only_during_profile_refresh() {
    use runtime::data::ProfileMode;
    use runtime::selling::SellingIntent;

    let mut relic = held("/Lotus/Types/Game/Projections/test", 3, None);
    relic.category = Some(warframe_domain::Category::Relic);
    let mut builder = world()
        .managed()
        .unlinked()
        .facts(warframe_acquisition::MasteryFacts::from_parts(
            [(BRATON_PATH.to_owned(), 450_000)].into(),
            Default::default(),
        ))
        .rows(vec![held(BRATON_PATH, 2, None), relic]);
    builder.history = true;
    builder.rivens = Some(warframe_acquisition::RivenHoldings::with_coverage(
        Vec::new(),
        Default::default(),
        true,
    ));
    let mut h = builder.build();
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert_eq!(h.runtime.snapshot().slices.data.profile.id, Some(1));
    wait_until("managed history loads", || {
        !h.runtime.snapshot().slices.data.balances.is_empty()
    });
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert_eq!(h.runtime.snapshot().slices.selling.rows.len(), 1);

    assert_eq!(
        h.run(CollectionIntent::SetQuery(
            runtime::collection::CollectionQuery {
                search: "Item".into(),
                spare_only: true,
                ..Default::default()
            }
        )),
        Outcome::Done
    );

    assert_eq!(
        h.run(SellingIntent::SetQuery(runtime::selling::SellingQuery {
            highest_platinum: true,
            ..Default::default()
        })),
        Outcome::Done
    );

    h.managed_hold.store(true, Ordering::SeqCst);
    let read = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("managed refresh begins with preview", || {
        assert!(h.runtime.snapshot().slices.selling.query.highest_platinum);
        assert_eq!(
            h.run(SellingIntent::SetQuery(runtime::selling::SellingQuery {
                duplicates_only: true,
                ..Default::default()
            })),
            Outcome::Done
        );
        let slices = h.runtime.snapshot().slices;
        slices.data.profile.mode == ProfileMode::Verifying
            && slices.selling.inventory_saved_at == Some(SNAPSHOT_TIME as u64)
            && !slices.selling.inventory_verified
            && slices.selling.rows.len() == 1
            && h.managed_running.load(Ordering::SeqCst) == 1
    });
    let slices = h.runtime.snapshot().slices;
    assert_eq!(slices.selling.rows[0].item.quantity, 2);
    assert!(slices.data.refresh_preview);
    assert_eq!(slices.data.balances[0].credits, Some(42));
    assert_eq!(
        h.run(runtime::data::DataIntent::Scoped {
            generation: slices.data.profile.generation,
            action: Box::new(runtime::data::DataIntent::Refresh),
        }),
        Outcome::Failed(IntentError::Denied("account profile is not available"))
    );
    assert!(!slices.collection.snapshot_live);
    assert!(slices.collection.query.spare_only);
    assert_eq!(slices.collection.query.search, "Item");
    assert!(!slices.collection.checklist_verified);
    assert!(slices.collection.mastery_helper_holdings.is_none());
    assert_eq!(
        slices
            .collection
            .saved_mastery_helper_holdings
            .as_ref()
            .unwrap()
            .facts
            .xp(BRATON_PATH),
        450_000
    );
    assert_eq!(
        slices
            .collection
            .saved_relic_holdings
            .as_ref()
            .unwrap()
            .rows[0]
            .quantity,
        3
    );
    assert_eq!(slices.rivens.inventory_saved_at, Some(SNAPSHOT_TIME as u64));
    assert_eq!(
        h.run(CollectionIntent::SetQuery(
            runtime::collection::CollectionQuery {
                search: "tem".into(),
                spare_only: false,
                ..Default::default()
            }
        )),
        Outcome::Done
    );
    assert!(
        h.runtime
            .snapshot()
            .slices
            .collection
            .rows
            .iter()
            .any(|row| row.id == BRATON_PATH && row.quantity == 2)
    );
    h.current_profile.store(2, Ordering::SeqCst);
    h.managed_quantity.store(7, Ordering::SeqCst);
    h.managed_hold.store(false, Ordering::SeqCst);
    assert_eq!(h.probe.finish(read), Outcome::Done);
    let next = h.runtime.snapshot().slices;
    assert_eq!(next.data.profile.id, Some(2));
    assert!(!next.data.refresh_preview);
    assert_eq!(next.collection.query.search, "tem");
    assert!(!next.collection.query.spare_only);
    assert_ne!(next.selling.inventory_saved_at, Some(SNAPSHOT_TIME as u64));
    assert!(next.selling.inventory_verified);
    assert!(next.selling.query.duplicates_only);
    assert!(!next.selling.query.highest_platinum);
    assert_eq!(next.selling.rows[0].item.id, BRATON_PATH);
    assert_eq!(next.selling.rows[0].item.quantity, 7);

    h.managed_hold.store(true, Ordering::SeqCst);
    h.observe(Observation::InventoryVerificationRequired);
    wait_until("sync verification shows saved inventory", || {
        let slices = h.runtime.snapshot().slices;
        slices.data.profile.mode == ProfileMode::Verifying
            && slices.selling.inventory_saved_at == Some(SNAPSHOT_TIME as u64)
            && !slices.selling.inventory_verified
            && slices.selling.rows.len() == 1
    });
    h.observe(Observation::InventoryVerificationRequired);
    wait_until("coalesced verification retains preview", || {
        let slices = h.runtime.snapshot().slices;
        slices.data.profile.mode == ProfileMode::Verifying
            && slices.selling.inventory_saved_at == Some(SNAPSHOT_TIME as u64)
            && slices.selling.rows.len() == 1
    });
    h.observe(Observation::InventorySynced);
    wait_until("sync read begins", || {
        h.managed_running.load(Ordering::SeqCst) == 1
    });
    assert_eq!(h.runtime.snapshot().slices.selling.rows[0].item.quantity, 7);
    h.managed_quantity.store(4, Ordering::SeqCst);
    h.current_profile.store(1, Ordering::SeqCst);
    h.managed_hold.store(false, Ordering::SeqCst);
    wait_until("sync activates newly verified profile", || {
        let slices = h.runtime.snapshot().slices;
        slices.data.profile.id == Some(1)
            && slices.data.profile.mode == ProfileMode::Live
            && slices.selling.inventory_saved_at.is_none()
    });
    assert!(h.runtime.snapshot().slices.selling.inventory_verified);
    assert_eq!(
        h.runtime.snapshot().slices.selling.rows[0].item.id,
        BRATON_PATH
    );

    assert_eq!(h.runtime.snapshot().slices.selling.rows[0].item.quantity, 4);

    h.managed_hold.store(true, Ordering::SeqCst);
    let pending = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("second managed refresh starts", || {
        h.managed_running.load(Ordering::SeqCst) == 1
    });
    h.observe(Observation::AccountLogout);
    assert_eq!(
        h.probe.finish(pending),
        Outcome::Failed(IntentError::Cancelled)
    );
    h.managed_hold.store(false, Ordering::SeqCst);
    let withdrawn = h.runtime.snapshot().slices;
    assert_eq!(withdrawn.data.profile.mode, ProfileMode::Waiting);
    assert!(!withdrawn.data.refresh_preview);
    assert!(withdrawn.data.balances.is_empty());
    assert!(withdrawn.selling.rows.is_empty());
    assert!(withdrawn.collection.rows.is_empty());
    assert!(withdrawn.collection.saved_relic_holdings.is_none());
    assert!(withdrawn.rivens.inventory_saved_at.is_none());
    assert_eq!(withdrawn.selling.inventory_saved_at, None);
}
