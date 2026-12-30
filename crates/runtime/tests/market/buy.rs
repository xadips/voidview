//! Buy orders: a linked account is the only requirement, and the item table vets the identity.
use super::*;
use runtime::market::{
    BAD_ITEM, BAD_RANK, BAD_SUBTYPE, BAD_TRADE_SIZE, BuyOrderRequest, ITEMS_NOT_LOADED,
    ManualOrderRequest, OUT_OF_BOUNDS,
};

fn buy(item_id: &str) -> MarketIntent {
    MarketIntent::CreateBuyOrder(BuyOrderRequest {
        item_id: item_id.into(),
        rank: None,
        subtype: None,
        per_trade: None,
        platinum: 12,
        quantity: 3,
        visible: false,
    })
}

fn body(h: &Harness) -> serde_json::Value {
    let bodies = h.net.bodies("POST /v2/order");
    assert_eq!(bodies.len(), 1, "exactly one write");
    serde_json::from_str(&bodies[0]).unwrap()
}

#[test]
fn a_buy_posts_a_hidden_plain_order_without_any_holding_or_full_access() {
    // Overlay access and no collection rows: ownership is irrelevant to a buy.
    let mut h = world().mode(AccessMode::Overlay).build();
    h.load(&[]);
    write_ok(&h, "POST /v2/order");

    assert_eq!(h.run(buy(BRATON_ID)), Outcome::Done);

    let body = body(&h);
    assert_eq!(body["itemId"], BRATON_ID);
    assert_eq!(body["type"], "buy");
    assert_eq!(body["platinum"], 12);
    assert_eq!(body["quantity"], 3);
    assert_eq!(body["visible"], false);
    for absent in ["rank", "subtype", "perTrade"] {
        assert!(body.get(absent).is_none(), "{absent} must not be sent");
    }
    assert_eq!(
        h.net.count("GET /v2/orders/my"),
        2,
        "orders refresh after the write"
    );
}

#[test]
fn a_buy_carries_exactly_the_contextual_fields_of_its_item() {
    let mut h = holder(Vec::new());
    write_ok(&h, "POST /v2/order");
    write_ok(&h, "POST /v2/order");

    assert_eq!(
        h.run(MarketIntent::CreateBuyOrder(BuyOrderRequest {
            item_id: MOD_ID.into(),
            rank: Some(5),
            subtype: None,
            per_trade: None,
            platinum: 40,
            quantity: 1,
            visible: true,
        })),
        Outcome::Done
    );
    assert_eq!(
        h.run(MarketIntent::CreateBuyOrder(BuyOrderRequest {
            item_id: RELIC_ID.into(),
            rank: None,
            subtype: Some("radiant".into()),
            per_trade: Some(1),
            platinum: 5,
            quantity: 2,
            visible: true,
        })),
        Outcome::Done
    );

    let bodies = h.net.bodies("POST /v2/order");
    let ranked: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    assert_eq!(ranked["type"], "buy");
    assert_eq!(ranked["rank"], 5);
    let relic: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    assert_eq!(relic["type"], "buy");
    assert_eq!(relic["subtype"], "radiant");
    assert_eq!(relic["perTrade"], 1);
}

#[test]
fn a_buy_is_refused_without_an_account_and_sends_nothing() {
    let mut h = world().unlinked().build();
    assert_eq!(h.run(buy(BRATON_ID)), refused(NOT_LINKED));
    assert_eq!(h.net.total(), 0);
}

#[test]
fn a_buy_is_refused_before_the_item_table_loads() {
    let mut h = world().build();
    // Linked from the store alone: the table has not been fetched.
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(h.run(buy(BRATON_ID)), refused(ITEMS_NOT_LOADED));
    assert!(!h.net.wrote());
}

#[test]
fn a_buy_outside_the_bounds_is_refused_without_a_write() {
    let mut h = holder(Vec::new());
    for (platinum, quantity) in [(0, 1), (900_001, 1), (1, 0), (1, 10_000)] {
        let outcome = h.run(MarketIntent::CreateBuyOrder(BuyOrderRequest {
            item_id: BRATON_ID.into(),
            rank: None,
            subtype: None,
            per_trade: None,
            platinum,
            quantity,
            visible: true,
        }));
        assert_eq!(outcome, refused(OUT_OF_BOUNDS));
    }
    assert!(!h.net.wrote());
}

#[test]
fn a_buy_for_an_unknown_item_or_a_malformed_identity_is_refused() {
    let mut h = holder(Vec::new());
    assert_eq!(h.run(buy("ffffffffffffffffffffffff")), refused(BAD_ITEM));
    assert_eq!(h.run(buy("")), refused(BAD_ITEM));
    assert_eq!(h.run(buy(r#"x","type":"sell"#)), refused(BAD_ITEM));
    assert!(!h.net.wrote());
}

#[test]
fn a_buy_with_a_rank_that_does_not_fit_is_refused() {
    let mut h = holder(Vec::new());
    for (item, rank) in [
        (MOD_ID, None),
        (MOD_ID, Some(6)),
        (BRATON_ID, Some(0)),
        (RELIC_ID, Some(1)),
    ] {
        let outcome = h.run(MarketIntent::CreateBuyOrder(BuyOrderRequest {
            item_id: item.into(),
            rank,
            subtype: (item == RELIC_ID).then(|| "intact".into()),
            per_trade: (item == RELIC_ID).then_some(1),
            platinum: 3,
            quantity: 1,
            visible: true,
        }));
        assert_eq!(outcome, refused(BAD_RANK), "{item} at {rank:?}");
    }
    assert!(!h.net.wrote());
}

#[test]
fn a_buy_with_a_subtype_that_does_not_fit_is_refused() {
    let mut h = holder(Vec::new());
    for (item, subtype) in [
        (RELIC_ID, None),
        (RELIC_ID, Some("shiny")),
        (BRATON_ID, Some("intact")),
    ] {
        let outcome = h.run(MarketIntent::CreateBuyOrder(BuyOrderRequest {
            item_id: item.into(),
            rank: None,
            subtype: subtype.map(str::to_owned),
            per_trade: (item == RELIC_ID).then_some(1),
            platinum: 3,
            quantity: 1,
            visible: true,
        }));
        assert_eq!(outcome, refused(BAD_SUBTYPE), "{item} as {subtype:?}");
    }
    assert!(!h.net.wrote());
}

#[test]
fn a_buy_declares_a_lot_size_exactly_for_bulk_items() {
    let mut h = holder(Vec::new());
    let relic = |per_trade, quantity| {
        MarketIntent::CreateBuyOrder(BuyOrderRequest {
            item_id: RELIC_ID.into(),
            rank: None,
            subtype: Some("flawless".into()),
            per_trade,
            platinum: 3,
            quantity,
            visible: true,
        })
    };
    assert_eq!(h.run(relic(None, 1)), refused(BAD_TRADE_SIZE));
    assert_eq!(h.run(relic(Some(0), 1)), refused(BAD_TRADE_SIZE));
    assert_eq!(h.run(relic(Some(7), 7)), refused(BAD_TRADE_SIZE));
    assert_eq!(h.run(relic(Some(2), 3)), refused(BAD_TRADE_SIZE));
    let plain = MarketIntent::CreateBuyOrder(BuyOrderRequest {
        item_id: BRATON_ID.into(),
        rank: None,
        subtype: None,
        per_trade: Some(1),
        platinum: 3,
        quantity: 1,
        visible: true,
    });
    assert_eq!(h.run(plain), refused(BAD_TRADE_SIZE));
    assert!(!h.net.wrote());
}

#[test]
fn a_buy_accepts_a_set_by_its_plain_identity() {
    let mut h = holder(Vec::new());
    write_ok(&h, "POST /v2/order");
    assert_eq!(h.run(buy(SET_ID)), Outcome::Done);
    assert_eq!(body(&h)["itemId"], SET_ID);
}

#[test]
fn the_slice_lists_every_orderable_item_once_per_table_sorted_by_name() {
    let mut h = holder(Vec::new());
    let first = h.market();
    let names: Vec<_> = first.item_options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Axi A1 Relic",
            "Braton Prime Blueprint",
            "Braton Prime Set",
            "Creeping Bullseye",
            "Legendary Fusion Core"
        ]
    );
    let relic = &first.item_options[0];
    assert_eq!(relic.item_id, RELIC_ID);
    assert_eq!(relic.per_trade, Some(1));
    assert_eq!(relic.subtypes.len(), 4);
    let card = first
        .item_options
        .iter()
        .find(|option| option.item_id == MOD_ID)
        .unwrap();
    assert_eq!(card.max_rank, Some(5));
    assert_eq!(card.slug.as_deref(), Some("creeping_bullseye"));
    assert!(first.item_options.iter().any(|o| o.is_set));
    // A later orders refresh reuses the very same projection.
    h.net.script("GET /v2/orders/my", ok(&orders_json(&[])));
    assert_eq!(h.run(MarketIntent::RefreshOrders), Outcome::Done);
    assert!(Arc::ptr_eq(&first.item_options, &h.market().item_options));
}

#[test]
fn a_manual_sell_posts_a_hidden_plain_order_without_any_holding_or_full_access() {
    // Companion access and no collection rows: ownership is irrelevant.
    let mut h = world().mode(AccessMode::Companion).build();
    h.load(&[]);
    write_ok(&h, "POST /v2/order");

    assert_eq!(h.run(manual_sell(BRATON_ID)), Outcome::Done);

    let body = body(&h);
    assert_eq!(body["itemId"], BRATON_ID);
    assert_eq!(body["type"], "sell");
    assert_eq!(body["platinum"], 12);
    assert_eq!(body["quantity"], 3);
    assert_eq!(body["visible"], false);
    for absent in ["rank", "subtype", "perTrade"] {
        assert!(body.get(absent).is_none(), "{absent} must not be sent");
    }
    assert_eq!(
        h.net.count("GET /v2/orders/my"),
        2,
        "orders refresh after the write"
    );
}

#[test]
fn a_manual_sell_carries_exactly_the_contextual_fields_of_its_item() {
    let mut h = holder(Vec::new());
    write_ok(&h, "POST /v2/order");
    write_ok(&h, "POST /v2/order");

    assert_eq!(
        h.run(MarketIntent::CreateManualSellOrder(ManualOrderRequest {
            item_id: MOD_ID.into(),
            rank: Some(5),
            subtype: None,
            per_trade: None,
            platinum: 40,
            quantity: 1,
            visible: true,
        })),
        Outcome::Done
    );
    assert_eq!(
        h.run(MarketIntent::CreateManualSellOrder(ManualOrderRequest {
            item_id: RELIC_ID.into(),
            rank: None,
            subtype: Some("radiant".into()),
            per_trade: Some(1),
            platinum: 5,
            quantity: 2,
            visible: true,
        })),
        Outcome::Done
    );

    let bodies = h.net.bodies("POST /v2/order");
    let ranked: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    assert_eq!(ranked["type"], "sell");
    assert_eq!(ranked["rank"], 5);
    let relic: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    assert_eq!(relic["type"], "sell");
    assert_eq!(relic["subtype"], "radiant");
    assert_eq!(relic["perTrade"], 1);
}

#[test]
fn a_manual_sell_is_refused_without_an_account_and_sends_nothing() {
    let mut h = world().unlinked().build();
    assert_eq!(h.run(manual_sell(BRATON_ID)), refused(NOT_LINKED));
    assert_eq!(h.net.total(), 0);
}

#[test]
fn a_manual_sell_is_refused_before_the_item_table_loads() {
    let mut h = world().build();
    // Linked from the store alone: the table has not been fetched.
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(h.run(manual_sell(BRATON_ID)), refused(ITEMS_NOT_LOADED));
    assert!(!h.net.wrote());
}

#[test]
fn manual_sell_rejects_invalid_variants_without_writing() {
    let mut h = holder(Vec::new());
    for (item_id, rank, subtype, per_trade, expected) in [
        (MOD_ID, Some(6), None, None, BAD_RANK),
        (RELIC_ID, None, Some("shiny"), Some(1), BAD_SUBTYPE),
        (RELIC_ID, None, Some("intact"), Some(7), BAD_TRADE_SIZE),
        ("unknown", None, None, None, BAD_ITEM),
    ] {
        let request = ManualOrderRequest {
            item_id: item_id.into(),
            rank,
            subtype: subtype.map(str::to_owned),
            per_trade,
            platinum: 3,
            quantity: 1,
            visible: true,
        };
        assert_eq!(
            h.run(MarketIntent::CreateManualSellOrder(request)),
            refused(expected)
        );
    }
    assert!(!h.net.wrote());
}

#[test]
fn refused_duplicate_manual_sells_keep_the_account_and_existing_order() {
    for (code, error) in [
        (401, MarketError::Forbidden),
        (403, MarketError::Forbidden),
        (409, MarketError::Rejected),
    ] {
        let mut h = holder(Vec::new());
        let mut existing = sell("000000000000000000000001", BRATON_ID, 1);
        existing.platinum = 13;
        h.load(&[existing]);
        let before = h.orders();
        let credential = h.keyring.token();
        h.net.script("POST /v2/order", status(code));

        assert_eq!(h.run(manual_sell(BRATON_ID)), market_error(error));
        assert_eq!(h.market().link, LinkState::Linked);
        assert_eq!(h.orders(), before);
        assert_eq!(h.keyring.token(), credential);
    }
}

fn manual_sell(item_id: &str) -> MarketIntent {
    MarketIntent::CreateManualSellOrder(ManualOrderRequest {
        item_id: item_id.into(),
        rank: None,
        subtype: None,
        per_trade: None,
        platinum: 12,
        quantity: 3,
        visible: false,
    })
}

#[test]
fn manual_sell_works_in_full_with_only_saved_inventory() {
    let mut h = world()
        .mode(AccessMode::Full)
        .rows(vec![held(BRATON_PATH, 1, None)])
        .build();
    h.script_account(&[]);
    assert_eq!(h.run(MarketIntent::RefreshOrders), Outcome::Done);
    assert!(!h.runtime.snapshot().slices.selling.inventory_verified);
    write_ok(&h, "POST /v2/order");
    assert_eq!(h.run(manual_sell(BRATON_ID)), Outcome::Done);
    assert_eq!(body(&h)["type"], "sell");
}

#[test]
fn uncertain_manual_sell_cannot_be_replayed_before_refresh() {
    let mut h = holder(Vec::new());
    h.net.script("POST /v2/order", status(500));
    assert_eq!(
        h.run(manual_sell(BRATON_ID)),
        market_error(MarketError::Unreachable)
    );
    assert_eq!(
        h.run(manual_sell(BRATON_ID)),
        refused("Refresh orders before making changes")
    );
    assert_eq!(h.net.count("POST /v2/order"), 1);
}

#[test]
fn duplicate_manual_sell_is_refused_before_post_and_keeps_account() {
    let mut h = holder(Vec::new());
    let mut original = sell("000000000000000000000001", BRATON_ID, 1);
    original.visible = false;
    h.load(&[original]);
    let before = h.orders();
    let credential = h.keyring.token();
    assert_eq!(
        h.run(manual_sell(BRATON_ID)),
        refused(runtime::market::DUPLICATE_ORDER)
    );
    assert_eq!(h.net.count("POST /v2/order"), 0);
    assert_eq!(h.orders(), before);
    assert_eq!(h.market().link, LinkState::Linked);
    assert_eq!(h.keyring.token(), credential);
    write_ok(&h, "POST /v2/order");
    assert_eq!(h.run(buy(BRATON_ID)), Outcome::Done);
}

#[test]
fn duplicate_sell_compares_all_supported_dimensions() {
    use runtime::market::{OrderRow, OrderSide, new_order_conflict};
    use runtime::mastery_prices::BookKey;
    let mut row = OrderRow {
        item_id: "item".into(),
        side: OrderSide::Sell,
        platinum: 12,
        rank: Some(1),
        subtype: Some("intact".into()),
        listing_per_trade: Some(1),
        per_trade: 2,
        comparison_supported: true,
        ..Default::default()
    };
    let key = BookKey {
        item_id: "item".into(),
        rank: Some(1),
        subtype: Some("intact".into()),
        per_trade: Some(2),
    };
    assert!(new_order_conflict(&[row.clone()], &key, OrderSide::Sell, 12).is_some());
    assert!(new_order_conflict(&[row.clone()], &key, OrderSide::Sell, 13).is_none());
    for different in [
        BookKey {
            item_id: "other".into(),
            ..key.clone()
        },
        BookKey {
            rank: Some(2),
            ..key.clone()
        },
        BookKey {
            subtype: Some("radiant".into()),
            ..key.clone()
        },
        BookKey {
            per_trade: Some(1),
            ..key.clone()
        },
    ] {
        assert!(new_order_conflict(&[row.clone()], &different, OrderSide::Sell, 12).is_none());
    }
    row.side = OrderSide::Buy;
    assert!(new_order_conflict(&[row.clone()], &key, OrderSide::Sell, 12).is_none());
    row.side = OrderSide::Sell;
    row.charges = Some(1);
    assert!(new_order_conflict(&[row.clone()], &key, OrderSide::Sell, 12).is_none());
    row.charges = None;
    row.comparison_supported = false;
    assert!(new_order_conflict(&[row], &key, OrderSide::Sell, 12).is_none());
}

#[test]
fn order_limit_allows_third_and_blocks_fourth_for_each_side() {
    for side in ["sell", "buy"] {
        let mut h = holder(Vec::new());
        let orders: Vec<_> = (0..3)
            .map(|i| {
                let mut order = sell(
                    [
                        "000000000000000000000001",
                        "000000000000000000000002",
                        "000000000000000000000003",
                    ][i],
                    BRATON_ID,
                    1,
                );
                order.kind = side;
                order.platinum = 20 + i as u32;
                order.visible = i != 0;
                order
            })
            .collect();
        h.load(&orders[..2]);
        write_ok(&h, "POST /v2/order");
        let intent = || {
            if side == "sell" {
                manual_sell(BRATON_ID)
            } else {
                buy(BRATON_ID)
            }
        };
        assert_eq!(h.run(intent()), Outcome::Done);
        h.load(&orders);
        let before = h.orders();
        assert_eq!(h.run(intent()), refused(runtime::market::ORDER_LIMIT));
        let same_price = ManualOrderRequest {
            platinum: 20,
            item_id: BRATON_ID.into(),
            rank: None,
            subtype: None,
            per_trade: None,
            quantity: 1,
            visible: true,
        };
        let same_price = if side == "sell" {
            MarketIntent::CreateManualSellOrder(same_price)
        } else {
            MarketIntent::CreateBuyOrder(same_price)
        };
        assert_eq!(h.run(same_price), refused(runtime::market::ORDER_LIMIT));
        assert_eq!(h.net.count("POST /v2/order"), 1);
        assert_eq!(h.orders(), before);
        assert_eq!(h.market().link, LinkState::Linked);
    }
}

#[test]
fn mixed_side_and_variant_orders_count_toward_item_limit() {
    use runtime::market::{ORDER_LIMIT, OrderRow, OrderSide, new_order_conflict};
    use runtime::mastery_prices::BookKey;
    let rows = vec![
        OrderRow {
            item_id: "item".into(),
            side: OrderSide::Buy,
            visible: false,
            ..Default::default()
        },
        OrderRow {
            item_id: "item".into(),
            side: OrderSide::Sell,
            rank: Some(1),
            ..Default::default()
        },
        OrderRow {
            item_id: "item".into(),
            side: OrderSide::Sell,
            subtype: Some("variant".into()),
            ..Default::default()
        },
    ];
    let key = BookKey {
        item_id: "item".into(),
        rank: None,
        subtype: None,
        per_trade: None,
    };
    assert_eq!(
        new_order_conflict(&rows, &key, OrderSide::Buy, 50),
        Some(ORDER_LIMIT)
    );
    assert_eq!(
        new_order_conflict(&rows, &key, OrderSide::Sell, 50),
        Some(ORDER_LIMIT)
    );
    let other = BookKey {
        item_id: "other".into(),
        ..key
    };
    assert_eq!(new_order_conflict(&rows, &other, OrderSide::Sell, 50), None);
}
