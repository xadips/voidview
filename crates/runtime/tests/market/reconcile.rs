use super::*;
#[test]
fn a_reconciled_order_names_the_collection_row_it_belongs_to() {
    let mut ranked = sell("000000000000000000000013", MOD_ID, 1);
    ranked.rank = Some(5);
    let mut refinement = sell("000000000000000000000014", RELIC_ID, 1);
    refinement.subtype = Some("intact");
    let mut h = world().build();
    h.load(&[
        sell("000000000000000000000012", BRATON_ID, 2),
        ranked,
        refinement,
    ]);

    let orders = h.orders();
    assert_eq!(orders[0].row_id.as_deref(), Some(BRATON_PATH));
    assert_eq!(orders[1].row_id.as_deref(), Some(&*format!("{MOD_PATH}#5")));
    assert_eq!(
        orders[2].row_id.as_deref(),
        Some(&*format!("{RELIC_BASE}Bronze"))
    );
}

#[test]
fn an_order_that_names_no_row_says_so() {
    let mut h = world().build();
    h.load(&[
        sell("000000000000000000000012", SET_ID, 1),
        sell("000000000000000000000013", RETIRED_ID, 1),
    ]);

    let orders = h.orders();
    assert_eq!(orders[0].row_id, None);
    assert_eq!(orders[1].row_id, None);
}

#[test]
fn a_new_core_reports_no_linked_account() {
    let h = world().unlinked().build();

    let market = h.market();
    assert_eq!(market.link, LinkState::Unlinked);
    assert!(market.orders.is_empty());
    assert_eq!(
        h.market_health().state,
        HealthState::Idle,
        "an unlinked account is not a fault: nothing is wrong and nothing was asked for"
    );
}

#[test]
fn a_linked_account_reports_its_orders_and_backing() {
    let mut h = world().build();
    h.load(&[sell("000000000000000000000012", BRATON_ID, 2)]);

    let market = h.market();
    assert_eq!(market.link, LinkState::Linked);
    assert_eq!(market.backing, Some(SecretBacking::Keyring));
    assert_eq!(market.orders.len(), 1);
    assert!(market.fetched_at.is_some());
}

#[test]
fn listed_value_counts_only_what_is_actually_offered() {
    let mut hidden = sell("000000000000000000000015", BRATON_ID, 1);
    hidden.platinum = 100;
    hidden.visible = false;
    let mut buying = sell("000000000000000000000016", BRATON_ID, 1);
    buying.platinum = 50;
    buying.kind = "buy";
    let mut h = world().build();
    h.load(&[
        sell("000000000000000000000012", BRATON_ID, 2),
        hidden,
        buying,
    ]);

    assert_eq!(h.market().listed_platinum, 24);
}

#[test]
fn only_claims_are_counted_as_flagged() {
    let mut h = world()
        .rows(vec![held(BRATON_PATH, 5, None), held(MOD_PATH, 1, None)])
        .build();
    h.load(&[
        sell("000000000000000000000017", BRATON_ID, 1),
        sell("000000000000000000000018", MOD_ID, 3),
        sell("000000000000000000000019", RELIC_ID, 1),
        sell("00000000000000000000001a", RETIRED_ID, 1),
    ]);

    let market = h.market();
    assert_eq!(market.flagged, 1, "only the overshoot is a claim here");
    assert_eq!(market.orders[1].status, OrderStatus::Overshoot { owned: 1 });
}

#[test]
fn a_relink_is_reported_as_its_own_state() {
    let mut h = world().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    h.net.script("GET /v2/orders/my", status(401));

    assert_eq!(h.refresh(), Outcome::Done);

    assert_eq!(h.market().link, LinkState::NeedsRelink);
    assert_eq!(h.market_health().state, HealthState::Degraded);
}

#[test]
fn listed_value_prices_a_trade_rather_than_a_unit() {
    let mut bulk = sell("00000000000000000000001b", BRATON_ID, 300);
    bulk.platinum = 18;
    bulk.per_trade = 6;
    let mut h = world().build();
    h.load(&[bulk]);

    assert_eq!(h.market().listed_platinum, 900);
}

#[test]
fn the_listable_set_names_the_rows_the_market_would_accept() {
    let mut h = world()
        .rows(vec![
            held(&format!("{RELIC_BASE}Bronze"), 6, None),
            held(BRATON_PATH, 2, None),
            held(MOD_PATH, 4, None),
            held(MOD_PATH, 1, Some(3)),
            held(MOD_PATH, 2, Some(5)),
            held(
                "/Lotus/Types/Recipes/Weapons/GrinlokPrimeBlueprint",
                1,
                None,
            ),
            held(&format!("{RELIC_BASE}Gold"), 0, None),
        ])
        .build();
    h.load(&[]);

    let market = h.market();
    assert_eq!(
        market.listable.to_vec(),
        vec![
            format!("{RELIC_BASE}Bronze"),
            BRATON_PATH.to_owned(),
            MOD_PATH.to_owned(),
            format!("{MOD_PATH}#5"),
        ],
        "the part-ranked row is the one refusal in here"
    );
}

#[test]
fn a_new_inventory_re_reconciles_the_held_orders() {
    let mut h = world().build();
    h.load(&[sell("000000000000000000000010", BRATON_ID, 1)]);
    assert_eq!(h.orders()[0].status, OrderStatus::Missing);
    h.fake.set_game_read(InventoryRead {
        rows: vec![held(BRATON_PATH, 2, None)],
        meta: Some(snapshot(SNAPSHOT_TIME + 10)),
        ..InventoryRead::default()
    });
    let requests = h.net.total();

    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);

    assert_eq!(
        h.orders()[0].status,
        OrderStatus::Ok,
        "Done implies current slices"
    );
    assert_eq!(h.net.total(), requests, "no request is needed to re-judge");
    assert_eq!(
        h.market()
            .listable
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec![BRATON_PATH]
    );
}

#[test]
fn an_unrelated_change_does_not_publish_the_market_slice() {
    let mut h = world().build();
    h.load(&[sell("000000000000000000000010", BRATON_ID, 1)]);
    let epoch = market_epoch(&h);

    h.observe(Observation::GameProcess { running: true });
    wait_until("the game to be seen", || {
        h.runtime.snapshot().slices.health.game_running
    });
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);

    assert_eq!(market_epoch(&h), epoch);
}

#[test]
fn a_downgrade_withdraws_the_evidence() {
    use runtime::selling::{Listings, SellingIntent};

    for modes in [
        vec![AccessMode::Overlay, AccessMode::Companion],
        vec![AccessMode::Companion],
    ] {
        let mut h = world().rows(vec![held(BRATON_PATH, 5, None)]).build();
        h.load(&[
            sell("000000000000000000000010", BRATON_ID, 1),
            sell("000000000000000000000011", MOD_ID, 1),
        ]);
        assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
        assert_eq!(h.orders()[0].status, OrderStatus::Ok);
        assert_eq!(h.orders()[1].status, OrderStatus::Missing);
        assert!(!h.market().listable.is_empty());
        assert!(h.runtime.snapshot().slices.selling.inventory_verified);
        assert!(!h.runtime.snapshot().slices.selling.rows.is_empty());

        for mode in modes {
            assert_eq!(h.run(AccessIntent::SetAccessMode(mode)), Outcome::Done);
            assert!(
                h.orders()
                    .iter()
                    .all(|o| o.status == OrderStatus::Unverifiable)
            );
            assert!(h.market().listable.is_empty());
            assert_eq!(h.market().flagged, 0);
            let selling = h.runtime.snapshot().slices.selling;
            assert!(!selling.inventory_verified);
            assert!(selling.rows.is_empty());
            assert_eq!(selling.listings, Listings::Available);
        }
    }
}

#[test]
fn exact_ranked_and_buy_holdings_are_projected_independently() {
    let mut ranked = sell("000000000000000000000001", MOD_ID, 1);
    ranked.rank = Some(5);
    ranked.kind = "buy";
    let mut h = world().rows(vec![held(MOD_PATH, 3, Some(5))]).build();
    h.load(&[ranked]);
    assert_eq!(h.orders()[0].owned, Some(3));
    assert!(!h.orders()[0].can_add_lot);
}

#[test]
fn rank_specific_owned_counts_survive_a_newer_order_and_saved_inventory() {
    let mut unranked = sell("000000000000000000000001", MOD_ID, 1);
    unranked.rank = Some(0);
    unranked.updated = Some("2026-08-01T10:00:00Z");
    let mut maxed = sell("000000000000000000000002", MOD_ID, 1);
    maxed.rank = Some(3);
    maxed.updated = unranked.updated;
    let mut unranked_holding = held(MOD_PATH, 3, None);
    unranked_holding.equipped = Some(0);
    let mut maxed_holding = held(MOD_PATH, 1, Some(3));
    maxed_holding.max_rank = Some(3);
    maxed_holding.equipped = Some(1);
    let mut h = world().rows(vec![unranked_holding, maxed_holding]).build();
    h.net.script(
        "GET /v2/items",
        ok(&ITEMS.replace("\"maxRank\":5", "\"maxRank\":3")),
    );
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[unranked, maxed])));
    assert_eq!(h.refresh(), Outcome::Done);

    let orders = h.orders();
    assert_eq!(orders[0].display_owned, Some(3));
    assert_eq!(orders[1].display_owned, Some(1));
    assert!(orders.iter().all(|order| order.owned.is_none()));
    assert!(orders.iter().all(|order| order.owned_saved));
    assert!(orders.iter().all(|order| !order.can_add_lot));
    assert!(
        orders
            .iter()
            .all(|order| order.status == OrderStatus::Unverifiable)
    );

    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    let orders = h.orders();
    assert_eq!(orders[0].display_owned, Some(3));
    assert_eq!(orders[1].display_owned, Some(1));
    assert!(orders.iter().all(|order| order.owned.is_none()));
    assert!(orders.iter().all(|order| !order.owned_saved));
    assert!(orders.iter().all(|order| !order.can_add_lot));
    assert!(
        orders
            .iter()
            .all(|order| order.status == OrderStatus::Unverifiable)
    );
}

#[test]
fn absent_weapon_part_is_zero_only_with_inventory_section_evidence() {
    use warframe_acquisition::{CatalogIndex, InventoryJsonDecoder};
    const PATH: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/AcceltraPrimeBarrel";
    let catalog = Arc::new(CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/AcceltraPrime","name":"Acceltra Prime","category":"Primary","type":"Rifle","masterable":true,"components":[
        {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/AcceltraPrimeBarrel","name":"Barrel","tradable":true,"ducats":15}]}]"#).unwrap());
    let decode = |payload: &[u8]| {
        InventoryJsonDecoder::default()
            .decode_with_facts(payload)
            .unwrap()
            .1
    };
    let mut buy = sell("000000000000000000000001", BRATON_ID, 1);
    buy.kind = "buy";
    let items = ITEMS.replace(BRATON_PATH, PATH);
    let mut h = world()
        .catalog(catalog)
        .facts(decode(br#"{"LastInventorySync":1,"LongGuns":[{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Fixture"}],"MiscItems":[]}"#))
        .build();
    h.net.script("GET /v2/items", ok(&items));
    h.net.script("GET /v2/orders/my", ok(&orders_json(&[buy])));
    assert_eq!(h.refresh(), Outcome::Done);
    wait_until("saved zero ownership", || {
        h.orders()
            .first()
            .is_some_and(|row| row.display_owned == Some(0))
    });
    assert!(h.orders()[0].owned_saved);
    assert_eq!(h.orders()[0].status, OrderStatus::Unverifiable);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert_eq!(h.orders()[0].display_owned, Some(0));
    assert!(!h.orders()[0].owned_saved);
    h.fake.set_game_read(InventoryRead {
        rows: vec![],
        meta: Some(snapshot(SNAPSHOT_TIME)),
        facts: Some(decode(br#"{"LastInventorySync":1,"LongGuns":[{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Fixture"}]}"#)),
        ..InventoryRead::default()
    });
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert_eq!(h.orders()[0].display_owned, None);
}

#[test]
fn ghoulsaw_blueprint_absence_requires_recipe_coverage() {
    use warframe_acquisition::{CatalogIndex, InventoryJsonDecoder};
    const PART: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/GrnGhoulSawHandle";
    let blueprint = format!("{PART}Blueprint");
    let catalog = Arc::new(
        CatalogIndex::from_wfcd_json(
            &serde_json::to_vec(&json!([{
                "uniqueName": "/Lotus/Weapons/Grineer/Melee/GhoulSaw", "name": "Ghoulsaw",
                "category": "Melee", "type": "Melee", "masterable": true,
                "components": [
                    {"uniqueName": PART, "name": "Grip", "tradable": true},
                    {"uniqueName": blueprint, "name": "Blueprint", "tradable": true}
                ]
            }]))
            .unwrap(),
        )
        .unwrap(),
    );
    let decode = |payload: &[u8]| {
        InventoryJsonDecoder::default()
            .decode_with_facts(payload)
            .unwrap()
            .1
    };
    let items = json!({"data": [{
        "id": BRATON_ID, "slug": "ghoulsaw_grip", "gameRef": PART,
        "subtypes": ["blueprint", "crafted"], "i18n": {"en": {"name": "Ghoulsaw Grip"}}
    }]});
    let mut order = sell("000000000000000000000001", BRATON_ID, 1);
    order.subtype = Some("blueprint");
    let mut h = world()
        .catalog(catalog)
        .facts(decode(br#"{"LastInventorySync":1,"LongGuns":[{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Fixture"}],"MiscItems":[]}"#))
        .build();
    h.net.script("GET /v2/items", ok(&items.to_string()));
    h.net
        .script("GET /v2/orders/my", ok(&orders_json(&[order])));
    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert_eq!(h.orders()[0].row_id.as_deref(), Some(blueprint.as_str()));
    assert_eq!(h.orders()[0].display_owned, None);
    assert_eq!(h.orders()[0].status, OrderStatus::Unverifiable);

    h.fake.set_game_read(InventoryRead {
        rows: vec![],
        meta: Some(snapshot(SNAPSHOT_TIME)),
        facts: Some(decode(br#"{"LastInventorySync":1,"LongGuns":[{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Fixture"}],"Recipes":[],"PendingRecipes":[]}"#)),
        ..InventoryRead::default()
    });
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert_eq!(h.orders()[0].display_owned, Some(0));
    assert_eq!(h.orders()[0].owned, None);
}
