mod common;

use common::{FakeTransport, ok};
use warframe_market::{Listing, MarketError, MarketItems};

/// The shape of `/v2/items`, verified against the live endpoint. Trimmed from the real payload of
/// 3,838 entries (1.61 MB, measured 2026-08-22); every entry below is a real one, kept whole so
/// the shapes the resolver branches on are the shapes the market actually publishes.
const ITEMS: &str = r#"{"apiVersion":"0.25.0","data":[
    {"id":"54a73e65e779893a797fff33","slug":"braton_prime_blueprint",
     "gameRef":"/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint","tags":["weapon","prime"],
     "ducats":25,"i18n":{"en":{"name":"Braton Prime Blueprint"}}},
    {"id":"54ca39abe7798915c1c11e10","slug":"creeping_bullseye",
     "gameRef":"/Lotus/Upgrades/Mods/Pistol/DualStat/CorruptedCritChanceFireRatePistol",
     "tags":["mod"],"maxRank":5,"i18n":{"en":{"name":"Creeping Bullseye"}}},
    {"id":"5program0000000000000000","slug":"legendary_fusion_core",
     "tags":["fusion core"],"i18n":{"en":{"name":"Legendary Fusion Core"}}},
    {"id":"551085aee77989729e1416d0","slug":"arcane_barrier",
     "gameRef":"/Lotus/Upgrades/CosmeticEnhancers/Defensive/InstantShieldOnDamage",
     "tags":["arcane"],"maxRank":5,"bulkTradable":true,"i18n":{"en":{"name":"Arcane Barrier"}}},
    {"id":"57e91e65c76eb74c087f492f","slug":"ayatan_orta_sculpture",
     "gameRef":"/Lotus/Types/Items/FusionTreasures/OroFusexC","tags":["ayatan_sculpture"],
     "bulkTradable":true,"maxAmberStars":1,"maxCyanStars":3,
     "i18n":{"en":{"name":"Ayatan Orta Sculpture"}}},
    {"id":"54a74454e779892d5e5155ff","slug":"streamline",
     "gameRef":"/Lotus/Upgrades/Mods/Warframe/AvatarAbilityEfficiencyMod",
     "tags":["mod","warframe","rare"],"subtypes":["regular","atragraph"],"maxRank":5,
     "i18n":{"en":{"name":"Streamline"}}},
    {"id":"54a73e65e779893a797ffef1","slug":"braton_prime_set",
     "gameRef":"/Lotus/Weapons/Tenno/Rifle/BratonPrime","tags":["set"],
     "i18n":{"en":{"name":"Braton Prime Set"}}}
],"error":null}"#;

#[test]
fn an_item_id_resolves_to_the_collections_own_identity() {
    let items = MarketItems::from_response(ITEMS.as_bytes()).expect("items parse");

    assert_eq!(
        items.catalog_path("54a73e65e779893a797fff33"),
        Some("/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint")
    );
}

#[test]
fn an_item_with_no_game_reference_resolves_to_nothing() {
    let items = MarketItems::from_response(ITEMS.as_bytes()).expect("items parse");

    assert_eq!(items.catalog_path("5program0000000000000000"), None);
    // It is still known, so its name can be shown on the row.
    assert_eq!(
        items.name("5program0000000000000000"),
        Some("Legendary Fusion Core")
    );
}

#[test]
fn an_unknown_item_id_resolves_to_nothing() {
    let items = MarketItems::from_response(ITEMS.as_bytes()).expect("items parse");

    assert_eq!(items.catalog_path("not-an-item-id"), None);
    assert_eq!(items.name("not-an-item-id"), None);
}

#[test]
fn the_english_name_is_kept_for_display() {
    let items = MarketItems::from_response(ITEMS.as_bytes()).expect("items parse");

    assert_eq!(
        items.name("54ca39abe7798915c1c11e10"),
        Some("Creeping Bullseye")
    );
    assert_eq!(items.len(), 7);
}

#[test]
fn a_malformed_payload_is_rejected() {
    assert_eq!(
        MarketItems::from_response(b"not json").unwrap_err(),
        MarketError::Malformed
    );
}

#[test]
fn fetching_asks_the_items_route() {
    let transport = FakeTransport::new(vec![ok(ITEMS)]);

    let items = MarketItems::fetch(&transport).expect("items fetch");

    assert_eq!(items.len(), 7);
    let seen = transport.seen();
    assert!(seen[0].url.ends_with("/v2/items"), "url: {}", seen[0].url);
    // The item table is public. Sending the credential with it would spend the account's identity
    // on a request that does not need it.
    assert_eq!(seen[0].token, None);
}

#[test]
fn a_plain_collection_row_resolves_to_a_listing_with_no_context() {
    let items = MarketItems::from_response(ITEMS.as_bytes()).expect("items parse");

    assert_eq!(
        items.listing_for("/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint", false),
        Some(Listing {
            item_id: "54a73e65e779893a797fff33",
            rank: None,
            subtype: None,
            per_trade: None,
        })
    );
    assert_eq!(items.listing_for("/Lotus/Types/Nothing", false), None);
}

#[test]
fn the_two_quoted_ranks_are_the_unranked_stack_and_a_maxed_copy() {
    let items = MarketItems::from_response(ITEMS.as_bytes()).expect("items parse");
    const MOD: &str = "/Lotus/Upgrades/Mods/Pistol/DualStat/CorruptedCritChanceFireRatePistol";

    // Still reconciled, still flaggable, still removable: comparability is a different question.
    assert!(items.comparable("54ca39abe7798915c1c11e10"));

    assert_eq!(
        items.listing_for(MOD, false),
        Some(Listing {
            item_id: "54ca39abe7798915c1c11e10",
            rank: Some(0),
            subtype: None,
            per_trade: None,
        })
    );
    assert_eq!(
        items.listing_for(&format!("{MOD}#5"), true),
        Some(Listing {
            item_id: "54ca39abe7798915c1c11e10",
            rank: Some(5),
            subtype: None,
            per_trade: None,
        })
    );
    assert_eq!(items.listing_for(&format!("{MOD}#3"), false), None);
}

#[test]
fn a_relic_row_resolves_to_its_refinement_subtype() {
    const RELIC: &str = r#"{"apiVersion":"0.25.0","data":[
        {"id":"6054dd685221e30057500f63","slug":"axi_a1_relic",
         "gameRef":"/Lotus/Types/Game/Projections/T4VoidProjectionE","tags":["relic","axi"],
         "bulkTradable":true,"subtypes":["intact","exceptional","flawless","radiant"],
         "i18n":{"en":{"name":"Axi A1 Relic"}}}
    ],"error":null}"#;
    let items = MarketItems::from_response(RELIC.as_bytes()).expect("items parse");
    const BASE: &str = "/Lotus/Types/Game/Projections/T4VoidProjectionE";

    // One market entry for four rows: the refinement is what tells them apart.
    assert!(!items.comparable("6054dd685221e30057500f63"));

    assert_eq!(
        items.listing_for(&format!("{BASE}Bronze"), false),
        Some(Listing {
            item_id: "6054dd685221e30057500f63",
            rank: None,
            subtype: Some("intact"),
            per_trade: Some(1),
        })
    );
    assert_eq!(
        items.listing_for(&format!("{BASE}Platinum"), false),
        Some(Listing {
            item_id: "6054dd685221e30057500f63",
            rank: None,
            subtype: Some("radiant"),
            per_trade: Some(1),
        })
    );
    // The base path names no refinement, and a listing has to name one.
    assert_eq!(items.listing_for(BASE, false), None);
    // A suffix that is not a tier is not a refinement this table knows.
    assert_eq!(items.listing_for(&format!("{BASE}Copper"), false), None);
}

#[test]
fn an_arcane_declares_its_rank_and_its_trade_size_together() {
    let items = MarketItems::from_response(ITEMS.as_bytes()).expect("items parse");
    const ARCANE: &str = "/Lotus/Upgrades/CosmeticEnhancers/Defensive/InstantShieldOnDamage";

    assert_eq!(
        items.listing_for(ARCANE, false),
        Some(Listing {
            item_id: "551085aee77989729e1416d0",
            rank: Some(0),
            subtype: None,
            per_trade: Some(1),
        })
    );
    assert_eq!(
        items.listing_for(&format!("{ARCANE}#5"), true),
        Some(Listing {
            item_id: "551085aee77989729e1416d0",
            rank: Some(5),
            subtype: None,
            per_trade: Some(1),
        })
    );
}

#[test]
fn a_sculpture_whose_stars_are_unknown_resolves_to_nothing() {
    let items = MarketItems::from_response(ITEMS.as_bytes()).expect("items parse");

    assert_eq!(
        items.listing_for("/Lotus/Types/Items/FusionTreasures/OroFusexC", false),
        None
    );
}

#[test]
fn a_path_shared_by_subtypes_that_are_not_refinements_resolves_to_nothing() {
    let items = MarketItems::from_response(ITEMS.as_bytes()).expect("items parse");

    assert_eq!(
        items.listing_for(
            "/Lotus/Upgrades/Mods/Warframe/AvatarAbilityEfficiencyMod",
            false
        ),
        None
    );
}

#[test]
fn a_plain_order_names_the_row_of_its_path() {
    let items = MarketItems::from_response(ITEMS.as_bytes()).expect("items parse");

    assert_eq!(
        items.row_of("54a73e65e779893a797fff33", None, None),
        Some("/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint".to_owned())
    );
}

#[test]
fn a_mod_order_names_the_row_of_its_rank() {
    let items = MarketItems::from_response(ITEMS.as_bytes()).expect("items parse");
    const MOD: &str = "/Lotus/Upgrades/Mods/Pistol/DualStat/CorruptedCritChanceFireRatePistol";

    assert_eq!(
        items.row_of("54ca39abe7798915c1c11e10", Some(0), None),
        Some(MOD.to_owned())
    );
    assert_eq!(
        items.row_of("54ca39abe7798915c1c11e10", Some(5), None),
        Some(format!("{MOD}#5"))
    );
    assert_eq!(
        items.row_of("54ca39abe7798915c1c11e10", Some(3), None),
        None
    );
    assert_eq!(items.row_of("54ca39abe7798915c1c11e10", None, None), None);
}

#[test]
fn a_relic_order_names_the_row_of_its_refinement() {
    const RELIC: &str = r#"{"apiVersion":"0.25.0","data":[
        {"id":"6054dd685221e30057500f63","slug":"axi_a1_relic",
         "gameRef":"/Lotus/Types/Game/Projections/T4VoidProjectionE","tags":["relic","axi"],
         "bulkTradable":true,"subtypes":["intact","exceptional","flawless","radiant"],
         "i18n":{"en":{"name":"Axi A1 Relic"}}}
    ],"error":null}"#;
    let items = MarketItems::from_response(RELIC.as_bytes()).expect("items parse");
    const BASE: &str = "/Lotus/Types/Game/Projections/T4VoidProjectionE";

    assert_eq!(
        items.row_of("6054dd685221e30057500f63", None, Some("intact")),
        Some(format!("{BASE}Bronze"))
    );
    assert_eq!(
        items.row_of("6054dd685221e30057500f63", None, Some("radiant")),
        Some(format!("{BASE}Platinum"))
    );
    assert_eq!(items.row_of("6054dd685221e30057500f63", None, None), None);
    assert_eq!(
        items.row_of("6054dd685221e30057500f63", None, Some("gilded")),
        None
    );
}

#[test]
fn an_order_on_a_path_shared_by_subtypes_that_are_not_refinements_names_no_row() {
    let items = MarketItems::from_response(ITEMS.as_bytes()).expect("items parse");

    assert_eq!(
        items.row_of("54a74454e779892d5e5155ff", None, Some("regular")),
        None
    );
}

#[test]
fn what_no_row_can_be_named_for_resolves_to_nothing() {
    let items = MarketItems::from_response(ITEMS.as_bytes()).expect("items parse");

    assert_eq!(items.row_of("57e91e65c76eb74c087f492f", None, None), None);
    assert_eq!(items.row_of("5program0000000000000000", None, None), None);
    assert_eq!(items.row_of("not-an-item-id", None, None), None);
    // A set's path names the built item, and the collection carries only its parts.
    assert_eq!(items.row_of("54a73e65e779893a797ffef1", None, None), None);
    assert_eq!(
        items.row_of("54a73e65e779893a797fff33", Some(2), None),
        None
    );
    assert_eq!(
        items.row_of("54a73e65e779893a797fff33", None, Some("intact")),
        None
    );
}

#[test]
fn selling_requires_unambiguous_non_set_identity_and_exact_rank() {
    let items = MarketItems::from_response(br#"{"data":[
      {"id":"set","gameRef":"/Lotus/Pet","tags":["set"],"i18n":{"en":{"name":"Pet Set"}}},
      {"id":"pet","gameRef":"/Lotus/Pet","i18n":{"en":{"name":"Pet"}}},
      {"id":"mod","gameRef":"/Lotus/Mod","maxRank":10,"i18n":{"en":{"name":"Primed Continuity"}}},
      {"id":"amb1","gameRef":"/Lotus/Amb","i18n":{"en":{"name":"A"}}},
      {"id":"amb2","gameRef":"/Lotus/Amb","subtypes":["regular","atragraph"],"i18n":{"en":{"name":"B"}}}
    ]}"#).unwrap();
    assert_eq!(items.holding_listing("/Lotus/Pet").unwrap().item_id, "pet");
    assert_eq!(items.set_listing("/Lotus/Pet").unwrap().item_id, "set");
    assert!(items.holding_listing("/Lotus/Amb").is_none());
    assert_eq!(items.holding_listing("/Lotus/Mod").unwrap().rank, Some(0));
    assert_eq!(
        items.holding_listing("/Lotus/Mod#10").unwrap().rank,
        Some(10)
    );
    assert_eq!(items.holding_listing("/Lotus/Mod#5").unwrap().rank, Some(5));
    assert_eq!(
        items.holding_listing("/Lotus/Mod#10").unwrap().rank,
        Some(10)
    );
    assert!(items.holding_listing("/Lotus/Mod#11").is_none());
}

#[test]
fn empty_public_table_is_unavailable() {
    let transport = FakeTransport::new(vec![ok("{\"data\":[]}")]);
    assert_eq!(
        MarketItems::fetch(&transport).unwrap_err(),
        MarketError::Malformed
    );
}

#[test]
fn duplicate_and_blank_public_ids_reject_the_table() {
    for body in [
        r#"{"data":[{"id":"same"},{"id":"same","gameRef":"/Lotus/Foo"}]}"#,
        r#"{"data":[{"id":"  "}]}"#,
        r#"{"data":[{"id":""}]}"#,
    ] {
        let transport = FakeTransport::new(vec![ok(body)]);
        assert_eq!(
            MarketItems::fetch(&transport).unwrap_err(),
            MarketError::Malformed
        );
    }
}

#[test]
fn nameless_siblings_do_not_become_selling_identities() {
    let items = MarketItems::from_response(
        br#"{"data":[
      {"id":"named","gameRef":"/Lotus/Foo","i18n":{"en":{"name":"Foo"}}},
      {"id":"nameless","gameRef":"/Lotus/Foo","i18n":{"en":{"name":" "}}},
      {"id":"nameless-set","gameRef":"/Lotus/Set","tags":["set"]},
      {"id":"named-set","gameRef":"/Lotus/Set","tags":["set"],"i18n":{"en":{"name":"Example Set"}}},
      {"id":"retired","i18n":{"en":{"name":"Retired"}}}
    ]}"#,
    )
    .unwrap();
    assert!(items.holding_listing("/Lotus/Foo").is_none());
    assert!(items.set_listing("/Lotus/Set").is_none());
    assert_eq!(items.name("retired"), Some("Retired"));
    assert_eq!(items.catalog_path("retired"), None);
}

const SET_BULK: &str = r#"{"data":[
  {"id":"set","slug":"example_prime_set","gameRef":"/Lotus/Example","tags":["set"],"i18n":{"en":{"name":"Example Prime Set"}}},
  {"id":"bp","slug":"example_prime_blueprint","gameRef":"/Lotus/Bp","i18n":{"en":{"name":"Example Prime Blueprint"}}},
  {"id":"blade","slug":"example_prime_blade","gameRef":"/Lotus/Blade","i18n":{"en":{"name":"Example Prime Blade"}}}
]}"#;
const SET_DETAIL: &str = r#"{"data":{"id":"set","items":[
  {"id":"set","slug":"example_prime_set","gameRef":"/Lotus/Example","setRoot":true,"setParts":["set","bp","blade"],"tradable":true},
  {"id":"bp","slug":"example_prime_blueprint","gameRef":"/Lotus/Bp","setRoot":false,"quantityInSet":1,"tradable":true},
  {"id":"blade","slug":"example_prime_blade","gameRef":"/Lotus/Blade","setRoot":false,"quantityInSet":2,"tradable":true}
]}}"#;

#[test]
fn public_set_detail_validates_root_members_quantities_and_sends_no_credentials() {
    let items = MarketItems::from_response(SET_BULK.as_bytes()).unwrap();
    let transport = FakeTransport::new(vec![ok(SET_DETAIL)]);
    let bundle = items
        .fetch_set(&transport, "set", "example_prime_set")
        .unwrap();
    assert_eq!(
        bundle
            .members
            .iter()
            .map(|m| (m.item_id.as_str(), m.quantity))
            .collect::<Vec<_>>(),
        [("bp", 1), ("blade", 2)]
    );
    let seen = transport.seen();
    assert!(seen[0].url.ends_with("/v2/item/example_prime_set/set"));
    assert!(seen[0].token.is_none() && seen[0].body.is_none());
    assert_eq!(
        items.fetch_set(&transport, "set", "../orders"),
        Err(MarketError::Malformed)
    );
    assert_eq!(transport.seen().len(), 1);
}

#[test]
fn public_set_detail_rejects_missing_or_ambiguous_members_and_bad_quantities() {
    let items = MarketItems::from_response(SET_BULK.as_bytes()).unwrap();
    let original: serde_json::Value = serde_json::from_str(SET_DETAIL).unwrap();
    let mut bad = Vec::new();
    let mut v = original.clone();
    v["data"]["id"] = "wrong".into();
    bad.push(v);
    let mut v = original.clone();
    v["data"]["items"][2]["quantityInSet"] = 0.into();
    bad.push(v);
    let mut v = original.clone();
    v["data"]["items"][2]
        .as_object_mut()
        .unwrap()
        .remove("quantityInSet");
    bad.push(v);
    let mut v = original.clone();
    v["data"]["items"][2]["id"] = "bp".into();
    bad.push(v);
    let mut v = original.clone();
    v["data"]["items"][0]["setParts"] = serde_json::json!(["set", "bp"]);
    bad.push(v);
    let mut v = original.clone();
    v["data"]["items"][2]["gameRef"] = "/Lotus/Wrong".into();
    bad.push(v);
    for v in bad {
        let transport = FakeTransport::new(vec![ok(&v.to_string())]);
        assert_eq!(
            items.fetch_set(&transport, "set", "example_prime_set"),
            Err(MarketError::Malformed)
        );
    }
    let missing = FakeTransport::new(vec![common::status(404)]);
    assert_eq!(
        items.fetch_set(&missing, "set", "example_prime_set"),
        Err(MarketError::Rejected)
    );
    let limited = FakeTransport::new(vec![common::status(429)]);
    assert_eq!(
        items.fetch_set(&limited, "set", "example_prime_set"),
        Err(MarketError::RateLimited)
    );
}

#[test]
fn same_name_and_dimensions_do_not_identify_a_dump_quote() {
    let items = MarketItems::from_response(
        br#"{"data":[
      {"id":"one","gameRef":"/Lotus/One","i18n":{"en":{"name":"Twin"}}},
      {"id":"two","gameRef":"/Lotus/Two","i18n":{"en":{"name":"Twin"}}},
      {"id":"ranked","gameRef":"/Lotus/Ranked","maxRank":10,"i18n":{"en":{"name":"Twin"}}}
    ]}"#,
    )
    .unwrap();
    assert!(!items.quote_identity_is_unique(&items.holding_listing("/Lotus/One").unwrap()));
    assert!(items.quote_identity_is_unique(&items.holding_listing("/Lotus/Ranked#5").unwrap()));
}

#[test]
fn malformed_ranked_relic_and_unmatched_quote_identity_are_rejected() {
    let items = MarketItems::from_response(br#"{"data":[
      {"id":"relic","slug":"relic","gameRef":"/Lotus/Types/Game/Projections/Test","maxRank":5,"subtypes":["intact"],"i18n":{"en":{"name":"Relic"}}},
      {"id":"plain","gameRef":"/Lotus/Plain","i18n":{"en":{"name":"Twin"}}},
      {"id":"ranked","gameRef":"/Lotus/Ranked","maxRank":5,"i18n":{"en":{"name":"Twin"}}}
    ]}"#).unwrap();
    assert!(
        items
            .holding_listing("/Lotus/Types/Game/Projections/TestBronze")
            .is_none()
    );
    assert!(!items.quote_identity_is_unique(&Listing {
        item_id: "ranked",
        rank: None,
        subtype: None,
        per_trade: None
    }));
}

#[test]
fn shared_paths_resolve_only_unique_non_set_holdings() {
    let body = br#"{"data":[
        {"id":"set","gameRef":"/Lotus/A","tags":["set"],"i18n":{"en":{"name":"Bundle"}}},
        {"id":"part","gameRef":"/Lotus/A","i18n":{"en":{"name":"Item"}}},
        {"id":"one","gameRef":"/Lotus/B"},
        {"id":"two","gameRef":"/Lotus/B"},
        {"id":"mod","gameRef":"/Lotus/C","maxRank":5}
    ]}"#;
    let items = MarketItems::from_response(body).unwrap();
    assert_eq!(
        items.listing_for("/Lotus/A", false).unwrap().item_id,
        "part"
    );
    assert!(!items.comparable("set"));
    assert_eq!(items.row_of("set", None, None), None);
    assert_eq!(items.listing_for("/Lotus/B", false), None);
    assert_eq!(items.listing_for("/Lotus/A#1", true), None);
    assert_eq!(items.listing_for("/Lotus/C#6", true), None);
}

#[test]
fn typed_weapon_set_validates_published_blueprint_and_crafted_variants() {
    let bulk = br#"{"data":[
      {"id":"set","slug":"weapon_set","gameRef":"/Lotus/Weapon","tags":["set"],"subtypes":["blueprint","crafted"],"i18n":{"en":{"name":"Weapon Set"}}},
      {"id":"part","slug":"weapon_part","gameRef":"/Lotus/Part","subtypes":["blueprint","crafted"],"i18n":{"en":{"name":"Weapon Part"}}},
      {"id":"bp","slug":"weapon_blueprint","gameRef":"/Lotus/Bp","i18n":{"en":{"name":"Weapon Blueprint"}}}
    ]}"#;
    let details = br#"{"data":{"id":"set","items":[
      {"id":"set","slug":"weapon_set","gameRef":"/Lotus/Weapon","setRoot":true,"setParts":["set","part","bp"],"tradable":true},
      {"id":"part","slug":"weapon_part","gameRef":"/Lotus/Part","quantityInSet":2,"tradable":true},
      {"id":"bp","slug":"weapon_blueprint","gameRef":"/Lotus/Bp","quantityInSet":1,"tradable":true}
    ]}}"#;
    let items = MarketItems::from_response(bulk).unwrap();
    assert!(items.set_listing("/Lotus/Weapon").is_none());
    for variant in ["blueprint", "crafted"] {
        let set = items
            .set_listing_variant("/Lotus/Weapon", Some(variant))
            .unwrap();
        assert_eq!((set.item_id, set.subtype), ("set", Some(variant)));
        let part = items
            .component_listing_variant("/Lotus/Part", variant)
            .unwrap();
        assert_eq!((part.item_id, part.subtype), ("part", Some(variant)));
    }
    assert!(
        items
            .set_listing_variant("/Lotus/Weapon", Some("other"))
            .is_none()
    );
    assert!(
        items
            .component_listing_variant("/Lotus/Part", "other")
            .is_none()
    );
    assert!(items.holding_listing("/Lotus/Part").is_none());
    assert!(items.row_of("part", None, Some("blueprint")).is_none());
    assert_eq!(
        items
            .parse_set_response("set", "weapon_set", details)
            .unwrap()
            .members
            .len(),
        2
    );
    let untyped_root = String::from_utf8(bulk.to_vec()).unwrap().replacen(
        ",\"subtypes\":[\"blueprint\",\"crafted\"]",
        "",
        1,
    );
    let untyped = MarketItems::from_response(untyped_root.as_bytes()).unwrap();
    assert_eq!(
        untyped.parse_set_response("set", "weapon_set", details),
        Err(MarketError::Malformed)
    );
    let invalid = String::from_utf8(details.to_vec())
        .unwrap()
        .replace("\"quantityInSet\":2", "\"quantityInSet\":0");
    assert_eq!(
        items.parse_set_response("set", "weapon_set", invalid.as_bytes()),
        Err(MarketError::Malformed)
    );
    let unsupported = String::from_utf8(bulk.to_vec())
        .unwrap()
        .replace("\"crafted\"", "\"other\"");
    let unsupported = MarketItems::from_response(unsupported.as_bytes()).unwrap();
    assert!(
        unsupported
            .set_listing_variant("/Lotus/Weapon", Some("blueprint"))
            .is_none()
    );
    assert_eq!(
        unsupported.parse_set_response("set", "weapon_set", details),
        Err(MarketError::Malformed)
    );
}

#[test]
fn weapon_component_blueprints_resolve_the_public_blueprint_variant() {
    const PREFIX: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/";
    const CINTA: &str =
        "/Lotus/Types/Recipes/Weapons/WeaponParts/DaxDuviriAsymmetricalLongBowStringBlueprint";
    let body = br#"{"data":[
      {"id":"cinta","slug":"cinta_string_blueprint","gameRef":"/Lotus/Types/Recipes/Weapons/WeaponParts/DaxDuviriAsymmetricalLongBowStringBlueprint","subtypes":["crafted","blueprint"],"i18n":{"en":{"name":"Cinta String Blueprint"}}},
      {"id":"grip","slug":"ghoulsaw_grip","gameRef":"/Lotus/Types/Recipes/Weapons/WeaponParts/GrnGhoulSawHandle","subtypes":["blueprint","crafted"],"i18n":{"en":{"name":"Ghoulsaw Grip"}}}
    ]}"#;
    let items = MarketItems::from_response(body).unwrap();
    let grip = format!("{PREFIX}GrnGhoulSawHandleBlueprint");
    for (path, id) in [(CINTA, "cinta"), (grip.as_str(), "grip")] {
        let holding = items.holding_listing(path).unwrap();
        assert_eq!(
            (holding.item_id, holding.rank, holding.subtype),
            (id, None, Some("blueprint"))
        );
        assert_eq!(items.listing_for(path, false), Some(holding));
        assert_eq!(
            items.row_of(id, None, Some("blueprint")).as_deref(),
            Some(path)
        );
        assert!(items.holding_listing(&format!("{path}#0")).is_none());
        assert!(items.listing_for(&format!("{path}#0"), false).is_none());
        assert!(items.row_of(id, Some(0), Some("blueprint")).is_none());
        assert!(items.row_of(id, None, Some("crafted")).is_none());
        assert!(items.row_of(id, None, None).is_none());
    }
    assert!(
        items
            .holding_listing(&format!("{PREFIX}GrnGhoulSawHandle"))
            .is_none()
    );
}

#[test]
fn component_blueprints_reject_ambiguous_or_unsupported_identities() {
    const PATH: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/PartBlueprint";
    let entry = |id: &str, extra: &str| {
        format!(r#"{{"id":"{id}","gameRef":"{PATH}",{extra}"i18n":{{"en":{{"name":"Part"}}}}}}"#)
    };
    for extra in [
        r#""subtypes":["blueprint","other"],"#,
        r#""subtypes":["blueprint","crafted"],"maxRank":5,"#,
        r#""subtypes":["blueprint","crafted"],"maxAmberStars":1,"#,
        r#""subtypes":["blueprint","crafted"],"tags":["set"],"#,
    ] {
        let items = MarketItems::from_response(
            format!("{{\"data\":[{}]}}", entry("part", extra)).as_bytes(),
        )
        .unwrap();
        assert!(items.holding_listing(PATH).is_none());
        assert!(items.row_of("part", None, Some("blueprint")).is_none());
    }
    let extra = r#""subtypes":["blueprint","crafted"],"#;
    let items = MarketItems::from_response(
        format!(
            "{{\"data\":[{},{}]}}",
            entry("one", extra),
            entry("two", extra)
        )
        .as_bytes(),
    )
    .unwrap();
    assert!(items.holding_listing(PATH).is_none());
    assert!(items.row_of("one", None, Some("blueprint")).is_none());
}

#[test]
fn each_verified_ghoulsaw_alias_round_trips_and_conflicts_are_refused() {
    const PREFIX: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/";
    for (slug, market, held) in [
        (
            "ghoulsaw_blade",
            "GrnGhoulSawBlade",
            "GrnGhoulSawBladeBlueprint",
        ),
        (
            "ghoulsaw_grip",
            "GrnGhoulSawHandle",
            "GrnGhoulSawHandleBlueprint",
        ),
        (
            "ghoulsaw_engine",
            "GrnGhoulSawEngine",
            "GrnGhoulSawEngineBlueprint",
        ),
        (
            "ghoulsaw_chassis",
            "GrnGhoulSawChassis",
            "GrnGhoulSawChassisBlueprint",
        ),
    ] {
        let entry = format!(
            r#"{{"id":"part","slug":"{slug}","gameRef":"{PREFIX}{market}","subtypes":["blueprint","crafted"],"i18n":{{"en":{{"name":"Part"}}}}}}"#
        );
        let held = format!("{PREFIX}{held}");
        let items =
            MarketItems::from_response(format!("{{\"data\":[{entry}]}}").as_bytes()).unwrap();
        assert_eq!(
            items.holding_listing(&held).unwrap().subtype,
            Some("blueprint")
        );
        assert_eq!(
            items.row_of("part", None, Some("blueprint")).as_deref(),
            Some(held.as_str())
        );
        let conflict =
            format!(r#"{{"id":"other","gameRef":"{held}","i18n":{{"en":{{"name":"Other"}}}}}}"#);
        let ambiguous =
            MarketItems::from_response(format!("{{\"data\":[{entry},{conflict}]}}").as_bytes())
                .unwrap();
        assert!(ambiguous.row_of("part", None, Some("blueprint")).is_none());
        let wrong_slug = entry.replace(slug, "unrelated_part");
        let wrong =
            MarketItems::from_response(format!("{{\"data\":[{wrong_slug}]}}").as_bytes()).unwrap();
        assert!(wrong.holding_listing(&held).is_none());
        assert!(wrong.row_of("part", None, Some("blueprint")).is_none());
    }
}

#[test]
fn verified_fish_and_veiled_rivens_round_trip_without_guessing_variants() {
    let body = br#"{"data":[
      {"id":"fish","slug":"kriller","gameRef":"/Lotus/Types/Items/Fish/Solaris/CorpusWarmUncommonFishAItem","tags":["fish"],"subtypes":["basic","adorned","magnificent"],"bulkTradable":true,"i18n":{"en":{"name":"Kriller"}}},
      {"id":"riven","slug":"rifle_riven_mod_veiled","gameRef":"/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare","subtypes":["unrevealed","revealed"],"i18n":{"en":{"name":"Rifle Riven Mod (Veiled)"}}},
      {"id":"companion","slug":"companion_weapon_riven_mod_veiled","subtypes":["unrevealed","revealed"],"i18n":{"en":{"name":"Companion Weapon Riven Mod (Veiled)"}}}
    ]}"#;
    let items = MarketItems::from_response(body).unwrap();
    let fish = "/Lotus/Types/Items/Fish/Solaris/CorpusWarmUncommonFishALargeItem";
    let riven = "/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod";
    let companion = "/Lotus/Upgrades/Mods/Randomized/RawSentinelWeaponRandomMod";
    for (path, id, subtype) in [
        (fish, "fish", "magnificent"),
        (riven, "riven", "unrevealed"),
        (companion, "companion", "unrevealed"),
    ] {
        let listing = items.holding_listing(path).unwrap();
        assert_eq!((listing.item_id, listing.subtype), (id, Some(subtype)));
        assert_eq!(items.listing_for(path, false), Some(listing));
        assert_eq!(items.row_of(id, None, Some(subtype)).as_deref(), Some(path));
        assert!(items.holding_listing(&format!("{path}#0")).is_none());
        assert!(items.row_of(id, Some(0), Some(subtype)).is_none());
    }
    assert!(items.row_of("riven", None, Some("revealed")).is_none());
    assert!(
        items
            .holding_listing("/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare")
            .is_none()
    );
    let bad = String::from_utf8(body.to_vec()).unwrap().replace(
        "\"basic\",\"adorned\",\"magnificent\"",
        "\"basic\",\"other\"",
    );
    assert!(
        MarketItems::from_response(bad.as_bytes())
            .unwrap()
            .holding_listing(fish)
            .is_none()
    );
}

#[test]
fn verified_galvanized_paths_preserve_rank_and_sculptures_remain_unactionable() {
    let body = br#"{"data":[
      {"id":"mod","slug":"galvanized_reflex","gameRef":"/Lotus/Upgrades/Mods/Melee/Expert/WeaponHeavyAttackEfficiencySPSubMod","maxRank":10,"i18n":{"en":{"name":"Galvanized Reflex"}}},
      {"id":"sculpture","slug":"ayatan_orta_sculpture","gameRef":"/Lotus/Types/Items/FusionTreasures/OroFusexC","maxAmberStars":2,"i18n":{"en":{"name":"Ayatan Orta Sculpture"}}},
      {"id":"gem","slug":"cut_zodian","gameRef":"/Lotus/Types/Items/MiscItems/CutZodian","i18n":{"en":{"name":"Zodian"}}}
    ]}"#;
    let items = MarketItems::from_response(body).unwrap();
    let path = "/Lotus/Upgrades/Mods/Melee/Expert/WeaponHeavyAttackEfficiencySPMod";
    assert_eq!(items.catalog_path("mod"), Some(path));
    assert_eq!(
        items.holding_listing(&format!("{path}#5")).unwrap().rank,
        Some(5)
    );
    assert_eq!(
        items.row_of("mod", Some(10), None),
        Some(format!("{path}#10"))
    );
    let sculpture = "/Lotus/Types/Items/FusionTreasures/OroFusexC";
    assert_eq!(
        items.sculpture_for_holding(sculpture),
        Some(("Ayatan Orta Sculpture", "ayatan_orta_sculpture"))
    );
    assert!(items.holding_listing(sculpture).is_none());
    assert!(
        items
            .sculpture_for_holding("/Lotus/Types/Items/MiscItems/CutZodian")
            .is_none()
    );
}

#[test]
fn malformed_and_ambiguous_galvanized_aliases_cannot_claim_a_row() {
    let body = br#"{"data":[
      {"id":"mod","slug":"galvanized_reflex","gameRef":"/Lotus/Upgrades/Mods/Melee/Expert/WeaponHeavyAttackEfficiencySPSubMod","maxRank":10,"i18n":{"en":{"name":"Galvanized Reflex"}}},
      {"id":"other","gameRef":"/Lotus/Upgrades/Mods/Melee/Expert/WeaponHeavyAttackEfficiencySPMod","i18n":{"en":{"name":"Other"}}}
    ]}"#;
    let items = MarketItems::from_response(body).unwrap();
    assert!(!items.comparable("mod"));
    assert!(items.row_of("mod", Some(0), None).is_none());
    let bad = String::from_utf8(body.to_vec())
        .unwrap()
        .replace("\"maxRank\":10", "\"maxRank\":10,\"subtypes\":[\"other\"]");
    let items = MarketItems::from_response(bad.as_bytes()).unwrap();
    assert!(!items.comparable("mod"));
    assert!(items.row_of("mod", Some(0), None).is_none());
}

#[test]
fn deimos_and_duviri_fish_use_tradable_paths_and_raw_ores_are_unchanged() {
    let body = br#"{"data":[
      {"id":"aqua","slug":"aquapulmo","gameRef":"/Lotus/Types/Items/Fish/Deimos/HybridRareAFishItem","subtypes":["basic","adorned","magnificent"],"i18n":{"en":{"name":"Aquapulmo"}}},
      {"id":"namaes","slug":"namaes","gameRef":"/Lotus/Types/Gameplay/Duviri/Resource/Fish/DuviriFishDItem","subtypes":["small"],"i18n":{"en":{"name":"Namaes"}}},
      {"id":"cut","slug":"star_amarast","gameRef":"/Lotus/Types/Items/MiscItems/CutGem","i18n":{"en":{"name":"Star Amarast"}}}
    ]}"#;
    let items = MarketItems::from_response(body).unwrap();
    let aqua = "/Lotus/Types/Items/Fish/Deimos/HybridRareAFishItemMedium";
    let namaes = "/Lotus/Types/Items/Fish/Duviri/DuviriFishDItem";
    assert_eq!(
        items.holding_listing(aqua).unwrap().subtype,
        Some("adorned")
    );
    assert_eq!(
        items.row_of("aqua", None, Some("adorned")).as_deref(),
        Some(aqua)
    );
    assert_eq!(
        items.holding_listing(namaes).unwrap().subtype,
        Some("small")
    );
    assert_eq!(
        items.row_of("namaes", None, Some("small")).as_deref(),
        Some(namaes)
    );
    assert!(
        items
            .holding_listing("/Lotus/Types/Gameplay/Duviri/Resource/Fish/DuviriFishDItem")
            .is_none()
    );
    assert!(
        items
            .holding_listing("/Lotus/Types/Items/MiscItems/RawGem")
            .is_none()
    );
    assert_eq!(
        items
            .holding_listing("/Lotus/Types/Items/MiscItems/CutGem")
            .unwrap()
            .item_id,
        "cut"
    );
}
