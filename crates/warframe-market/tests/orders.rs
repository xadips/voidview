mod common;

use common::{FakeTransport, ok, ok_with_token, status};
use warframe_market::{
    MarketError, MarketToken, Method, NewBuyOrder, NewSellOrder, OrderKind, create_buy_order,
    create_order, delete_order, list_mine, set_order_quantity, update_order,
};

const FAKE_TOKEN: &str = "eyJhbGciOiJub25lIn0.eyJzdWIiOiJ0ZXN0In0.";

/// The shape of `/v2/orders/my`: every order on the account, visible and hidden, in one request.
const ORDERS: &str = r#"{"apiVersion":"0.25.0","data":[
    {"id":"abcdef0123456789abcdef01","itemId":"54a73e65e779893a797fff33","type":"sell","platinum":12,
     "quantity":3,"perTrade":1,"visible":true,"updatedAt":"2026-07-30T10:00:00Z"},
    {"id":"abcdef0123456789abcdef02","itemId":"54ca39abe7798915c1c11e10","type":"buy","platinum":40,
     "quantity":1,"perTrade":1,"rank":5,"visible":false,"updatedAt":"2026-07-29T08:00:00Z"}
],"error":null}"#;

fn token() -> MarketToken {
    MarketToken::new(FAKE_TOKEN.to_owned())
}

#[test]
fn every_order_on_the_account_is_read() {
    let transport = FakeTransport::new(vec![ok(ORDERS)]);

    let (orders, _) = list_mine(&transport, &token()).expect("orders load");

    assert_eq!(orders.len(), 2);
    assert_eq!(orders[0].id, "abcdef0123456789abcdef01");
    assert_eq!(orders[0].kind, OrderKind::Sell);
    assert_eq!(orders[0].platinum, 12);
    assert_eq!(orders[0].quantity, 3);
    assert!(orders[0].visible);
}

#[test]
fn order_timestamps_are_normalized_at_the_market_ingest_seam() {
    let transport = FakeTransport::new(vec![ok(ORDERS)]);

    let (orders, _) = list_mine(&transport, &token()).expect("orders load");

    assert_eq!(orders[0].updated_at.unwrap().unix_seconds(), 1_785_405_600);
}

#[test]
fn hidden_orders_are_kept() {
    let transport = FakeTransport::new(vec![ok(ORDERS)]);

    let (orders, _) = list_mine(&transport, &token()).expect("orders load");

    assert!(!orders[1].visible);
    assert_eq!(orders[1].kind, OrderKind::Buy);
    assert_eq!(orders[1].rank, Some(5));
}

#[test]
fn listing_sends_the_credential_to_the_account_route() {
    let transport = FakeTransport::new(vec![ok(ORDERS)]);

    list_mine(&transport, &token()).expect("orders load");

    let seen = transport.seen();
    assert!(
        seen[0].url.ends_with("/v2/orders/my"),
        "url: {}",
        seen[0].url
    );
    assert_eq!(
        seen[0].token.as_ref().map(|token| token.expose()),
        Some(FAKE_TOKEN)
    );
    assert_eq!(seen[0].method, Method::Get);
}

#[test]
fn a_refused_credential_is_unauthorized_rather_than_an_empty_list() {
    let transport = FakeTransport::new(vec![status(401)]);

    let outcome = list_mine(&transport, &token());

    assert_eq!(outcome.unwrap_err(), MarketError::Unauthorized);
}

#[test]
fn rate_limiting_is_reported_as_itself() {
    let transport = FakeTransport::new(vec![status(429)]);

    assert_eq!(
        list_mine(&transport, &token()).unwrap_err(),
        MarketError::RateLimited
    );
}

#[test]
fn write_responses_distinguish_rejection_auth_rate_limit_and_uncertainty() {
    for (code, expected) in [
        (400, MarketError::Rejected),
        (404, MarketError::Rejected),
        (409, MarketError::Rejected),
        (422, MarketError::Rejected),
        (408, MarketError::Unreachable),
        (401, MarketError::Unauthorized),
        (403, MarketError::Unauthorized),
        (429, MarketError::RateLimited),
        (500, MarketError::Unreachable),
    ] {
        let transport = FakeTransport::new(vec![status(code)]);
        assert_eq!(
            delete_order(&transport, &token(), "abcdef0123456789abcdef01").unwrap_err(),
            expected
        );
    }
}

#[test]
fn deleting_an_order_names_it_in_the_path() {
    let transport = FakeTransport::new(vec![ok(
        r#"{"apiVersion":"0.25.0","data":{},"error":null}"#,
    )]);

    delete_order(&transport, &token(), "abcdef0123456789abcdef01").expect("delete succeeds");

    let seen = transport.seen();
    assert_eq!(seen[0].method, Method::Delete);
    assert!(
        seen[0].url.ends_with("/v2/order/abcdef0123456789abcdef01"),
        "url: {}",
        seen[0].url
    );
}

#[test]
fn lowering_a_quantity_patches_only_the_quantity() {
    let transport = FakeTransport::new(vec![ok(
        r#"{"apiVersion":"0.25.0","data":{},"error":null}"#,
    )]);

    set_order_quantity(&transport, &token(), "abcdef0123456789abcdef01", 1)
        .expect("patch succeeds");

    let seen = transport.seen();
    assert_eq!(seen[0].method, Method::Patch);
    assert!(
        seen[0].url.ends_with("/v2/order/abcdef0123456789abcdef01"),
        "url: {}",
        seen[0].url
    );
    let body = seen[0]
        .body
        .as_ref()
        .map(|body| std::str::from_utf8(body).unwrap())
        .expect("patch sends a body");
    assert!(body.contains("\"quantity\":1"), "body: {body}");
    // Nothing else is touched. A patch that also sent the price would silently reprice an order
    // the player only asked to shrink.
    assert!(!body.contains("platinum"), "body: {body}");
}

#[test]
fn a_quantity_of_zero_is_refused() {
    let transport = FakeTransport::new(Vec::new());

    let outcome = set_order_quantity(&transport, &token(), "abcdef0123456789abcdef01", 0);

    assert_eq!(outcome.unwrap_err(), MarketError::Rejected);
    assert!(
        transport.seen().is_empty(),
        "no request should have been sent"
    );
}

#[test]
fn deleting_with_a_slash_in_the_id_is_refused() {
    let transport = FakeTransport::new(Vec::new());

    let outcome = delete_order(&transport, &token(), "order/one");

    assert_eq!(outcome.unwrap_err(), MarketError::Rejected);
    assert!(
        transport.seen().is_empty(),
        "no request should have been sent"
    );
}

#[test]
fn patching_with_a_slash_in_the_id_is_refused() {
    let transport = FakeTransport::new(Vec::new());

    let outcome = set_order_quantity(&transport, &token(), "order/one", 1);

    assert_eq!(outcome.unwrap_err(), MarketError::Rejected);
    assert!(
        transport.seen().is_empty(),
        "no request should have been sent"
    );
}

#[test]
fn editing_a_listing_patches_the_price_and_the_count_together() {
    let transport = FakeTransport::new(vec![ok(
        r#"{"apiVersion":"0.25.0","data":{},"error":null}"#,
    )]);

    update_order(&transport, &token(), "abcdef0123456789abcdef01", 19, 3).expect("patch succeeds");

    let seen = transport.seen();
    assert_eq!(seen[0].method, Method::Patch);
    assert!(
        seen[0].url.ends_with("/v2/order/abcdef0123456789abcdef01"),
        "url: {}",
        seen[0].url
    );
    assert_eq!(
        seen[0]
            .body
            .as_ref()
            .map(|body| std::str::from_utf8(body).unwrap()),
        Some(r#"{"platinum":19,"quantity":3}"#)
    );
}

#[test]
fn an_edit_outside_what_the_api_accepts_is_refused_without_asking() {
    for (platinum, quantity) in [(0, 1), (900_001, 1), (19, 0), (19, 10_000)] {
        let transport = FakeTransport::new(vec![]);
        assert_eq!(
            update_order(
                &transport,
                &token(),
                "abcdef0123456789abcdef01",
                platinum,
                quantity
            )
            .unwrap_err(),
            MarketError::Rejected,
            "({platinum}, {quantity}) should be refused"
        );
        assert!(
            transport.seen().is_empty(),
            "no request should have been sent"
        );
    }
}

#[test]
fn editing_with_a_slash_in_the_id_is_refused() {
    let transport = FakeTransport::new(Vec::new());

    let outcome = update_order(&transport, &token(), "order/one", 19, 3);

    assert_eq!(outcome.unwrap_err(), MarketError::Rejected);
    assert!(
        transport.seen().is_empty(),
        "no request should have been sent"
    );
}

#[test]
fn an_edit_returns_the_renewed_token() {
    let renewed = "eyJhbGciOiJub25lIn0.eyJzdWIiOiJyZW5ld2VkIn0.";
    let transport = FakeTransport::new(vec![ok_with_token("{}", renewed)]);

    let token = update_order(&transport, &token(), "abcdef0123456789abcdef01", 19, 3)
        .expect("patch succeeds");

    assert_eq!(token.expose(), renewed);
}

#[test]
fn a_write_returns_the_renewed_token() {
    let renewed = "eyJhbGciOiJub25lIn0.eyJzdWIiOiJyZW5ld2VkIn0.";
    let transport = FakeTransport::new(vec![ok_with_token("{}", renewed)]);

    let token =
        delete_order(&transport, &token(), "abcdef0123456789abcdef01").expect("delete succeeds");

    assert_eq!(token.expose(), renewed);
}

#[test]
fn a_malformed_order_list_is_rejected() {
    let transport = FakeTransport::new(vec![ok("not json")]);

    assert_eq!(
        list_mine(&transport, &token()).unwrap_err(),
        MarketError::Malformed
    );
}

#[test]
fn a_plain_listing_sends_the_item_the_price_the_count_and_its_visibility() {
    let transport = FakeTransport::new(vec![ok(
        r#"{"apiVersion":"0.25.0","data":{},"error":null}"#,
    )]);

    create_order(
        &transport,
        &token(),
        NewSellOrder {
            item_id: "54a73e65e779893a797fff33",
            platinum: 19,
            quantity: 3,
            visible: true,
            rank: None,
            subtype: None,
            per_trade: None,
        },
    )
    .expect("listed");

    let seen = transport.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, Method::Post);
    assert!(seen[0].url.ends_with("/order"), "got {}", seen[0].url);
    assert_eq!(
        seen[0]
            .body
            .as_ref()
            .map(|body| std::str::from_utf8(body).unwrap()),
        Some(
            r#"{"itemId":"54a73e65e779893a797fff33","type":"sell","platinum":19,"quantity":3,"visible":true}"#
        )
    );
}

#[test]
fn a_ranked_listing_declares_its_rank() {
    let transport = FakeTransport::new(vec![ok(
        r#"{"apiVersion":"0.25.0","data":{},"error":null}"#,
    )]);

    create_order(
        &transport,
        &token(),
        NewSellOrder {
            item_id: "54ca39abe7798915c1c11e10",
            platinum: 19,
            quantity: 1,
            visible: true,
            rank: Some(0),
            subtype: None,
            per_trade: None,
        },
    )
    .expect("listed");

    assert_eq!(
        transport.seen()[0]
            .body
            .as_ref()
            .map(|body| std::str::from_utf8(body).unwrap()),
        Some(
            r#"{"itemId":"54ca39abe7798915c1c11e10","type":"sell","platinum":19,"quantity":1,"visible":true,"rank":0}"#
        )
    );
}

#[test]
fn a_relic_listing_declares_its_subtype_and_trade_size() {
    let transport = FakeTransport::new(vec![ok(
        r#"{"apiVersion":"0.25.0","data":{},"error":null}"#,
    )]);

    create_order(
        &transport,
        &token(),
        NewSellOrder {
            item_id: "6054dd685221e30057500f63",
            platinum: 19,
            quantity: 3,
            visible: true,
            rank: None,
            subtype: Some("radiant"),
            per_trade: Some(1),
        },
    )
    .expect("listed");

    assert_eq!(
        transport.seen()[0]
            .body
            .as_ref()
            .map(|body| std::str::from_utf8(body).unwrap()),
        Some(
            r#"{"itemId":"6054dd685221e30057500f63","type":"sell","platinum":19,"quantity":3,"visible":true,"subtype":"radiant","perTrade":1}"#
        )
    );
}

#[test]
fn a_listing_can_be_published_hidden() {
    let transport = FakeTransport::new(vec![ok(
        r#"{"apiVersion":"0.25.0","data":{},"error":null}"#,
    )]);

    create_order(
        &transport,
        &token(),
        NewSellOrder {
            item_id: "item",
            platinum: 19,
            quantity: 1,
            visible: false,
            rank: None,
            subtype: None,
            per_trade: None,
        },
    )
    .expect("listed");

    assert!(
        transport.seen()[0]
            .body
            .as_ref()
            .map(|body| std::str::from_utf8(body).unwrap())
            .unwrap()
            .contains(r#""visible":false"#)
    );
}

#[test]
fn a_listing_outside_what_the_api_accepts_is_refused_without_asking() {
    let plain = NewSellOrder {
        item_id: "item",
        platinum: 19,
        quantity: 1,
        visible: true,
        rank: None,
        subtype: None,
        per_trade: None,
    };
    let refusing = [
        NewSellOrder {
            platinum: 0,
            ..plain
        },
        NewSellOrder {
            platinum: 900_001,
            ..plain
        },
        NewSellOrder {
            quantity: 0,
            ..plain
        },
        NewSellOrder {
            quantity: 10_000,
            ..plain
        },
        NewSellOrder {
            item_id: "",
            ..plain
        },
        NewSellOrder {
            item_id: r#"a","type":"buy"#,
            ..plain
        },
        NewSellOrder {
            subtype: Some(r#"z","rank":9"#),
            ..plain
        },
        NewSellOrder {
            subtype: Some(""),
            ..plain
        },
        NewSellOrder {
            per_trade: Some(0),
            ..plain
        },
    ];
    for order in refusing {
        let transport = FakeTransport::new(vec![]);
        assert_eq!(
            create_order(&transport, &token(), order).unwrap_err(),
            MarketError::Rejected,
            "{:?} should be refused",
            order
        );
        assert!(transport.seen().is_empty(), "nothing should be sent");
    }
}

#[test]
fn non_hex_order_ids_are_rejected_for_every_write() {
    for invalid in ["", "?", "#", "..", "xyz", "ab/cd", "abcé", "abc def"] {
        let transport = FakeTransport::new(Vec::new());
        assert_eq!(
            delete_order(&transport, &token(), invalid).unwrap_err(),
            MarketError::Rejected
        );
        assert_eq!(
            set_order_quantity(&transport, &token(), invalid, 1).unwrap_err(),
            MarketError::Rejected
        );
        assert_eq!(
            update_order(&transport, &token(), invalid, 1, 1).unwrap_err(),
            MarketError::Rejected
        );
        assert!(transport.seen().is_empty());
    }
}

#[test]
fn card_actions_use_single_field_patches_and_close_one_lot() {
    use warframe_market::{close_order, set_order_price, set_order_visibility};
    let t = FakeTransport::new(vec![ok("{}"), ok("{}"), ok("{}")]);
    set_order_price(&t, &token(), "abcdef01", 7).unwrap();
    set_order_visibility(&t, &token(), "abcdef01", false).unwrap();
    close_order(&t, &token(), "abcdef01", 6).unwrap();
    let requests = t.seen();
    assert_eq!(requests[0].method, Method::Patch);
    assert_eq!(
        requests[0].body.as_deref().map(|b| b.as_slice()),
        Some(br#"{"platinum":7}"#.as_slice())
    );
    assert_eq!(requests[1].method, Method::Patch);
    assert_eq!(
        requests[1].body.as_deref().map(|b| b.as_slice()),
        Some(br#"{"visible":false}"#.as_slice())
    );
    assert_eq!(requests[2].method, Method::Post);
    assert!(requests[2].url.ends_with("/v2/order/abcdef01/close"));
    assert_eq!(
        requests[2].body.as_deref().map(|b| b.as_slice()),
        Some(br#"{"quantity":6}"#.as_slice())
    );
}

#[test]
fn listing_strings_are_json_escaped() {
    let transport = FakeTransport::new(vec![ok("{}")]);
    create_order(
        &transport,
        &token(),
        NewSellOrder {
            item_id: "item\nname",
            platinum: 1,
            quantity: 1,
            visible: true,
            rank: None,
            subtype: Some("variant\tname"),
            per_trade: None,
        },
    )
    .unwrap();
    let seen = transport.seen();
    let body: serde_json::Value = serde_json::from_slice(seen[0].body.as_ref().unwrap()).unwrap();
    assert_eq!(body["itemId"], "item\nname");
    assert_eq!(body["subtype"], "variant\tname");
}

#[test]
fn a_buy_order_posts_the_buy_type_with_its_contextual_fields() {
    let transport = FakeTransport::new(vec![ok(r#"{"data":{}}"#), ok(r#"{"data":{}}"#)]);
    create_buy_order(
        &transport,
        &token(),
        NewBuyOrder {
            item_id: "54a73e65e779893a797fff33",
            platinum: 1,
            quantity: 1,
            visible: false,
            rank: None,
            subtype: None,
            per_trade: None,
        },
    )
    .expect("posted");
    create_buy_order(
        &transport,
        &token(),
        NewBuyOrder {
            item_id: "relic",
            platinum: 7,
            quantity: 4,
            visible: true,
            rank: Some(5),
            subtype: Some("radiant"),
            per_trade: Some(1),
        },
    )
    .expect("posted");
    let seen = transport.seen();
    assert_eq!(seen.len(), 2);
    for request in &seen {
        assert_eq!(request.method, Method::Post);
        assert!(request.url.ends_with("/order"));
        assert!(request.token.is_some());
    }
    let body = |i: usize| {
        std::str::from_utf8(seen[i].body.as_ref().unwrap())
            .unwrap()
            .to_owned()
    };
    assert_eq!(
        body(0),
        r#"{"itemId":"54a73e65e779893a797fff33","type":"buy","platinum":1,"quantity":1,"visible":false}"#
    );
    assert_eq!(
        body(1),
        r#"{"itemId":"relic","type":"buy","platinum":7,"quantity":4,"visible":true,"rank":5,"subtype":"radiant","perTrade":1}"#
    );
}

#[test]
fn a_buy_outside_the_api_bounds_is_refused_without_asking() {
    let plain = NewBuyOrder {
        item_id: "item",
        platinum: 5,
        quantity: 1,
        visible: true,
        rank: None,
        subtype: None,
        per_trade: None,
    };
    for order in [
        NewBuyOrder {
            platinum: 0,
            ..plain
        },
        NewBuyOrder {
            platinum: 900_001,
            ..plain
        },
        NewBuyOrder {
            quantity: 0,
            ..plain
        },
        NewBuyOrder {
            quantity: 10_000,
            ..plain
        },
        NewBuyOrder {
            item_id: "",
            ..plain
        },
        NewBuyOrder {
            item_id: r#"a","type":"sell"#,
            ..plain
        },
        NewBuyOrder {
            subtype: Some(""),
            ..plain
        },
        NewBuyOrder {
            per_trade: Some(0),
            ..plain
        },
    ] {
        let transport = FakeTransport::new(vec![]);
        assert_eq!(
            create_buy_order(&transport, &token(), order).unwrap_err(),
            MarketError::Rejected
        );
        assert!(transport.seen().is_empty());
    }
}

#[test]
fn a_buy_maps_statuses_like_a_sell() {
    let order = NewBuyOrder {
        item_id: "item",
        platinum: 5,
        quantity: 1,
        visible: true,
        rank: None,
        subtype: None,
        per_trade: None,
    };
    for (code, expected) in [
        (401, MarketError::Unauthorized),
        (422, MarketError::Rejected),
        (429, MarketError::RateLimited),
        (500, MarketError::Unreachable),
    ] {
        let transport = FakeTransport::new(vec![status(code)]);
        assert_eq!(
            create_buy_order(&transport, &token(), order).unwrap_err(),
            expected
        );
    }
}

#[test]
fn quantity_patch_sends_exactly_the_quantity() {
    let t = FakeTransport::new(vec![ok("{}")]);
    set_order_quantity(&t, &token(), "abcdef01", 4).unwrap();
    assert_eq!(
        t.seen()[0].body.as_deref().map(|b| b.as_slice()),
        Some(br#"{"quantity":4}"#.as_slice())
    );
}
