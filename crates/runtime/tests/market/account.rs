use super::*;
#[test]
fn an_unlinked_session_asks_for_nothing() {
    let mut h = world().unlinked().build();

    assert_eq!(h.refresh(), Outcome::Done);

    assert_eq!(h.market().link, LinkState::Unlinked);
    assert!(h.orders().is_empty());
    assert_eq!(h.net.total(), 0, "nothing may be requested without a token");
}

#[test]
fn a_linked_session_lists_and_reconciles() {
    let mut h = world().snapshot(None).build();

    h.load(&[sell("000000000000000000000001", BRATON_ID, 1)]);

    let market = h.market();
    assert_eq!(market.link, LinkState::Linked);
    assert_eq!(market.orders.len(), 1);
    // No snapshot, so nothing is claimed.
    assert_eq!(market.orders[0].status, OrderStatus::Unverifiable);
    assert_eq!(
        market.orders[0].name.as_deref(),
        Some("Braton Prime Blueprint")
    );
    assert_eq!(market.listed_platinum, 12);
    assert_eq!(h.market_health().state, HealthState::Ready);
}

#[test]
fn a_stale_panicking_read_cannot_replace_signed_out_health() {
    let mut h = world().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    let release = h.net.script_held_panic("GET /v2/orders/my");
    let read = h.runtime.dispatch(MarketIntent::RefreshOrders);
    h.net.wait_for("GET /v2/orders/my", 1);
    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
    let signed_out_health = h.market_health();

    release.send(()).unwrap();
    assert_eq!(
        h.probe.finish(read),
        Outcome::Failed(IntentError::Cancelled)
    );
    assert_eq!(h.market().link, LinkState::Unlinked);
    assert_eq!(h.market_health(), signed_out_health);
}

#[test]
fn a_superseded_same_account_read_panic_keeps_newer_health() {
    let mut h = world().build();
    h.load(&[]);
    let calls = h.net.count("GET /v2/orders/my");
    let release = h.net.script_held_panic("GET /v2/orders/my");
    let old = h.runtime.dispatch(MarketIntent::RefreshOrders);
    h.net.wait_for("GET /v2/orders/my", calls + 1);
    h.net.script(
        "GET /v2/orders/my",
        ok(&orders_json(&[sell(
            "000000000000000000000007",
            BRATON_ID,
            1,
        )])),
    );
    assert_eq!(h.refresh(), Outcome::Done);
    let health = h.market_health();
    let orders = h.orders();
    release.send(()).unwrap();
    assert_eq!(
        h.probe.finish(old),
        Outcome::Failed(IntentError::WorkerPanicked)
    );
    assert_eq!(h.market_health(), health);
    assert_eq!(h.orders(), orders);
    assert_eq!(orders[0].order_id, "000000000000000000000007");
}

#[test]
fn a_superseded_clear_is_cancelled_while_the_newer_clear_keeps_uncertainty() {
    let mut h = world().build_with_direct_store(true);
    h.load(&[]);
    let (store_entered, release_store) = h.keyring.hold_next_store();
    let (clear_entered, release_clear) = h.keyring.hold_next_clear();
    h.net
        .script("POST /v1/auth/signin", ok_with("{}", "JWT replacement"));
    h.net.script("GET /v2/orders/my", ok(&orders_json(&[])));
    let sign_in = h.runtime.dispatch(sign_in_intent());
    store_entered.recv_timeout(WAIT).expect("store entered");
    let old_clear = h.runtime.dispatch(MarketIntent::SignOut);
    let new_clear = h.runtime.dispatch(MarketIntent::SignOut);
    h.runtime.flush().unwrap();
    release_store.send(()).unwrap();
    clear_entered.recv_timeout(WAIT).expect("new clear entered");
    assert!(
        h.market().clear_failed,
        "the credential may return after restart until clear succeeds"
    );
    release_clear.send(()).unwrap();
    assert_eq!(
        h.probe.finish(old_clear),
        Outcome::Failed(IntentError::Cancelled)
    );
    assert_eq!(h.probe.finish(new_clear), Outcome::Done);
    assert_eq!(
        h.probe.finish(sign_in),
        Outcome::Failed(IntentError::Cancelled)
    );
    assert!(!h.market().clear_failed);
    assert!(h.keyring.token().is_none());
}

#[test]
fn a_manual_pick_stops_following_the_game() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    h.run(MarketIntent::SetPresence {
        status: None,
        auto: true,
    });
    h.run(MarketIntent::SetPresence {
        status: Some(Presence::Invisible),
        auto: false,
    });

    h.observe(Observation::GameProcess { running: true });
    wait_until("the game to be seen", || {
        h.runtime.snapshot().slices.health.game_running
    });

    assert_eq!(h.market().presence.wanted, Some(Presence::Invisible));
    assert!(!h.market().presence.auto);
}

#[test]
fn replacement_invalidates_old_evidence_and_queues_the_new_sync() {
    use runtime::selling::SellingIntent;
    let mut h = world().unlinked().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    h.fake.set_game_read(InventoryRead {
        rows: vec![held(BRATON_PATH, 2, None)],
        ..InventoryRead::default()
    });
    h.observe(Observation::GameProcess { running: true });
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert!(h.runtime.snapshot().slices.selling.inventory_verified);
    h.fake.hold_inventory(true);
    let old = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("old read", || h.fake.inventory_running() == 1);
    h.observe(Observation::GameReplaced);
    h.observe(Observation::InventorySynced);
    wait_until("replacement withdraws old holdings", || {
        !h.runtime.snapshot().slices.selling.inventory_verified
    });
    h.fake.set_game_read(InventoryRead {
        rows: vec![held(BRATON_PATH, 5, None)],
        ..InventoryRead::default()
    });
    h.fake.hold_inventory(false);
    assert_eq!(h.probe.finish(old), Outcome::Failed(IntentError::Cancelled));
    wait_until("queued new read", || {
        h.runtime.snapshot().slices.selling.inventory_verified
    });
    assert_eq!(h.runtime.snapshot().slices.selling.rows[0].item.quantity, 5);
}

#[test]
fn denied_memory_recheck_withdraws_evidence_and_invalidates_the_running_read() {
    use runtime::selling::SellingIntent;
    let mut h = world().unlinked().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    h.fake.hold_inventory(true);
    let read = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("read before denial", || h.fake.inventory_running() == 1);
    h.fake
        .set_memory_access(warframe_acquisition::MemoryAccess::Denied { scope: Some(1) });
    assert_eq!(h.run(AccessIntent::RecheckMemoryAccess), Outcome::Done);
    assert!(!h.runtime.snapshot().slices.selling.inventory_verified);
    h.fake.hold_inventory(false);
    assert_eq!(
        h.probe.finish(read),
        Outcome::Failed(IntentError::Cancelled)
    );
    assert!(!h.runtime.snapshot().slices.selling.inventory_verified);
}

#[test]
fn a_sync_during_a_read_queues_a_new_read_before_publishing_evidence() {
    use runtime::selling::SellingIntent;
    let mut h = world().unlinked().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    h.fake.set_game_read(InventoryRead {
        rows: vec![held(BRATON_PATH, 2, None)],
        ..InventoryRead::default()
    });
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    h.fake.hold_inventory(true);
    let old = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("old inventory read", || h.fake.inventory_running() == 1);
    h.observe(Observation::InventorySynced);
    wait_until("sync withdraws old evidence", || {
        !h.runtime.snapshot().slices.selling.inventory_verified
    });
    h.fake.set_game_read(InventoryRead {
        rows: vec![held(BRATON_PATH, 5, None)],
        ..InventoryRead::default()
    });
    h.fake.hold_inventory(false);
    assert_eq!(h.probe.finish(old), Outcome::Failed(IntentError::Cancelled));
    wait_until("queued new inventory", || {
        h.runtime.snapshot().slices.selling.inventory_verified
    });
    assert_eq!(h.runtime.snapshot().slices.selling.rows[0].item.quantity, 5);
}

#[test]
fn replacement_waits_for_a_registered_link_whose_event_is_queued() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    let (entered, waiting) = mpsc::channel();
    let (release_connect, blocked) = mpsc::channel();
    *lock(&h.presence.connect_gate) = Some((entered, blocked));
    let first = h.runtime.dispatch(MarketIntent::SetPresence {
        status: Some(Presence::Online),
        auto: false,
    });
    waiting.recv_timeout(WAIT).unwrap();

    let gate = Arc::new(AtomicBool::new(false));
    let gate_callback = Arc::clone(&gate);
    let (core_entered, core_waiting) = mpsc::channel();
    let (release_core, core_blocked) = mpsc::channel();
    let core_blocked = Mutex::new(core_blocked);
    let subscription = h.runtime.subscribe(move || {
        if gate_callback.swap(false, Ordering::SeqCst) {
            core_entered.send(()).unwrap();
            lock(&core_blocked).recv_timeout(WAIT).unwrap();
        }
    });
    // Arm before clearing the pending wake so a racing publish cannot consume the trigger.
    gate.store(true, Ordering::SeqCst);
    subscription.changes();
    h.runtime.dispatch(AccessIntent::SetMasteryMarks(false));
    core_waiting.recv_timeout(WAIT).unwrap();
    let replacement = h.runtime.dispatch(MarketIntent::SetPresence {
        status: Some(Presence::Ingame),
        auto: false,
    });
    release_connect.send(()).unwrap();
    wait_until("the first registered link", || {
        lock(&h.presence.links)
            .first()
            .is_some_and(|(link, _)| link.strong_count() >= 2)
    });
    let first_link = h.presence.link(0);
    let (close_entered, close_waiting) = mpsc::channel();
    let (release_close, close_blocked) = mpsc::channel();
    *lock(&first_link.close_gate) = Some((close_entered, close_blocked));
    release_core.send(()).unwrap();
    close_waiting.recv_timeout(WAIT).unwrap();
    assert_eq!(h.run(AccessIntent::SetMasteryMarks(true)), Outcome::Done);
    assert_eq!(
        h.presence.connects(),
        1,
        "replacement must wait until close completes"
    );
    assert!(
        !h.probe
            .outcomes
            .iter()
            .any(|(id, outcome)| *id == replacement && outcome.is_final())
    );
    release_close.send(()).unwrap();
    assert_eq!(h.probe.finish(replacement), Outcome::Done);
    assert_eq!(
        h.probe.finish(first),
        Outcome::Failed(IntentError::Cancelled)
    );
    assert!(first_link.closed.load(Ordering::SeqCst));
}
