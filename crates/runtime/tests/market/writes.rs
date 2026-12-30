use super::*;
use std::time::Duration;

#[test]
fn a_quantity_write_is_refused_for_an_order_that_is_not_an_overshoot() {
    let mut h = world().rows(vec![held(BRATON_PATH, 9, None)]).build();
    h.load(&[sell("000000000000000000000001", BRATON_ID, 5)]);
    assert_eq!(h.orders()[0].status, OrderStatus::Ok);

    let outcome = h.run(MarketIntent::SetOrderQuantity {
        order_id: "000000000000000000000001".into(),
    });

    assert_eq!(outcome, refused(ORDER_NOT_OVERSHOOT));
    assert!(!h.net.wrote(), "an Ok order has no overshoot quantity");
}

#[test]
fn a_quantity_write_derives_the_owned_count_from_the_overshoot() {
    let mut h = overselling();
    write_ok(&h, "PATCH /v2/order/000000000000000000000001");

    let outcome = h.run(MarketIntent::SetOrderQuantity {
        order_id: "000000000000000000000001".into(),
    });

    assert_eq!(outcome, Outcome::Done);
    assert_eq!(
        h.net.bodies("PATCH /v2/order/000000000000000000000001"),
        vec![r#"{"quantity":2}"#.to_owned()],
        "the caller's own desired value never enters this path"
    );
    assert!(
        h.orders().is_empty(),
        "the list is refreshed after the write"
    );
}

#[test]
fn a_quantity_write_is_refused_for_an_id_not_on_the_held_list() {
    let mut h = overselling();

    let outcome = h.run(MarketIntent::SetOrderQuantity {
        order_id: "000000000000000000000002".into(),
    });

    assert_eq!(outcome, refused(ORDER_NOT_HELD));
    assert!(!h.net.wrote());
}

#[test]
fn a_removal_is_refused_for_an_id_not_on_the_held_list() {
    let mut h = overselling();

    let outcome = h.run(MarketIntent::RemoveOrder {
        order_id: "000000000000000000000003".into(),
    });

    assert_eq!(outcome, refused(ORDER_NOT_HELD));
    assert!(!h.net.wrote(), "an id not on the list must be refused");
}

#[test]
fn a_removal_is_authorized_for_an_id_on_the_held_list() {
    let mut h = overselling();
    write_ok(&h, "DELETE /v2/order/000000000000000000000001");

    let outcome = h.run(MarketIntent::RemoveOrder {
        order_id: "000000000000000000000001".into(),
    });

    assert_eq!(outcome, Outcome::Done, "a held id must be authorized");
    assert_eq!(h.net.count("DELETE /v2/order/000000000000000000000001"), 1);
    assert!(h.orders().is_empty());
}

#[test]
fn ownership_dependent_writes_require_full_access() {
    let mut h = world().mode(AccessMode::Overlay).build();
    h.load(&[sell("000000000000000000000001", BRATON_ID, 1)]);
    let denied = Outcome::Failed(IntentError::Denied(NEEDS_FULL_ACCESS));

    assert_eq!(
        h.run(MarketIntent::SetOrderQuantity {
            order_id: "000000000000000000000001".into()
        }),
        denied
    );
    assert_eq!(
        h.run(MarketIntent::UpdateOrder {
            order_id: "000000000000000000000001".into(),
            platinum: 10,
            quantity: 1
        }),
        denied
    );
    assert_eq!(
        h.run(MarketIntent::CreateOrder {
            row_id: BRATON_PATH.into(),
            platinum: 10,
            quantity: 1,
            visible: true
        }),
        denied
    );
    assert!(!h.net.wrote());
}

#[test]
fn saved_holdings_are_not_authority_until_a_successful_live_read() {
    let mut h = world().rows(vec![held(BRATON_PATH, 2, None)]).build();
    let orders = [
        sell("000000000000000000000001", BRATON_ID, 3),
        sell("000000000000000000000002", BRATON_ID, 1),
    ];
    h.script_account(&orders);
    assert_eq!(h.refresh(), Outcome::Done);
    assert!(
        h.orders()
            .iter()
            .all(|row| row.status == OrderStatus::Unverifiable)
    );
    assert!(h.market().listable.is_empty());
    let denied = Outcome::Failed(IntentError::Denied(NEEDS_VERIFIED_INVENTORY));
    assert_eq!(
        h.run(MarketIntent::SetOrderQuantity {
            order_id: "000000000000000000000001".into()
        }),
        denied
    );
    assert_eq!(
        h.run(MarketIntent::UpdateOrder {
            order_id: "000000000000000000000001".into(),
            platinum: 12,
            quantity: 4
        }),
        denied
    );
    assert_eq!(
        h.run(MarketIntent::CreateOrder {
            row_id: BRATON_PATH.into(),
            platinum: 12,
            quantity: 1,
            visible: true
        }),
        denied
    );
    assert!(!h.net.wrote());

    h.net
        .script("DELETE /v2/order/000000000000000000000002", ok("{}"));
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&orders[..1])));
    assert_eq!(
        h.run(MarketIntent::RemoveOrder {
            order_id: "000000000000000000000002".into()
        }),
        Outcome::Done
    );
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert_eq!(h.orders()[0].status, OrderStatus::Overshoot { owned: 2 });
    assert!(h.market().listable.iter().any(|row| row == BRATON_PATH));

    h.fake
        .fail_inventory(Some(BackendError::Refused("fixture failure")));
    assert!(matches!(
        h.run(CollectionIntent::RefreshInventory),
        Outcome::Failed(_)
    ));
    assert_eq!(h.orders()[0].status, OrderStatus::Unverifiable);
    assert!(h.market().listable.is_empty());
    assert_eq!(
        h.run(MarketIntent::SetOrderQuantity {
            order_id: "000000000000000000000001".into()
        }),
        denied
    );
    h.fake.fail_inventory(None);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert_eq!(
        h.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Done
    );
    assert!(h.market().listable.is_empty());
    assert_eq!(h.orders()[0].status, OrderStatus::Unverifiable);
}

#[test]
fn market_withdraws_evidence_on_game_loss_replacement_and_sync() {
    let mut h = world().rows(vec![held(BRATON_PATH, 2, None)]).build();
    h.observe(Observation::GameProcess { running: true });
    wait_until("game observed", || {
        h.runtime.snapshot().slices.health.game_running
    });
    h.load(&[sell("000000000000000000000001", BRATON_ID, 3)]);
    assert_eq!(h.orders()[0].status, OrderStatus::Overshoot { owned: 2 });

    h.observe(Observation::GameProcess { running: false });
    wait_until("game stopped", || {
        !h.runtime.snapshot().slices.selling.inventory_verified
    });
    assert_market_evidence_withdrawn(&mut h);
    h.observe(Observation::GameProcess { running: true });
    wait_until("game restarted", || {
        h.runtime.snapshot().slices.health.game_running
    });
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert_eq!(h.orders()[0].status, OrderStatus::Overshoot { owned: 2 });

    h.observe(Observation::GameReplaced);
    wait_until("game replaced", || {
        !h.runtime.snapshot().slices.selling.inventory_verified
    });
    assert_market_evidence_withdrawn(&mut h);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert_eq!(h.orders()[0].status, OrderStatus::Overshoot { owned: 2 });

    h.fake.hold_inventory(true);
    h.observe(Observation::InventorySynced);
    wait_until("sync read", || h.fake.inventory_running() > 0);
    wait_until("sync evidence withdrawn", || {
        !h.runtime.snapshot().slices.selling.inventory_verified
    });
    assert_market_evidence_withdrawn(&mut h);
    h.fake.hold_inventory(false);
    wait_until("sync read completed", || {
        h.runtime.snapshot().slices.selling.inventory_verified
    });
    assert_eq!(h.orders()[0].status, OrderStatus::Overshoot { owned: 2 });
    assert!(h.market().listable.iter().any(|row| row == BRATON_PATH));

    h.fake
        .set_memory_access(warframe_acquisition::MemoryAccess::Denied { scope: Some(1) });
    assert_eq!(h.run(AccessIntent::RecheckMemoryAccess), Outcome::Done);
    assert_market_evidence_withdrawn(&mut h);
    h.net
        .script("DELETE /v2/order/000000000000000000000001", ok("{}"));
    h.net.script("GET /v2/orders/my", ok(&orders_json(&[])));
    assert_eq!(
        h.run(MarketIntent::RemoveOrder {
            order_id: "000000000000000000000001".into()
        }),
        Outcome::Done
    );
}

#[test]
fn market_keeps_evidence_withdrawn_while_retrying_a_failed_read() {
    let mut h = world().rows(vec![held(BRATON_PATH, 2, None)]).build();
    h.load(&[sell("000000000000000000000001", BRATON_ID, 3)]);
    h.fake
        .fail_inventory(Some(BackendError::Refused("fixture failure")));
    assert!(matches!(
        h.run(CollectionIntent::RefreshInventory),
        Outcome::Failed(_)
    ));
    assert_market_evidence_withdrawn(&mut h);

    h.fake.fail_inventory(None);
    h.fake.hold_inventory(true);
    let read = h.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("held inventory retry", || h.fake.inventory_running() > 0);
    assert_market_evidence_withdrawn(&mut h);
    h.fake.hold_inventory(false);
    assert_eq!(h.probe.finish(read), Outcome::Done);
    assert_eq!(h.orders()[0].status, OrderStatus::Overshoot { owned: 2 });
    assert!(h.market().listable.iter().any(|row| row == BRATON_PATH));
}

#[test]
fn writes_are_refused_without_an_account() {
    let mut h = world().unlinked().build();
    for intent in [
        MarketIntent::RemoveOrder {
            order_id: "000000000000000000000010".into(),
        },
        MarketIntent::SetOrderQuantity {
            order_id: "000000000000000000000010".into(),
        },
        MarketIntent::UpdateOrder {
            order_id: "000000000000000000000010".into(),
            platinum: 1,
            quantity: 1,
        },
        MarketIntent::CreateOrder {
            row_id: BRATON_PATH.into(),
            platinum: 1,
            quantity: 1,
            visible: true,
        },
    ] {
        assert_eq!(h.run(intent), refused(NOT_LINKED));
    }
    assert_eq!(h.net.total(), 0);
}

#[test]
fn rejected_and_rate_limited_writes_keep_the_unchanged_snapshot() {
    for (response, error) in [
        (400, MarketError::Rejected),
        (401, MarketError::Forbidden),
        (403, MarketError::Forbidden),
        (409, MarketError::Rejected),
        (422, MarketError::Rejected),
        (429, MarketError::RateLimited),
    ] {
        let mut h = overselling();
        let before = h.orders();
        let fetched_at = h.market().fetched_at;
        h.net.script(
            "DELETE /v2/order/000000000000000000000001",
            status(response),
        );
        assert_eq!(
            h.run(MarketIntent::RemoveOrder {
                order_id: "000000000000000000000001".into()
            }),
            market_error(error)
        );
        assert_eq!(h.orders(), before);
        assert_eq!(h.market().fetched_at, fetched_at);
        assert_eq!(h.net.count("GET /v2/orders/my"), 1);
    }
}

#[test]
fn a_failed_write_withdraws_orders_until_refresh() {
    let mut h = overselling();
    h.net
        .script("DELETE /v2/order/000000000000000000000001", status(500));

    let outcome = h.run(MarketIntent::RemoveOrder {
        order_id: "000000000000000000000001".into(),
    });

    assert_eq!(outcome, market_error(MarketError::Unreachable));
    assert!(h.orders().is_empty());
    assert_eq!(h.market_health().state, HealthState::Degraded);
    assert!(h.market_health().message.contains("may have reached"));
}

#[test]
fn a_write_whose_refresh_fails_is_still_done() {
    let mut h = overselling();
    h.net
        .script("DELETE /v2/order/000000000000000000000001", ok("{}"));
    h.net
        .script("GET /v2/orders/my", Err(MarketError::Unreachable));

    let outcome = h.run(MarketIntent::RemoveOrder {
        order_id: "000000000000000000000001".into(),
    });

    assert_eq!(outcome, Outcome::Done);
    assert_eq!(h.market_health().state, HealthState::Degraded);
    assert!(h.orders().is_empty());
    assert!(h.market_health().message.contains("succeeded"));
    assert_eq!(
        h.run(MarketIntent::RemoveOrder {
            order_id: "000000000000000000000001".into()
        }),
        refused("Refresh orders before making changes")
    );
    assert_eq!(h.net.count("DELETE /v2/order/000000000000000000000001"), 1);
}

#[test]
fn an_order_with_a_write_in_flight_refuses_another() {
    let mut h = overselling();
    let release = h
        .net
        .script_held("DELETE /v2/order/000000000000000000000001", ok("{}"));
    h.net.script("GET /v2/orders/my", ok(&orders_json(&[])));
    let first = h.runtime.dispatch(MarketIntent::RemoveOrder {
        order_id: "000000000000000000000001".into(),
    });
    h.net
        .wait_for("DELETE /v2/order/000000000000000000000001", 1);

    let second = h.run(MarketIntent::RemoveOrder {
        order_id: "000000000000000000000001".into(),
    });
    release.send(()).unwrap();

    assert_eq!(second, refused(ORDER_BUSY));
    assert_eq!(h.probe.finish(first), Outcome::Done);
    assert_eq!(h.net.count("DELETE /v2/order/000000000000000000000001"), 1);
}

#[test]
fn a_write_supersedes_a_read_that_began_before_it() {
    let mut h = overselling();
    let release = h.net.script_held(
        "GET /v2/orders/my",
        ok(&orders_json(&[sell(
            "000000000000000000000001",
            BRATON_ID,
            5,
        )])),
    );
    let read = h.runtime.dispatch(MarketIntent::RefreshOrders);
    h.net.wait_for("GET /v2/orders/my", 2);
    write_ok(&h, "DELETE /v2/order/000000000000000000000001");

    assert_eq!(
        h.run(MarketIntent::RemoveOrder {
            order_id: "000000000000000000000001".into()
        }),
        Outcome::Done
    );
    release.send(()).unwrap();

    assert_eq!(h.probe.finish(read), Outcome::Done);
    assert!(h.orders().is_empty(), "the stale list must not come back");
}

#[test]
fn a_write_whose_refresh_panics_fences_earlier_reads() {
    let mut h = overselling();
    let release = h.net.script_held(
        "GET /v2/orders/my",
        ok(&orders_json(&[sell(
            "000000000000000000000008",
            BRATON_ID,
            5,
        )])),
    );
    let read = h.runtime.dispatch(MarketIntent::RefreshOrders);
    h.net.wait_for("GET /v2/orders/my", 2);
    h.net
        .script("DELETE /v2/order/000000000000000000000001", ok("{}"));
    h.net.script_panic("GET /v2/orders/my");
    assert_eq!(
        h.run(MarketIntent::RemoveOrder {
            order_id: "000000000000000000000001".into()
        }),
        Outcome::Done
    );
    let failed = h.market_health();
    assert_eq!(failed.state, HealthState::Failed);
    assert!(h.market().orders.is_empty());
    assert_eq!(h.market().fetched_at, None);
    release.send(()).unwrap();
    assert_eq!(h.probe.finish(read), Outcome::Done);
    assert!(h.market().orders.is_empty());
    assert_eq!(h.market().fetched_at, None);
    assert_eq!(h.market_health(), failed);
}

#[test]
fn unconfirmed_store_side_effects_require_explicit_relink() {
    for panics in [false, true] {
        let mut h = world()
            .rows(vec![held(BRATON_PATH, 2, None)])
            .build_with_direct_store(true);
        h.load(&[sell("000000000000000000000001", BRATON_ID, 5)]);
        h.net
            .script("POST /v1/auth/signin", ok_with("{}", "JWT replacement"));
        if panics {
            h.keyring.panic_after_store.store(true, Ordering::SeqCst);
        } else {
            h.keyring.fail_after_store.store(true, Ordering::SeqCst);
        }
        let expected = if panics {
            Outcome::Failed(IntentError::WorkerPanicked)
        } else {
            market_error(MarketError::CredentialUnavailable)
        };
        assert_eq!(h.run(sign_in_intent()), expected);
        h.keyring.panic_after_store.store(false, Ordering::SeqCst);
        h.keyring.fail_after_store.store(false, Ordering::SeqCst);
        assert_eq!(h.market().link, LinkState::NeedsRelink);
        assert!(h.orders().is_empty());
        assert_eq!(
            h.run(MarketIntent::RefreshStatus),
            market_error(MarketError::Unauthorized)
        );
        assert_eq!(h.refresh(), market_error(MarketError::Unauthorized));
        assert_eq!(
            h.run(MarketIntent::RemoveOrder {
                order_id: "000000000000000000000001".into()
            }),
            market_error(MarketError::Unauthorized)
        );
        assert_eq!(h.net.count("DELETE /v2/order/000000000000000000000001"), 0);
        h.net
            .script("POST /v1/auth/signin", ok_with("{}", "JWT confirmed"));
        h.script_account(&[]);
        assert_eq!(h.run(sign_in_intent()), Outcome::Done);
        assert_eq!(h.market().link, LinkState::Linked);
    }
}

#[test]
fn a_sell_resolves_the_collections_row_to_the_listing_it_will_be_published_as() {
    let mut h = holder(vec![held(BRATON_PATH, 3, None)]);
    write_ok(&h, "POST /v2/order");

    assert_eq!(h.run(sell_form(BRATON_PATH)), Outcome::Done);

    let body: serde_json::Value = serde_json::from_str(&h.net.bodies("POST /v2/order")[0]).unwrap();
    assert_eq!(body["itemId"], BRATON_ID);
    assert_eq!(body["type"], "sell");
    assert_eq!(body["visible"], true);
    assert_eq!(body["platinum"], 25);
    assert_eq!(body["quantity"], 2);
    for absent in ["rank", "subtype", "perTrade"] {
        assert!(body.get(absent).is_none(), "{absent} must not be sent");
    }
}

#[test]
fn a_sell_names_one_row_not_the_cards_whole_path() {
    let mut h = holder(vec![held(MOD_PATH, 1, Some(5))]);

    assert_eq!(h.run(sell_form(MOD_PATH)), refused(ITEM_NOT_OWNED));
    assert!(!h.net.wrote());
}

#[test]
fn a_sell_is_refused_for_something_this_device_does_not_hold() {
    let mut h = holder(Vec::new());

    assert_eq!(h.run(sell_form(BRATON_PATH)), refused(ITEM_NOT_OWNED));
    assert!(!h.net.wrote());
}

#[test]
fn a_sell_is_refused_for_a_row_held_at_zero() {
    let mut h = holder(vec![held(BRATON_PATH, 0, None)]);

    assert_eq!(h.run(sell_form(BRATON_PATH)), refused(ITEM_NOT_OWNED));
}

#[test]
fn a_maxed_copy_and_a_relic_refinement_resolve_their_own_context() {
    let relic_row = format!("{RELIC_BASE}Bronze");
    let mut h = holder(vec![held(MOD_PATH, 2, Some(5)), held(&relic_row, 6, None)]);
    write_ok(&h, "POST /v2/order");
    write_ok(&h, "POST /v2/order");

    assert_eq!(h.run(sell_form(&format!("{MOD_PATH}#5"))), Outcome::Done);
    assert_eq!(h.run(sell_form(&relic_row)), Outcome::Done);

    let bodies = h.net.bodies("POST /v2/order");
    let maxed: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    assert_eq!(maxed["itemId"], MOD_ID);
    assert_eq!(maxed["rank"], 5);
    let relic: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    assert_eq!(relic["itemId"], RELIC_ID);
    assert_eq!(relic["subtype"], "intact");
    assert_eq!(relic["perTrade"], 1);
}

#[test]
fn a_sell_is_refused_for_a_copy_held_part_way_up() {
    let mut h = holder(vec![held(MOD_PATH, 1, Some(3))]);

    assert_eq!(
        h.run(sell_form(&format!("{MOD_PATH}#3"))),
        refused(ITEM_NOT_LISTABLE)
    );
    assert!(!h.net.wrote());
}

#[test]
fn a_sell_needs_the_item_table_and_bounded_numbers() {
    let mut h = world().rows(vec![held(BRATON_PATH, 3, None)]).build();
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    // Linked from the store alone: the item table has not been fetched.
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(
        h.run(sell_form(BRATON_PATH)),
        refused(runtime::market::ITEMS_NOT_LOADED)
    );

    h.load(&[]);
    for (platinum, quantity) in [(0, 1), (900_001, 1), (1, 0), (1, 10_000)] {
        let outcome = h.run(MarketIntent::CreateOrder {
            row_id: BRATON_PATH.into(),
            platinum,
            quantity,
            visible: true,
        });
        assert_eq!(outcome, refused(runtime::market::OUT_OF_BOUNDS));
    }
    assert!(!h.net.wrote());
}

#[test]
fn a_sell_cannot_exceed_the_rows_holding() {
    let mut h = holder(vec![held(BRATON_PATH, 2, None)]);
    let requests_before = h.net.total();

    let over = h.run(MarketIntent::CreateOrder {
        row_id: BRATON_PATH.into(),
        platinum: 25,
        quantity: 3,
        visible: true,
    });
    assert_eq!(over, refused(ORDER_EXCEEDS_HOLDING));
    assert_eq!(h.net.total(), requests_before);
    assert!(!h.net.wrote());

    write_ok(&h, "POST /v2/order");
    let exact = h.run(MarketIntent::CreateOrder {
        row_id: BRATON_PATH.into(),
        platinum: 25,
        quantity: 2,
        visible: true,
    });
    assert_eq!(exact, Outcome::Done);
    assert_eq!(h.net.count("POST /v2/order"), 1);
}

#[test]
fn an_edit_is_authorized_up_to_the_holding_of_the_row_the_order_names() {
    let mut h = editing(
        vec![held(BRATON_PATH, 3, None)],
        sell("000000000000000000000001", BRATON_ID, 1),
    );
    write_ok(&h, "PATCH /v2/order/000000000000000000000001");

    assert_eq!(h.run(edit(4)), refused(ORDER_EXCEEDS_HOLDING));
    assert!(!h.net.wrote());
    assert_eq!(
        h.run(edit(3)),
        Outcome::Done,
        "the whole holding may be listed"
    );
    assert_eq!(
        h.net.bodies("PATCH /v2/order/000000000000000000000001"),
        vec![r#"{"platinum":30,"quantity":3}"#.to_owned()]
    );
}

#[test]
fn an_edit_is_refused_for_a_row_held_at_zero() {
    let mut h = editing(
        vec![held(BRATON_PATH, 0, None)],
        sell("000000000000000000000001", BRATON_ID, 1),
    );

    assert_eq!(h.run(edit(1)), refused(ITEM_NOT_OWNED));
    assert!(!h.net.wrote());
}

#[test]
fn an_edit_is_refused_for_an_order_that_names_no_row() {
    let mut h = editing(Vec::new(), sell("000000000000000000000001", SET_ID, 1));

    assert_eq!(h.run(edit(1)), refused(ORDER_NOT_ON_A_ROW));
}

#[test]
fn an_edit_is_refused_for_a_buy_order_or_an_unknown_id() {
    let mut buying = sell("000000000000000000000001", BRATON_ID, 1);
    buying.kind = "buy";
    let mut h = editing(vec![held(BRATON_PATH, 3, None)], buying);

    assert_eq!(h.orders()[0].side, runtime::market::OrderSide::Buy);
    assert_eq!(h.run(edit(1)), refused(ORDER_NOT_A_SELL));
    let unknown = h.run(MarketIntent::UpdateOrder {
        order_id: "000000000000000000000003".into(),
        platinum: 30,
        quantity: 1,
    });
    assert_eq!(unknown, refused(ORDER_NOT_HELD));
    assert!(!h.net.wrote());
}

#[test]
fn a_panicking_order_write_requires_refresh_before_retry() {
    let mut h = overselling();
    h.net
        .script_panic("DELETE /v2/order/000000000000000000000001");
    assert_eq!(
        h.run(MarketIntent::RemoveOrder {
            order_id: "000000000000000000000001".into()
        }),
        Outcome::Failed(IntentError::WorkerPanicked)
    );
    assert_eq!(h.market_health().state, HealthState::Failed);
    assert!(h.orders().is_empty());
    h.load(&[sell("000000000000000000000001", BRATON_ID, 5)]);
    write_ok(&h, "DELETE /v2/order/000000000000000000000001");
    assert_eq!(
        h.run(MarketIntent::RemoveOrder {
            order_id: "000000000000000000000001".into()
        }),
        Outcome::Done
    );
}

#[test]
fn a_stale_panicking_write_cannot_release_a_new_accounts_order_guard() {
    let mut h = overselling();
    let old_release = h
        .net
        .script_held_panic("DELETE /v2/order/000000000000000000000001");
    let old = h.runtime.dispatch(MarketIntent::RemoveOrder {
        order_id: "000000000000000000000001".into(),
    });
    h.net
        .wait_for("DELETE /v2/order/000000000000000000000001", 1);
    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
    h.net
        .script("POST /v1/auth/signin", ok_with("{}", "JWT next-token"));
    h.script_account(&[sell("000000000000000000000001", BRATON_ID, 5)]);
    assert_eq!(h.run(sign_in_intent()), Outcome::Done);

    let new_release = h
        .net
        .script_held("DELETE /v2/order/000000000000000000000001", ok("{}"));
    h.net.script("GET /v2/orders/my", ok(&orders_json(&[])));
    let current = h.runtime.dispatch(MarketIntent::RemoveOrder {
        order_id: "000000000000000000000001".into(),
    });
    h.net
        .wait_for("DELETE /v2/order/000000000000000000000001", 2);
    let current_health = h.market_health();
    old_release.send(()).unwrap();
    assert_eq!(h.probe.finish(old), Outcome::Failed(IntentError::Cancelled));
    assert_eq!(h.market_health(), current_health);
    assert_eq!(
        h.run(MarketIntent::RemoveOrder {
            order_id: "000000000000000000000001".into()
        }),
        refused(ORDER_BUSY)
    );
    new_release.send(()).unwrap();
    assert_eq!(h.probe.finish(current), Outcome::Done);
}

#[test]
fn shutdown_preserves_an_admitted_write_result_without_publishing_its_refresh() {
    for (response, expected) in [
        (ok("{}"), Outcome::Done),
        (status(404), market_error(MarketError::Rejected)),
    ] {
        let mut h = overselling();
        let before = h.market();
        let release = h
            .net
            .script_held("DELETE /v2/order/000000000000000000000001", response);
        let id = h.runtime.dispatch(MarketIntent::RemoveOrder {
            order_id: "000000000000000000000001".into(),
        });
        h.net
            .wait_for("DELETE /v2/order/000000000000000000000001", 1);
        assert!(!h.runtime.shutdown_within(Duration::from_millis(50)));
        release.send(()).unwrap();
        h.runtime.shutdown();
        assert_eq!(h.probe.finish(id), expected);
        assert_eq!(h.market().orders, before.orders);
        assert_eq!(h.net.count("GET /v2/orders/my"), 1);
    }
}

#[test]
fn admitted_write_keeps_its_result_after_signout_and_never_publishes_stale_refresh() {
    for response in [ok("{}"), status(404)] {
        let mut h = overselling();
        let expected = if response.as_ref().unwrap().status == 200 {
            Outcome::Done
        } else {
            market_error(MarketError::Rejected)
        };
        let release = h
            .net
            .script_held("DELETE /v2/order/000000000000000000000001", response);
        let write = h.runtime.dispatch(MarketIntent::RemoveOrder {
            order_id: "000000000000000000000001".into(),
        });
        h.net
            .wait_for("DELETE /v2/order/000000000000000000000001", 1);
        assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
        let health = h.market_health();
        release.send(()).unwrap();
        assert_eq!(h.probe.finish(write), expected);
        assert_eq!(h.market().link, LinkState::Unlinked);
        assert_eq!(h.market_health(), health);
        assert_eq!(h.net.count("GET /v2/orders/my"), 1);
    }
}

#[test]
fn shutdown_preserves_an_admitted_write_after_signout() {
    let mut h = overselling();
    let release = h
        .net
        .script_held("DELETE /v2/order/000000000000000000000001", ok("{}"));
    let write = h.runtime.dispatch(MarketIntent::RemoveOrder {
        order_id: "000000000000000000000001".into(),
    });
    h.net
        .wait_for("DELETE /v2/order/000000000000000000000001", 1);
    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
    let before = h.market();
    assert!(!h.runtime.shutdown_within(Duration::from_millis(30)));
    release.send(()).unwrap();
    h.runtime.shutdown();
    assert_eq!(h.probe.finish(write), Outcome::Done);
    assert_eq!(h.market().orders, before.orders);
    assert_eq!(h.net.count("GET /v2/orders/my"), 1);
}

#[test]
fn stale_panicking_refresh_keeps_the_confirmed_write_result_and_signed_out_health() {
    let mut h = overselling();
    h.net
        .script("DELETE /v2/order/000000000000000000000001", ok("{}"));
    let release = h.net.script_held_panic("GET /v2/orders/my");
    let write = h.runtime.dispatch(MarketIntent::RemoveOrder {
        order_id: "000000000000000000000001".into(),
    });
    h.net.wait_for("GET /v2/orders/my", 2);
    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
    let health = h.market_health();
    release.send(()).unwrap();
    assert_eq!(h.probe.finish(write), Outcome::Done);
    assert_eq!(h.market().link, LinkState::Unlinked);
    assert_eq!(h.market_health(), health);
}

#[test]
fn card_projection_and_add_lot_account_for_hidden_reservations() {
    let mut h = world().rows(vec![held(BRATON_PATH, 5, None)]).build();
    let a = sell("000000000000000000000001", BRATON_ID, 2);
    let mut b = sell("000000000000000000000002", BRATON_ID, 2);
    b.visible = false;
    h.load(&[a, b]);
    assert_eq!(h.orders()[0].owned, Some(5));
    assert!(h.orders()[0].can_add_lot);
    write_ok(&h, "PATCH /v2/order/000000000000000000000001");
    assert_eq!(
        h.run(MarketIntent::AddOrderLot {
            order_id: "000000000000000000000001".into(),
            old_quantity: 2,
            per_trade: 1
        }),
        Outcome::Done
    );
    assert_eq!(
        h.net.bodies("PATCH /v2/order/000000000000000000000001"),
        vec![r#"{"quantity":3}"#]
    );
}

#[test]
fn own_non_sale_order_edits_do_not_invalidate_live_inventory_verification() {
    let mut h = world().rows(vec![held(BRATON_PATH, 3, None)]).build();
    let mut order = sell("000000000000000000000001", BRATON_ID, 1);
    h.load(&[order.clone()]);
    assert_eq!(h.orders()[0].owned, Some(3));
    assert!(h.orders()[0].can_add_lot);

    // Server stamps the patched order newer than the live inventory snapshot.
    order.quantity = 2;
    order.updated = Some("2026-08-01T10:00:00Z");
    h.net
        .script("PATCH /v2/order/000000000000000000000001", ok("{}"));
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[order.clone()])));
    assert_eq!(
        h.run(MarketIntent::AddOrderLot {
            order_id: "000000000000000000000001".into(),
            old_quantity: 1,
            per_trade: 1,
        }),
        Outcome::Done
    );
    assert_eq!(h.orders()[0].owned, Some(3));
    assert!(h.orders()[0].can_add_lot);
    let first_server_timestamp = h.orders()[0].updated_at.unwrap();

    // A second add succeeds immediately without an inventory rescan, up to the held count.
    order.quantity = 3;
    order.updated = Some("2026-08-01T10:00:05Z");
    h.net
        .script("PATCH /v2/order/000000000000000000000001", ok("{}"));
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[order.clone()])));
    assert_eq!(
        h.run(MarketIntent::AddOrderLot {
            order_id: "000000000000000000000001".into(),
            old_quantity: 2,
            per_trade: 1,
        }),
        Outcome::Done
    );
    assert_eq!(h.orders()[0].owned, Some(3));
    assert!(!h.orders()[0].can_add_lot);
    assert_eq!(h.orders()[0].updated_at, Some(first_server_timestamp + 5));

    // An external change (different newer timestamp on refresh) still requires a fresh scan.
    order.quantity = 1;
    order.updated = Some("2026-08-01T10:01:00Z");
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[order])));
    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(h.orders()[0].owned, None);
    assert!(!h.orders()[0].can_add_lot);
}

const LOT: &str = "000000000000000000000001";
const PATCH_LOT: &str = "PATCH /v2/order/000000000000000000000001";
const CLOSE_LOT: &str = "POST /v2/order/000000000000000000000001/close";

fn script_edit(h: &Harness, route: &str, order: &O) {
    h.net.script(route, ok("{}"));
    h.net.script(
        "GET /v2/orders/my",
        ok(&orders_json(std::slice::from_ref(order))),
    );
}

fn edit_price(h: &mut Harness, order: &mut O, platinum: u32, updated: &'static str) {
    let old_platinum = order.platinum;
    order.platinum = platinum;
    order.updated = Some(updated);
    script_edit(h, PATCH_LOT, order);
    assert_eq!(
        h.run(MarketIntent::SetOrderPrice {
            order_id: LOT.into(),
            old_platinum,
            platinum,
        }),
        Outcome::Done
    );
}

fn add_lot(h: &mut Harness, old_quantity: u32) -> Outcome {
    h.run(MarketIntent::AddOrderLot {
        order_id: LOT.into(),
        old_quantity,
        per_trade: 1,
    })
}

#[test]
fn a_price_edit_after_a_sale_does_not_revive_the_old_scan() {
    let mut h = world().rows(vec![held(BRATON_PATH, 3, None)]).build();
    let mut order = sell(LOT, BRATON_ID, 2);
    h.load(&[order.clone()]);

    order.quantity = 1;
    order.updated = Some("2026-08-01T10:00:00Z");
    script_edit(&h, CLOSE_LOT, &order);
    assert_eq!(
        h.run(MarketIntent::CloseOrderLot {
            order_id: LOT.into(),
            old_quantity: 2,
            per_trade: 1,
            confirm_last: false,
        }),
        Outcome::Done
    );
    assert_eq!(h.orders()[0].owned, None);

    edit_price(&mut h, &mut order, 15, "2026-08-01T10:00:05Z");
    assert_eq!(h.orders()[0].owned, None);
    assert!(!h.orders()[0].can_add_lot);
    assert!(matches!(add_lot(&mut h, 1), Outcome::Failed(_)));
}

#[test]
fn a_price_edit_after_an_outside_change_does_not_revive_the_old_scan() {
    let mut h = world().rows(vec![held(BRATON_PATH, 3, None)]).build();
    let mut order = sell(LOT, BRATON_ID, 1);
    h.load(&[order.clone()]);
    order.updated = Some("2026-08-01T10:00:00Z");
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[order.clone()])));
    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(h.orders()[0].owned, None);

    edit_price(&mut h, &mut order, 15, "2026-08-01T10:00:05Z");
    assert_eq!(h.orders()[0].owned, None);
    assert!(!h.orders()[0].can_add_lot);
}

#[test]
fn a_new_listing_can_grow_without_another_scan() {
    let mut h = world().rows(vec![held(BRATON_PATH, 3, None)]).build();
    h.load(&[]);
    let mut order = sell(LOT, BRATON_ID, 1);
    order.updated = Some("2026-08-01T10:00:00Z");
    script_edit(&h, "POST /v2/order", &order);
    assert_eq!(
        h.run(MarketIntent::CreateOrder {
            row_id: BRATON_PATH.into(),
            platinum: 12,
            quantity: 1,
            visible: true,
        }),
        Outcome::Done
    );
    assert_eq!(h.orders()[0].owned, Some(3));
    assert!(h.orders()[0].can_add_lot);

    order.quantity = 2;
    order.updated = Some("2026-08-01T10:00:05Z");
    script_edit(&h, PATCH_LOT, &order);
    assert_eq!(add_lot(&mut h, 1), Outcome::Done);
}

#[test]
fn closing_final_or_partial_lots_does_not_start_an_inventory_read() {
    for quantity in [1, 2] {
        let mut h = world().rows(vec![held(BRATON_PATH, 3, None)]).build();
        let mut order = sell(LOT, BRATON_ID, quantity);
        h.load(&[order.clone()]);
        assert_eq!(
            h.run(runtime::selling::SellingIntent::EnsureListings),
            Outcome::Done
        );
        let before = h.runtime.snapshot().slices.selling.rows.clone();
        assert!(!before.is_empty());
        h.observe(Observation::GameProcess { running: true });
        wait_until("game running", || {
            h.runtime.snapshot().slices.health.game_running
        });
        h.fake.set_game_read(InventoryRead {
            rows: vec![held(BRATON_PATH, 2, None)],
            meta: Some(snapshot(SNAPSHOT_TIME + 2 * 86_400)),
            ..InventoryRead::default()
        });

        order.quantity -= 1;
        order.updated = Some("2026-08-01T10:00:00Z");
        let remaining = if quantity == 1 { vec![] } else { vec![order] };
        h.net.script(CLOSE_LOT, ok("{}"));
        h.net
            .script("GET /v2/orders/my", ok(&orders_json(&remaining)));
        assert_eq!(
            h.run(MarketIntent::CloseOrderLot {
                order_id: LOT.into(),
                old_quantity: quantity,
                per_trade: 1,
                confirm_last: quantity == 1,
            }),
            Outcome::Done
        );
        assert_eq!(h.orders().len(), remaining.len());
        let snapshot = h.runtime.snapshot();
        assert!(!snapshot.slices.selling.inventory_verified);
        assert_eq!(
            snapshot.slices.selling.inventory_saved_at,
            Some(SNAPSHOT_TIME as u64)
        );
        assert_eq!(snapshot.slices.selling.rows, before);
        if quantity == 2 {
            assert_eq!(h.orders()[0].owned, None);
            assert!(!h.orders()[0].can_add_lot);
        }

        // The core handles this request after the close completion. A scheduled automatic read
        // would already be Running, even while its settle delay is pending, and refuse this one.
        assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
        if quantity == 2 {
            assert_eq!(h.orders()[0].owned, Some(2));
            assert!(h.orders()[0].can_add_lot);
        }
    }
}

#[test]
fn final_lot_requires_confirmation_and_uncertain_sale_cannot_repeat() {
    let mut h = overselling();
    let intent = |confirm_last| MarketIntent::CloseOrderLot {
        order_id: "000000000000000000000001".into(),
        old_quantity: 5,
        per_trade: 5,
        confirm_last,
    };
    // The loaded order has a one-unit lot; mismatched terms are refused.
    assert_eq!(
        h.run(intent(true)),
        refused("Order terms changed or final lot requires confirmation")
    );
    let mut single = sell("000000000000000000000001", BRATON_ID, 1);
    single.per_trade = 1;
    h.load(&[single]);
    let close = |confirm_last| MarketIntent::CloseOrderLot {
        order_id: "000000000000000000000001".into(),
        old_quantity: 1,
        per_trade: 1,
        confirm_last,
    };
    assert_eq!(
        h.run(close(false)),
        refused("Order terms changed or final lot requires confirmation")
    );
    h.net.script(
        "POST /v2/order/000000000000000000000001/close",
        Err(MarketError::Unreachable),
    );
    assert_eq!(h.run(close(true)), market_error(MarketError::Unreachable));
    assert!(h.orders().is_empty());
    assert_eq!(
        h.run(close(true)),
        refused("Refresh orders before making changes")
    );
    assert_eq!(
        h.net
            .bodies("POST /v2/order/000000000000000000000001/close"),
        vec![r#"{"quantity":1}"#]
    );
}

#[test]
fn visibility_patch_changes_only_visibility() {
    let mut h = overselling();
    write_ok(&h, "PATCH /v2/order/000000000000000000000001");
    assert_eq!(
        h.run(MarketIntent::SetOrderVisibility {
            order_id: "000000000000000000000001".into(),
            old_visible: true
        }),
        Outcome::Done
    );
    assert_eq!(
        h.net.bodies("PATCH /v2/order/000000000000000000000001"),
        vec![r#"{"visible":false}"#]
    );
}

#[test]
fn unknown_inventory_does_not_project_zero_or_offer_an_add() {
    let mut h = world().build();
    let mut order = sell("000000000000000000000001", BRATON_ID, 1);
    order.updated = None;
    h.load(&[order]);
    assert_eq!(h.orders()[0].owned, None);
    assert!(!h.orders()[0].can_add_lot);
}

#[test]
fn sale_remains_locked_while_post_write_refresh_is_pending() {
    let mut h = overselling();
    h.net
        .script("POST /v2/order/000000000000000000000001/close", ok("{}"));
    let release = h
        .net
        .script_held("GET /v2/orders/my", ok(&orders_json(&[])));
    let close = || MarketIntent::CloseOrderLot {
        order_id: "000000000000000000000001".into(),
        old_quantity: 5,
        per_trade: 1,
        confirm_last: false,
    };
    let first = h.runtime.dispatch(close());
    h.net.wait_for("GET /v2/orders/my", 2);
    assert_eq!(h.run(close()), refused(ORDER_BUSY));
    release.send(()).unwrap();
    assert_eq!(h.probe.finish(first), Outcome::Done);
    assert_eq!(
        h.net.count("POST /v2/order/000000000000000000000001/close"),
        1
    );
}

#[test]
fn edit_increase_respects_hidden_reservations_but_price_only_is_allowed() {
    let mut h = world().rows(vec![held(BRATON_PATH, 5, None)]).build();
    let first = sell("000000000000000000000001", BRATON_ID, 2);
    let mut hidden = sell("000000000000000000000002", BRATON_ID, 3);
    hidden.visible = false;
    h.load(&[first, hidden]);
    assert_eq!(
        h.run(MarketIntent::UpdateOrder {
            order_id: "000000000000000000000001".into(),
            platinum: 10,
            quantity: 3
        }),
        refused("Not enough verified unreserved inventory")
    );
    write_ok(&h, "PATCH /v2/order/000000000000000000000001");
    assert_eq!(
        h.run(MarketIntent::UpdateOrder {
            order_id: "000000000000000000000001".into(),
            platinum: 10,
            quantity: 2
        }),
        Outcome::Done
    );
}

#[test]
fn zero_lot_is_visible_but_cannot_be_closed_or_increased() {
    let mut h = world().rows(vec![held(BRATON_PATH, 5, None)]).build();
    let mut order = sell("000000000000000000000001", BRATON_ID, 2);
    order.per_trade = 0;
    h.load(&[order]);
    assert_eq!(h.orders()[0].per_trade, 0);
    assert!(!h.orders()[0].can_add_lot);
    assert_eq!(
        h.run(MarketIntent::AddOrderLot {
            order_id: "000000000000000000000001".into(),
            old_quantity: 2,
            per_trade: 0
        }),
        refused("Order terms changed; refresh the order")
    );
    assert_eq!(
        h.run(MarketIntent::MatchOrderPrice {
            order_id: "000000000000000000000001".into(),
            old_platinum: 12,
            old_quantity: 2,
            old_visible: true,
            side: runtime::market::OrderSide::Sell,
            per_trade: 0,
            target_platinum: 7,
            benchmark_id: "other".into(),
            book_key: runtime::mastery_prices::BookKey {
                item_id: BRATON_ID.into(),
                rank: None,
                subtype: None,
                per_trade: None
            }
        }),
        refused("Order terms changed; compare again")
    );
    assert_eq!(
        h.run(MarketIntent::CloseOrderLot {
            order_id: "000000000000000000000001".into(),
            old_quantity: 2,
            per_trade: 0,
            confirm_last: false
        }),
        refused("Order terms changed or final lot requires confirmation")
    );
    assert!(!h.net.wrote());
}

#[test]
fn manual_price_edit_checks_the_current_order_and_patches_only_the_price() {
    for kind in ["sell", "buy"] {
        let mut h = world().mode(AccessMode::Companion).build();
        let mut order = sell("000000000000000000000001", BRATON_ID, 3);
        order.kind = kind;
        order.visible = false;
        h.load(&[order.clone()]);
        let make = |id: &str, old_platinum, platinum| MarketIntent::SetOrderPrice {
            order_id: id.into(),
            old_platinum,
            platinum,
        };
        assert_eq!(
            h.run(make("000000000000000000000002", 12, 9)),
            refused("Order no longer available")
        );
        assert_eq!(
            h.run(make("000000000000000000000001", 11, 9)),
            refused("Order price changed; review the current price")
        );
        assert_eq!(
            h.run(make("000000000000000000000001", 12, 0)),
            refused(runtime::market::OUT_OF_BOUNDS)
        );
        assert_eq!(
            h.run(make("000000000000000000000001", 12, 12)),
            refused("Order price is unchanged")
        );
        assert!(!h.net.wrote());

        order.platinum = 9;
        let route = "PATCH /v2/order/000000000000000000000001";
        h.net.script(route, ok("{}"));
        h.net
            .script("GET /v2/orders/my", ok(&orders_json(&[order])));
        assert_eq!(
            h.run(make("000000000000000000000001", 12, 9)),
            Outcome::Done
        );
        assert_eq!(h.net.bodies(route), vec![r#"{"platinum":9}"#]);
        let row = &h.orders()[0];
        assert_eq!(row.platinum, 9);
        assert_eq!(row.quantity, 3);
        assert!(!row.visible);
    }
}

#[test]
fn verified_managed_profile_can_sell_without_manual_association() {
    let mut unranked = held(MOD_PATH, 1, None);
    unranked.equipped = Some(0);
    let mut maxed = held(MOD_PATH, 1, Some(5));
    maxed.equipped = Some(1);
    let mut h = world().managed().rows(vec![unranked, maxed]).build();
    let mut other_order = sell("000000000000000000000002", MOD_ID, 1);
    other_order.rank = Some(5);
    other_order.updated = Some("2026-08-01T10:00:00Z");
    h.load(&[other_order]);
    assert_eq!(
        h.runtime.snapshot().slices.data.profile.mode,
        runtime::data::ProfileMode::Live
    );
    write_ok(&h, "POST /v2/order");
    assert_eq!(
        h.run(MarketIntent::CreateOrder {
            row_id: MOD_PATH.into(),
            platinum: 25,
            quantity: 1,
            visible: true
        }),
        Outcome::Done
    );
    let body: serde_json::Value = serde_json::from_str(&h.net.bodies("POST /v2/order")[0]).unwrap();
    assert_eq!(body["rank"], 0);
    assert_eq!(body["quantity"], 1);
}

#[test]
fn managed_live_profile_pairs_automatically_once_per_identity_change() {
    let mut h = world()
        .managed()
        .unlinked()
        .rows(vec![held(BRATON_PATH, 3, None)])
        .build();
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    for (number, identity) in [(1, "first"), (2, "first"), (3, "second")] {
        h.net.script(
            "POST /v1/auth/signin",
            ok_with(
                &format!(r#"{{"payload":{{"user":{{"id":"{identity}"}}}}}}"#),
                "JWT linked",
            ),
        );
        h.script_account(&[]);
        assert_eq!(h.run(sign_in_intent()), Outcome::Done);
        assert_eq!(h.pair_calls.load(Ordering::SeqCst), number);
        h.script_account(&[]);
        assert_eq!(h.run(MarketIntent::RefreshOrders), Outcome::Done);
        assert_eq!(h.pair_calls.load(Ordering::SeqCst), number);
    }
    h.current_profile.store(2, Ordering::SeqCst);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert_eq!(h.runtime.snapshot().slices.data.profile.id, Some(2));
    assert_eq!(h.pair_calls.load(Ordering::SeqCst), 4);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert_eq!(h.pair_calls.load(Ordering::SeqCst), 5);
    h.current_profile.store(1, Ordering::SeqCst);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert_eq!(h.pair_calls.load(Ordering::SeqCst), 6);
}

#[test]
fn restored_credential_recovers_identity_once_before_order_refresh() {
    let mut h = world()
        .managed()
        .recover_identity()
        .rows(vec![held(BRATON_PATH, 3, None)])
        .build();
    h.net.script(
        "GET /v2/me",
        ok_with(r#"{"data":{"id":"restored"}}"#, "JWT renewed"),
    );
    h.load(&[]);
    assert_eq!(h.net.count("GET /v2/me"), 1);
    assert_eq!(h.pair_calls.load(Ordering::SeqCst), 1);
    h.script_account(&[]);
    assert_eq!(h.run(MarketIntent::RefreshOrders), Outcome::Done);
    assert_eq!(h.net.count("GET /v2/me"), 1);
    assert_eq!(h.pair_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn restored_identity_refusal_falls_back_to_orders_and_transient_failures_retry() {
    let mut h = world().managed().recover_identity().build();
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    h.net.script("GET /v2/me", status(401));
    h.script_account(&[]);
    assert_eq!(h.run(MarketIntent::RefreshOrders), Outcome::Done);
    assert_eq!(h.net.count("GET /v2/orders/my"), 1);
    assert_eq!(h.market().link, LinkState::Linked);

    let mut h = world().managed().recover_identity().build();
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    h.net.script("GET /v2/me", Err(MarketError::Unreachable));
    h.net.script("GET /v2/items", Err(MarketError::Unreachable));
    assert!(matches!(
        h.run(MarketIntent::RefreshOrders),
        Outcome::Failed(_)
    ));
    h.net.script(
        "GET /v2/me",
        ok_with(r#"{"data":{"id":"retry"}}"#, "JWT renewed"),
    );
    h.script_account(&[]);
    assert_eq!(h.run(MarketIntent::RefreshOrders), Outcome::Done);
    assert_eq!(h.net.count("GET /v2/me"), 2);
    assert_eq!(h.pair_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn displayed_account_action_is_cancelled_after_profile_switch() {
    let mut h = world()
        .managed()
        .rows(vec![held(BRATON_PATH, 3, None)])
        .build();
    h.load(&[]);
    let stale = sell_form(BRATON_PATH).for_displayed_account(&h.runtime.snapshot().slices);
    h.current_profile.store(2, Ordering::SeqCst);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert_eq!(h.run(stale), Outcome::Failed(IntentError::Cancelled));
    assert_eq!(h.net.count("POST /v2/order"), 0);
    write_ok(&h, "POST /v2/order");
    let current = sell_form(BRATON_PATH).for_displayed_account(&h.runtime.snapshot().slices);
    assert_eq!(h.run(current), Outcome::Done);
    assert_eq!(h.net.count("POST /v2/order"), 1);
}

#[test]
fn profile_switch_cancels_inventory_write_before_network_admission() {
    let mut h = world()
        .managed()
        .rows(vec![held(BRATON_PATH, 3, None)])
        .build();
    h.load(&[]);
    let (entered, waiting) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    *lock(&h.net.admission_gate) = Some((entered, blocked));
    let write = h.runtime.dispatch(sell_form(BRATON_PATH));
    waiting.recv_timeout(WAIT).unwrap();
    h.current_profile.store(2, Ordering::SeqCst);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    release.send(()).unwrap();
    assert!(matches!(h.probe.finish(write), Outcome::Failed(_)));
    assert_eq!(h.net.count("POST /v2/order"), 0);
}

#[test]
fn rank_zero_repair_uses_only_rank_zero_stock() {
    let mut order = sell("000000000000000000000001", MOD_ID, 4);
    order.rank = Some(0);
    let mut h = world()
        .rows(vec![held(MOD_PATH, 1, None), held(MOD_PATH, 2, Some(3))])
        .build();
    h.load(&[order]);
    assert_eq!(h.orders()[0].status, OrderStatus::Overshoot { owned: 1 });
    write_ok(&h, "PATCH /v2/order/000000000000000000000001");
    assert_eq!(
        h.run(MarketIntent::SetOrderQuantity {
            order_id: "000000000000000000000001".into()
        }),
        Outcome::Done
    );
    assert_eq!(
        h.net.bodies("PATCH /v2/order/000000000000000000000001"),
        vec![r#"{"quantity":1}"#.to_owned()]
    );
}

const LOT_TWO: &str = "000000000000000000000002";
const CLOSE_TWO: &str = "POST /v2/order/000000000000000000000002/close";

fn batch_lot(
    rows: &[runtime::market::OrderRow],
    id: &str,
    old: u32,
    quantity: u32,
    per_trade: u32,
    confirm: bool,
) -> runtime::market::OrderClose {
    runtime::market::OrderClose {
        order_id: id.into(),
        terms: rows
            .iter()
            .find(|row| row.order_id == id)
            .map(|row| row.sale_terms())
            .unwrap_or_default(),
        old_quantity: old,
        per_trade,
        quantity,
        confirm_last: confirm,
    }
}

#[test]
fn batch_closes_aggregate_lots_and_reconcile_once_with_rotated_token() {
    let mut h = world().build();
    let first = sell(LOT, BRATON_ID, 4);
    let mut second = sell(LOT_TWO, RELIC_ID, 6);
    second.per_trade = 2;
    h.load(&[first.clone(), second.clone()]);
    let sale_rows = h.orders();
    h.net.script(
        "GET /v2/orders/my",
        ok_with(&orders_json(&[first, second]), "JWT preflight-token"),
    );
    h.net.script(CLOSE_LOT, ok_with("{}", "JWT next-token"));
    h.net.script(CLOSE_TWO, ok("{}"));
    let mut remaining = sell(LOT, BRATON_ID, 2);
    remaining.updated = Some("2026-08-01T10:00:00Z");
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[remaining])));
    assert_eq!(
        h.run(MarketIntent::CloseOrderLots {
            lots: vec![
                batch_lot(&sale_rows, LOT, 4, 2, 1, false),
                batch_lot(&sale_rows, LOT_TWO, 6, 6, 2, true),
            ]
        }),
        Outcome::Done
    );
    assert_eq!(h.net.bodies(CLOSE_LOT), vec![r#"{"quantity":2}"#]);
    assert_eq!(h.net.bodies(CLOSE_TWO), vec![r#"{"quantity":6}"#]);
    assert_eq!(
        h.net.tokens(CLOSE_LOT),
        vec![Some("preflight-token".into())]
    );
    assert_eq!(h.net.tokens(CLOSE_TWO), vec![Some("next-token".into())]);
    assert_eq!(h.net.count("GET /v2/orders/my"), 3);
    assert_eq!(h.orders().len(), 1);
    assert_eq!(h.orders()[0].quantity, 2);
}

#[test]
fn invalid_batches_never_write() {
    let mut h = world().build();
    let first = sell(LOT, BRATON_ID, 4);
    let mut second = sell(LOT_TWO, RELIC_ID, 6);
    second.per_trade = 2;
    h.load(&[first, second]);
    let sale_rows = h.orders();
    for lots in [
        vec![],
        vec![
            batch_lot(&sale_rows, LOT, 4, 1, 1, false),
            batch_lot(&sale_rows, LOT, 4, 1, 1, false),
        ],
        vec![batch_lot(&sale_rows, LOT, 3, 1, 1, false)],
        vec![batch_lot(&sale_rows, LOT, 4, 4, 1, false)],
        vec![batch_lot(&sale_rows, LOT, 4, 0, 1, false)],
        vec![batch_lot(&sale_rows, LOT_TWO, 6, 3, 2, false)],
        vec![
            batch_lot(&sale_rows, LOT, 4, 1, 1, false),
            batch_lot(&sale_rows, LOT_TWO, 6, 8, 2, true),
        ],
    ] {
        assert!(matches!(
            h.run(MarketIntent::CloseOrderLots { lots }),
            Outcome::Failed(_)
        ));
    }
    assert_eq!(h.net.count(CLOSE_LOT), 0);
    assert_eq!(h.net.count(CLOSE_TWO), 0);
    assert_eq!(h.net.count("GET /v2/orders/my"), 1);
}

#[test]
fn batch_rejection_preserves_orders_but_partial_failure_requires_refresh() {
    for partial in [false, true] {
        let mut h = world().build();
        h.load(&[sell(LOT, BRATON_ID, 2), sell(LOT_TWO, BRATON_ID, 2)]);
        let before = h.orders();
        let sale_rows = before.clone();
        h.net.script(
            "GET /v2/orders/my",
            ok(&orders_json(&[
                sell(LOT, BRATON_ID, 2),
                sell(LOT_TWO, BRATON_ID, 2),
            ])),
        );
        h.net
            .script(CLOSE_LOT, if partial { ok("{}") } else { status(400) });
        if partial {
            h.net.script(CLOSE_TWO, status(400));
        }
        let intent = || MarketIntent::CloseOrderLots {
            lots: vec![
                batch_lot(&sale_rows, LOT, 2, 1, 1, false),
                batch_lot(&sale_rows, LOT_TWO, 2, 1, 1, false),
            ],
        };
        assert_eq!(
            h.run(intent()),
            market_error(if partial {
                MarketError::Unreachable
            } else {
                MarketError::Rejected
            })
        );
        assert_eq!(h.net.count(CLOSE_LOT), 1);
        assert_eq!(h.net.count(CLOSE_TWO), usize::from(partial));
        assert_eq!(h.net.count("GET /v2/orders/my"), 2);
        if partial {
            assert!(h.orders().is_empty());
            assert!(h.market_health().message.contains("Refresh orders"));
            assert_eq!(
                h.run(intent()),
                refused("Refresh orders before making changes")
            );
        } else {
            assert_eq!(h.orders(), before);
        }
    }
}

#[test]
fn malformed_later_order_id_is_rejected_before_the_first_post() {
    let mut h = world().build();
    h.load(&[sell(LOT, BRATON_ID, 2), sell("not-hex", BRATON_ID, 2)]);
    let sale_rows = h.orders();
    assert!(matches!(
        h.run(MarketIntent::CloseOrderLots {
            lots: vec![
                batch_lot(&sale_rows, LOT, 2, 1, 1, false),
                batch_lot(&sale_rows, "not-hex", 2, 1, 1, false),
            ]
        }),
        Outcome::Failed(_)
    ));
    assert_eq!(h.net.count(CLOSE_LOT), 0);
}

#[test]
fn rejected_batch_keeps_stock_coverage_from_a_previous_edit() {
    let mut h = world().rows(vec![held(BRATON_PATH, 3, None)]).build();
    let mut order = sell(LOT, BRATON_ID, 2);
    h.load(&[order.clone()]);
    edit_price(&mut h, &mut order, 15, "2026-08-01T10:00:00Z");
    let sale_rows = h.orders();
    assert_eq!(h.orders()[0].owned, Some(3));
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[order])));
    h.net.script(CLOSE_LOT, status(400));
    assert_eq!(
        h.run(MarketIntent::CloseOrderLots {
            lots: vec![batch_lot(&sale_rows, LOT, 2, 1, 1, false)]
        }),
        market_error(MarketError::Rejected)
    );
    assert_eq!(h.orders()[0].owned, Some(3));
    assert!(h.orders()[0].can_add_lot);
}

#[test]
fn batch_preflight_rejects_changed_quantity_without_a_write() {
    let mut h = world().build();
    h.load(&[sell(LOT, BRATON_ID, 2)]);
    let sale_rows = h.orders();
    h.net.script(
        "GET /v2/orders/my",
        ok(&orders_json(&[sell(LOT, BRATON_ID, 3)])),
    );
    assert_eq!(
        h.run(MarketIntent::CloseOrderLots {
            lots: vec![batch_lot(&sale_rows, LOT, 2, 1, 1, false)]
        }),
        market_error(MarketError::Rejected)
    );
    assert_eq!(h.net.count(CLOSE_LOT), 0);
    assert!(h.orders().is_empty());
    assert!(h.market_health().message.contains("Refresh orders"));
}

#[test]
fn shutdown_after_a_partial_batch_keeps_uncertain_outcome() {
    let mut h = world().build();
    let orders = [sell(LOT, BRATON_ID, 2), sell(LOT_TWO, BRATON_ID, 2)];
    h.load(&orders);
    let sale_rows = h.orders();
    h.net.script("GET /v2/orders/my", ok(&orders_json(&orders)));
    h.net.script(CLOSE_LOT, ok("{}"));
    let release = h.net.script_held(CLOSE_TWO, status(400));
    let id = h.runtime.dispatch(MarketIntent::CloseOrderLots {
        lots: vec![
            batch_lot(&sale_rows, LOT, 2, 1, 1, false),
            batch_lot(&sale_rows, LOT_TWO, 2, 1, 1, false),
        ],
    });
    h.net.wait_for(CLOSE_TWO, 1);
    assert!(!h.runtime.shutdown_within(Duration::from_millis(50)));
    release.send(()).unwrap();
    h.runtime.shutdown();
    assert_eq!(h.probe.finish(id), market_error(MarketError::Unreachable));
}

#[test]
fn queued_sale_rejects_price_changed_after_snapshot_without_preflight() {
    let mut h = world().build();
    let mut order = sell(LOT, BRATON_ID, 2);
    h.load(&[order.clone()]);
    let queued = batch_lot(&h.orders(), LOT, 2, 1, 1, false);
    order.platinum = 29;
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[order])));
    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(
        h.run(MarketIntent::CloseOrderLots { lots: vec![queued] }),
        refused("Order terms changed or final lot requires confirmation")
    );
    assert_eq!(h.net.count("GET /v2/orders/my"), 2);
    assert_eq!(h.net.count(CLOSE_LOT), 0);
}

#[test]
fn batch_preflight_rejects_changed_charge_or_stars_without_timestamp_change() {
    for (field, timestamp) in [
        (0, None),
        (1, None),
        (2, None),
        (0, Some(ORDER_TIME)),
        (1, Some(ORDER_TIME)),
        (2, Some(ORDER_TIME)),
    ] {
        let mut h = world().build();
        let mut order = sell(LOT, BRATON_ID, 2);
        order.updated = timestamp;
        order.charges = Some(1);
        order.amber_stars = Some(1);
        order.cyan_stars = Some(1);
        h.load(&[order.clone()]);
        let row = &h.orders()[0];
        assert_eq!(
            (row.charges, row.amber_stars, row.cyan_stars),
            (Some(1), Some(1), Some(1))
        );
        assert!(!row.comparison_supported);
        let queued = batch_lot(&h.orders(), LOT, 2, 1, 1, false);
        match field {
            0 => order.charges = Some(2),
            1 => order.amber_stars = Some(2),
            _ => order.cyan_stars = Some(2),
        }
        h.net
            .script("GET /v2/orders/my", ok(&orders_json(&[order])));
        assert_eq!(
            h.run(MarketIntent::CloseOrderLots { lots: vec![queued] }),
            market_error(MarketError::Rejected)
        );
        assert!(h.orders().is_empty());
        assert_eq!(h.net.count(CLOSE_LOT), 0);
    }
}

#[test]
fn duplicate_owned_sell_is_refused_before_post() {
    let mut h = editing(
        vec![held(BRATON_PATH, 4, None)],
        sell("000000000000000000000001", BRATON_ID, 1),
    );
    let before = h.orders();
    assert_eq!(
        h.run(MarketIntent::CreateOrder {
            row_id: BRATON_PATH.into(),
            platinum: 12,
            quantity: 1,
            visible: false
        }),
        refused(runtime::market::DUPLICATE_ORDER)
    );
    assert_eq!(h.net.count("POST /v2/order"), 0);
    assert_eq!(h.market().link, LinkState::Linked);
    assert_eq!(h.orders(), before);
}
