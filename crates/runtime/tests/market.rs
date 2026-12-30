//! Market account behavior through the runtime with scripted transport and in-memory stores.
use runtime::HealthState;
use runtime::access::AccessIntent;
use runtime::market::{
    ITEM_NOT_LISTABLE, ITEM_NOT_OWNED, NEEDS_FULL_ACCESS, NEEDS_VERIFIED_INVENTORY, NOT_LINKED,
    ORDER_BUSY, ORDER_EXCEEDS_HOLDING, ORDER_NOT_A_SELL, ORDER_NOT_HELD, ORDER_NOT_ON_A_ROW,
    ORDER_NOT_OVERSHOOT, OrderStatus, failure_message,
};
include!("support/market.rs");

#[path = "market/refresh_edits.rs"]
mod refresh_edits;

#[test]
fn mastery_quotes_use_shared_public_catalogue_and_keep_parts_and_sets_separate() {
    use runtime::mastery_prices::{QuoteKey, QuoteKind, QuoteStatus};
    use runtime::selling::SellingIntent;
    let mut h = world().unlinked().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    let part_route = format!("GET /v2/orders/itemId/{BRATON_ID}/top");
    let set_route = format!("GET /v2/orders/itemId/{SET_ID}/top");
    let release = h.net.script_held(&part_route, ok(r#"{"data":{"sell":[{"itemId":"54a73e65e779893a797fff33","type":"sell","platinum":7,"quantity":2,"perTrade":1,"visible":true,"user":{"status":"ingame"}}],"buy":[]}}"#));
    h.net.script(&set_route, ok(r#"{"data":{"sell":[{"itemId":"54a73e65e779893a797ffef1","type":"sell","platinum":100,"quantity":1,"visible":true,"user":{"status":"online"}}],"buy":[]}}"#));
    let part = QuoteKey {
        path: BRATON_PATH.into(),
        kind: QuoteKind::Part,
    };
    let set = QuoteKey {
        path: "/Lotus/Weapons/Tenno/Rifle/BratonPrime".into(),
        kind: QuoteKind::Set,
    };
    assert_eq!(
        h.run(SellingIntent::SetMasteryQuotes(vec![
            part.clone(),
            part.clone(),
            set.clone()
        ])),
        Outcome::Done
    );
    // Let the core observe the newly cached item table while the first quote is in flight.
    h.net.wait_for(&part_route, 1);
    assert_eq!(
        h.run(SellingIntent::SetMasteryQuotes(vec![
            part.clone(),
            set.clone()
        ])),
        Outcome::Done
    );
    release.send(()).unwrap();
    wait_until("public mastery quotes", || {
        let snapshot = h.runtime.snapshot();
        let quotes = &snapshot.slices.selling.mastery_quotes;
        quotes.len() == 2
            && quotes
                .iter()
                .all(|quote| quote.status == QuoteStatus::Available)
    });
    let snapshot = h.runtime.snapshot();
    let quotes = &snapshot.slices.selling.mastery_quotes;
    assert_eq!(quotes[0].key, part);
    assert_eq!(quotes[0].quote.unwrap().platinum, 7);
    assert_eq!(quotes[1].key, set);
    assert_eq!(quotes[1].quote.unwrap().platinum, 100);
    assert_eq!(h.net.count("GET /v2/items"), 1);
    assert_eq!(h.net.count(&part_route), 1);
    assert_eq!(h.net.count(&set_route), 1);
    assert_eq!(h.net.tokens(&part_route), vec![None]);
    assert_eq!(h.net.tokens(&set_route), vec![None]);
}

#[test]
fn public_book_is_published_and_failed_refresh_keeps_the_previous_book() {
    use runtime::mastery_prices::{BookKey, QuoteStatus};
    use runtime::selling::SellingIntent;
    let mut h = world().unlinked().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    let route = format!("GET /v2/orders/itemId/{BRATON_ID}/top");
    h.net.script(&route, ok(r#"{"data":{"sell":[{"id":"seller","type":"sell","platinum":7,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online"}}],"buy":[{"id":"buyer","type":"buy","platinum":5,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"ingame"}}]}}"#));
    h.net.script(&route, Err(MarketError::Unreachable));
    let key = BookKey {
        item_id: BRATON_ID.into(),
        rank: None,
        subtype: None,
        per_trade: Some(1),
    };
    assert_eq!(
        h.run(SellingIntent::SetPublicBooks(vec![key.clone()])),
        Outcome::Done
    );
    wait_until("public book", || {
        h.runtime
            .snapshot()
            .slices
            .selling
            .public_books
            .first()
            .is_some_and(|row| row.status == QuoteStatus::Available)
    });
    let snapshot = h.runtime.snapshot();
    let book = snapshot.slices.selling.public_books[0]
        .book
        .as_ref()
        .unwrap();
    assert_eq!(book.sells[0].quote.platinum, 7);
    assert_eq!(book.buys[0].quote.platinum, 5);
    let age = snapshot.slices.selling.public_books[0].fetched_at;
    assert_eq!(h.run(SellingIntent::RefreshPublicBook(key)), Outcome::Done);
    wait_until("stale public book", || {
        h.runtime
            .snapshot()
            .slices
            .selling
            .public_books
            .first()
            .is_some_and(|row| row.status == QuoteStatus::Stale)
    });
    let snapshot = h.runtime.snapshot();
    assert_eq!(snapshot.slices.selling.public_books[0].fetched_at, age);
    assert_eq!(
        snapshot.slices.selling.public_books[0]
            .book
            .as_ref()
            .unwrap()
            .sells[0]
            .quote
            .platinum,
        7
    );
    assert_eq!(h.net.tokens(&route), vec![None, None]);
    assert_eq!(h.net.count("GET /v2/items"), 0);
}

#[test]
fn hiding_a_mastery_recipe_cancels_remaining_quote_requests() {
    use runtime::mastery_prices::{QuoteKey, QuoteKind, QuoteStatus};
    use runtime::selling::SellingIntent;
    let mut h = world().unlinked().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    let part_route = format!("GET /v2/orders/itemId/{BRATON_ID}/top");
    let set_route = format!("GET /v2/orders/itemId/{SET_ID}/top");
    let release = h.net.script_held(&part_route, ok(r#"{"data":{"sell":[{"type":"sell","platinum":7,"quantity":1,"visible":true,"user":{"status":"online"}}],"buy":[]}}"#));
    h.net.script(&set_route, ok(r#"{"data":{"sell":[{"type":"sell","platinum":100,"quantity":1,"visible":true,"user":{"status":"online"}}],"buy":[]}}"#));
    let part = QuoteKey {
        path: BRATON_PATH.into(),
        kind: QuoteKind::Part,
    };
    let set = QuoteKey {
        path: "/Lotus/Weapons/Tenno/Rifle/BratonPrime".into(),
        kind: QuoteKind::Set,
    };
    assert_eq!(
        h.run(SellingIntent::SetMasteryQuotes(vec![part, set.clone()])),
        Outcome::Done
    );
    h.net.wait_for(&part_route, 1);
    assert_eq!(
        h.run(SellingIntent::SetMasteryQuotes(vec![])),
        Outcome::Done
    );
    release.send(()).unwrap();
    assert_eq!(
        h.run(SellingIntent::SetMasteryQuotes(vec![set])),
        Outcome::Done
    );
    wait_until("replacement quote", || {
        h.runtime
            .snapshot()
            .slices
            .selling
            .mastery_quotes
            .first()
            .is_some_and(|quote| quote.status == QuoteStatus::Available)
    });
    assert_eq!(h.net.count(&part_route), 1);
    assert_eq!(h.net.count(&set_route), 1);
    assert_eq!(
        h.runtime.snapshot().slices.selling.mastery_quotes[0]
            .quote
            .unwrap()
            .platinum,
        100
    );
}

// ---------------------------------------------------------------------------------------------
// Credential flows

fn sign_in_intent() -> MarketIntent {
    MarketIntent::SignIn {
        email: Secret::new("player@example.invalid"),
        password: Secret::new("fake-password"),
    }
}

// ---------------------------------------------------------------------------------------------
// Derived reconciliation

fn market_epoch(h: &Harness) -> runtime::Epoch {
    h.runtime.snapshot().epoch(SliceId::Market)
}

// ---------------------------------------------------------------------------------------------
// Write authorization (market_account.rs). No request is sent for a refused write.

/// An account that oversells: `000000000000000000000001` lists 5 of a part the collection holds 2 of.
fn overselling() -> Harness {
    let mut h = world().rows(vec![held(BRATON_PATH, 2, None)]).build();
    h.load(&[sell("000000000000000000000001", BRATON_ID, 5)]);
    assert_eq!(h.orders()[0].status, OrderStatus::Overshoot { owned: 2 });
    h
}

fn write_ok(h: &Harness, route: &str) {
    h.net.script(route, ok("{}"));
    h.net.script("GET /v2/orders/my", ok(&orders_json(&[])));
}

fn assert_market_evidence_withdrawn(h: &mut Harness) {
    assert!(!h.runtime.snapshot().slices.selling.inventory_verified);
    assert_eq!(h.orders()[0].status, OrderStatus::Unverifiable);
    assert!(h.market().listable.is_empty());
    let denied = Outcome::Failed(IntentError::Denied(NEEDS_VERIFIED_INVENTORY));
    assert_eq!(
        h.run(MarketIntent::SetOrderQuantity {
            order_id: "000000000000000000000001".into(),
        }),
        denied
    );
    assert_eq!(
        h.run(MarketIntent::UpdateOrder {
            order_id: "000000000000000000000001".into(),
            platinum: 12,
            quantity: 4,
        }),
        denied
    );
    assert_eq!(
        h.run(MarketIntent::CreateOrder {
            row_id: BRATON_PATH.into(),
            platinum: 12,
            quantity: 1,
            visible: true,
        }),
        denied
    );
    assert!(!h.net.wrote());
}

fn sell_form(row_id: &str) -> MarketIntent {
    MarketIntent::CreateOrder {
        row_id: row_id.into(),
        platinum: 25,
        quantity: 2,
        visible: true,
    }
}

fn holder(rows: Vec<CollectionRow>) -> Harness {
    let mut h = world().rows(rows).build();
    h.load(&[]);
    h
}

fn editing(rows: Vec<CollectionRow>, order: O) -> Harness {
    let mut h = world().rows(rows).build();
    h.load(&[order]);
    h
}

fn edit(quantity: u32) -> MarketIntent {
    MarketIntent::UpdateOrder {
        order_id: "000000000000000000000001".into(),
        platinum: 30,
        quantity,
    }
}

const SELLING_SET_ITEMS: &str = r#"{"data":[
 {"id":"sa","slug":"a_prime_set","gameRef":"/Lotus/Weapons/A","tags":["set"],"i18n":{"en":{"name":"A Prime Set"}}},
 {"id":"ab","slug":"a_prime_blueprint","gameRef":"/Lotus/Types/Recipes/ABp","i18n":{"en":{"name":"A Prime Blueprint"}}},
 {"id":"ap","slug":"a_prime_blade","gameRef":"/Lotus/Types/Recipes/ABlade","i18n":{"en":{"name":"A Prime Blade"}}},
 {"id":"sb","slug":"b_prime_set","gameRef":"/Lotus/Weapons/B","tags":["set"],"i18n":{"en":{"name":"B Prime Set"}}},
 {"id":"bb","slug":"b_prime_blueprint","gameRef":"/Lotus/Types/Recipes/BBp","i18n":{"en":{"name":"B Prime Blueprint"}}},
 {"id":"bp","slug":"b_prime_blade","gameRef":"/Lotus/Types/Recipes/BBlade","i18n":{"en":{"name":"B Prime Blade"}}}
]}"#;
const SELLING_SET_A: &str = r#"{"data":{"id":"sa","items":[
 {"id":"sa","slug":"a_prime_set","gameRef":"/Lotus/Weapons/A","setRoot":true,"setParts":["sa","ab","ap"],"tradable":true},
 {"id":"ab","slug":"a_prime_blueprint","gameRef":"/Lotus/Types/Recipes/ABp","quantityInSet":1,"tradable":true},
 {"id":"ap","slug":"a_prime_blade","gameRef":"/Lotus/Types/Recipes/ABlade","quantityInSet":2,"tradable":true}
]}}"#;
const SELLING_SET_B: &str = r#"{"data":{"id":"sb","items":[
 {"id":"sb","slug":"b_prime_set","gameRef":"/Lotus/Weapons/B","setRoot":true,"setParts":["sb","bb","bp"],"tradable":true},
 {"id":"bb","slug":"b_prime_blueprint","gameRef":"/Lotus/Types/Recipes/BBp","quantityInSet":1,"tradable":true},
 {"id":"bp","slug":"b_prime_blade","gameRef":"/Lotus/Types/Recipes/BBlade","quantityInSet":1,"tradable":true}
]}}"#;

fn selling_set_world() -> Harness {
    let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Weapons/A","name":"A Prime","type":"Rifle","category":"Primary","components":[
       {"uniqueName":"/Lotus/Types/Recipes/ABp","name":"Blueprint","tradable":true,"ducats":15},
       {"uniqueName":"/Lotus/Types/Recipes/ABlade","name":"Blade","tradable":true,"ducats":15}]},
      {"uniqueName":"/Lotus/Weapons/B","name":"B Prime","type":"Rifle","category":"Primary","components":[
       {"uniqueName":"/Lotus/Types/Recipes/BBp","name":"Blueprint","tradable":true,"ducats":15},
       {"uniqueName":"/Lotus/Types/Recipes/BBlade","name":"Blade","tradable":true,"ducats":15}]}
    ]"#).unwrap();
    let h = world().unlinked().catalog(Arc::new(catalog)).build();
    h.fake.set_game_read(InventoryRead {
        rows: vec![
            held("/Lotus/Types/Recipes/ABp", 2, None),
            held("/Lotus/Types/Recipes/ABlade", 4, None),
            held("/Lotus/Types/Recipes/BBp", 2, None),
            held("/Lotus/Types/Recipes/BBlade", 2, None),
        ],
        ..InventoryRead::default()
    });
    h
}

#[path = "market/account.rs"]
mod account;
#[path = "market/buy.rs"]
mod buy;
#[path = "market/http.rs"]
mod http;
#[path = "market/presence.rs"]
mod presence;
#[path = "market/reconcile.rs"]
mod reconcile;
#[path = "market/secrets.rs"]
mod secrets;
#[path = "market/selling.rs"]
mod selling;
#[path = "market/writes.rs"]
mod writes;

#[test]
fn matching_checks_current_book_and_patches_only_the_price() {
    use runtime::market::OrderSide;
    use runtime::mastery_prices::{BookKey, QuoteStatus};
    use runtime::selling::SellingIntent;
    let mut h = world().build();
    let mut single = sell("000000000000000000000001", RELIC_ID, 3);
    single.subtype = Some("intact");
    single.platinum = 9;
    let mut bulk = sell("000000000000000000000002", RELIC_ID, 3);
    bulk.subtype = Some("intact");
    bulk.per_trade = 3;
    bulk.platinum = 9;
    h.load(&[single, bulk]);
    let route = format!("GET /v2/orders/itemId/{RELIC_ID}/top?subtype=intact");
    h.net.script(&route, ok(r#"{"data":{"sell":[
        {"id":"000000000000000000000001","type":"sell","platinum":1,"quantity":3,"perTrade":1,"subtype":"intact","visible":true,"user":{"status":"online"}},
        {"type":"sell","platinum":2,"quantity":3,"perTrade":1,"subtype":"intact","visible":true,"user":{"status":"online"}},
        {"id":"","type":"sell","platinum":3,"quantity":3,"perTrade":1,"subtype":"intact","visible":true,"user":{"status":"online"}},
        {"id":"competitor","type":"sell","platinum":7,"quantity":3,"perTrade":3,"subtype":"intact","visible":true,"user":{"status":"online"}}
    ],"buy":[]}}"#));
    let key = BookKey {
        item_id: RELIC_ID.into(),
        rank: None,
        subtype: Some("intact".into()),
        per_trade: Some(1),
    };
    h.run(SellingIntent::SetPublicBooks(vec![key.clone()]));
    wait_until("bulk book", || {
        h.runtime
            .snapshot()
            .slices
            .selling
            .public_books
            .first()
            .is_some_and(|b| b.status == QuoteStatus::Available)
    });
    let make = |id: &str, per_trade, target| MarketIntent::MatchOrderPrice {
        order_id: id.into(),
        old_platinum: 9,
        old_quantity: 3,
        old_visible: true,
        side: OrderSide::Sell,
        per_trade,
        target_platinum: target,
        benchmark_id: "competitor".into(),
        book_key: key.clone(),
    };
    assert_eq!(
        h.run(make("000000000000000000000001", 1, 2)),
        refused("Comparison changed; compare again")
    );
    assert_eq!(
        h.run(make("000000000000000000000002", 3, 8)),
        refused("Comparison changed; compare again")
    );
    let mut wrong_identity = make("000000000000000000000002", 3, 7);
    if let MarketIntent::MatchOrderPrice { benchmark_id, .. } = &mut wrong_identity {
        *benchmark_id = "other".into();
    }
    assert_eq!(
        h.run(wrong_identity),
        refused("Comparison changed; compare again")
    );
    let mut stale = make("000000000000000000000002", 3, 7);
    if let MarketIntent::MatchOrderPrice { old_platinum, .. } = &mut stale {
        *old_platinum = 8;
    }
    assert_eq!(h.run(stale), refused("Order terms changed; compare again"));
    write_ok(&h, "PATCH /v2/order/000000000000000000000002");
    assert_eq!(h.run(make("000000000000000000000002", 3, 7)), Outcome::Done);
    assert_eq!(
        h.net.bodies("PATCH /v2/order/000000000000000000000002"),
        vec![r#"{"platinum":7}"#]
    );
}
