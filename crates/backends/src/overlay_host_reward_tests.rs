use super::*;

fn ranking_data() -> (PriceTable, Vec<RewardCatalogEntry>) {
    let prices = PriceTable::from_dump_json(
        br#"{
            "Alpha Prime Part":[{"order_type":"sell","median":20.0,"volume":10}],
            "Beta Prime Part":[{"order_type":"sell","median":5.0,"volume":10}],
            "Gamma Prime Part":[{"order_type":"sell","median":20.0,"volume":10}],
            "Delta Prime Part":[{"order_type":"sell","median":30.0,"volume":10}]
        }"#,
        "2026-07-27",
    )
    .unwrap();
    let entries = [
        ("Alpha Prime Part", 15),
        ("Beta Prime Part", 100),
        ("Gamma Prime Part", 45),
        ("Delta Prime Part", 25),
    ]
    .into_iter()
    .map(|(name, ducats)| RewardCatalogEntry {
        name: name.into(),
        ducats,
    })
    .collect();
    (prices, entries)
}

fn ranking_slices(names: &[&str], expected: Option<usize>) -> Slices {
    use runtime::reward_session::{CardSource, RewardCard};
    Slices {
        reward: Arc::new(RewardSlice {
            session: Some(1),
            phase: RewardPhase::Resolved,
            expected_cards: expected,
            interface: Some("full".into()),
            cards: names
                .iter()
                .map(|name| RewardCard {
                    name: (*name).into(),
                    source: CardSource::Ocr,
                    confidence: 1.0,
                    is_local: false,
                })
                .collect(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn reward_projection_ranks_only_complete_trusted_unique_values() {
    let (prices, entries) = ranking_data();
    let mut slices = ranking_slices(&["Alpha Prime Part", "Beta Prime Part"], Some(2));
    let project = |slices: &Slices, entries: &[RewardCatalogEntry]| {
        reward_view(slices, Some(&prices), Some(entries)).unwrap()
    };
    let view = project(&slices, &entries);
    assert_eq!((view.best_platinum, view.best_ducats), (Some(0), Some(1)));

    // Missing one currency suppresses only that comparison.
    let view = project(&slices, &entries[..1]);
    assert_eq!((view.best_platinum, view.best_ducats), (Some(0), None));
    let view = reward_view(&slices, None, Some(&entries)).unwrap();
    assert_eq!((view.best_platinum, view.best_ducats), (None, Some(1)));
    for expected in [None, Some(1), Some(3), Some(5)] {
        Arc::make_mut(&mut slices.reward).expected_cards = expected;
        let view = project(&slices, &entries);
        assert_eq!((view.best_platinum, view.best_ducats), (None, None));
    }
    // A third source card could beat the first two, even though the view draws only two.
    let extra = ranking_slices(
        &["Beta Prime Part", "Gamma Prime Part", "Delta Prime Part"],
        Some(2),
    );
    let view = project(&extra, &entries);
    assert_eq!(view.cards.len(), 2);
    assert_eq!((view.best_platinum, view.best_ducats), (None, None));
    Arc::make_mut(&mut slices.reward).expected_cards = Some(2);
    for confidence in [0.79, f32::NAN, f32::INFINITY, 1.1] {
        Arc::make_mut(&mut slices.reward).cards[1].confidence = confidence;
        let view = project(&slices, &entries);
        assert_eq!((view.best_platinum, view.best_ducats), (None, None));
    }
    let tied = ranking_slices(&["Alpha Prime Part", "Gamma Prime Part"], Some(2));
    let view = project(&tied, &entries);
    assert_eq!((view.best_platinum, view.best_ducats), (None, Some(1)));
    let tied_ducats = [
        RewardCatalogEntry {
            name: "Alpha Prime Part".into(),
            ducats: 15,
        },
        RewardCatalogEntry {
            name: "Beta Prime Part".into(),
            ducats: 15,
        },
    ];
    let complete = ranking_slices(&["Alpha Prime Part", "Beta Prime Part"], Some(2));
    let view = project(&complete, &tied_ducats);
    assert_eq!((view.best_platinum, view.best_ducats), (Some(0), None));
    let one = ranking_slices(&["Alpha Prime Part"], Some(1));
    let view = project(&one, &entries);
    assert_eq!((view.best_platinum, view.best_ducats), (None, None));
}

#[test]
fn manual_reward_ranks_only_complete_validated_scan_layouts() {
    use recognize::reward::RewardObservation;
    let (prices, entries) = ranking_data();
    let cards = |names: &[&str]| {
        names
            .iter()
            .map(|name| RewardObservation::certain(*name))
            .collect()
    };
    let view = manual_reward(
        cards(&["Alpha Prime Part", "Beta Prime Part"]),
        Some(&prices),
        Some(&entries),
    );
    assert_eq!((view.best_platinum, view.best_ducats), (Some(0), Some(1)));
    let view = manual_reward(
        cards(&["Alpha Prime Part", "Gamma Prime Part"]),
        Some(&prices),
        Some(&entries),
    );
    assert_eq!((view.best_platinum, view.best_ducats), (None, Some(1)));
    let view = manual_reward(
        cards(&["Alpha Prime Part", "Beta Prime Part", "Gamma Prime Part"]),
        Some(&prices),
        Some(&entries),
    );
    assert_eq!((view.best_platinum, view.best_ducats), (None, Some(1)));
    let view = manual_reward(
        cards(&[
            "Beta Prime Part",
            "Gamma Prime Part",
            "Delta Prime Part",
            "Alpha Prime Part",
        ]),
        Some(&prices),
        Some(&entries),
    );
    assert_eq!((view.best_platinum, view.best_ducats), (Some(2), Some(0)));
    let mut read = cards(&["Alpha Prime Part", "Beta Prime Part"]);
    read[0].confidence = f32::NAN;
    let view = manual_reward(read, Some(&prices), Some(&entries));
    assert_eq!((view.best_platinum, view.best_ducats), (None, None));
}

#[test]
fn real_runtime_evidence_projects_and_withdraws_on_auto_and_manual_rewards() {
    use recognize::reward::RewardObservation;
    use runtime::access::{AccessIntent, AccessMode, PersistedSetup, Preferences};
    use runtime::collection::{CollectionIntent, CollectionRow, InventoryRead};
    use runtime::fake::FakeBackend;
    use runtime::reward_session::{CardSource, RewardCard};
    use warframe_acquisition::{CatalogIndex, InventoryJsonDecoder};

    const PARENT: &str = "/Lotus/Weapons/Tenno/Melee/Polearms/FixturePrime";
    const BP: &str = "/Lotus/Types/Recipes/Weapons/FixturePrimeBlueprint";
    const BLADE: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/FixturePrimeBlade";
    const HANDLE: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/FixturePrimeHandle";
    let catalog = Arc::new(CatalogIndex::from_wfcd_json(serde_json::json!([
        {"uniqueName":PARENT,"name":"Fixture Prime","category":"Melee","type":"Melee","masterable":true,"components":[
          {"uniqueName":BP,"name":"Blueprint","itemCount":1,"tradable":true,"ducats":45},
          {"uniqueName":BLADE,"name":"Blade","itemCount":2,"tradable":true,"ducats":15},
          {"uniqueName":HANDLE,"name":"Handle","itemCount":1,"tradable":true,"ducats":15}]}
    ]).to_string().as_bytes()).unwrap());
    let source = |blade: serde_json::Value| {
        let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&catalog)
            .decode_with_facts(
                serde_json::json!({"LastInventorySync":1,"Melee":[],"XPInfo":[],
                "MiscItems":[{"ItemType":HANDLE,"ItemCount":1},blade],
                "Recipes":[{"ItemType":BP,"ItemCount":1}],"PendingRecipes":[]})
                .to_string()
                .as_bytes(),
            )
            .unwrap();
        InventoryRead {
            rows: snapshot.entries().iter().map(CollectionRow::from).collect(),
            facts: Some(facts),
            ..Default::default()
        }
    };
    let mut saved = source(serde_json::json!({"ItemType":BLADE,"ItemCount":1}));
    saved.saved_audit_id = Some(17);
    saved.meta = Some(local_store::SnapshotMeta::fake("fixture").unwrap());
    let saved_facts = saved.facts.clone().unwrap();
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_cached_catalog(catalog.clone(), 1)
            .with_saved_read(saved),
    );
    fake.set_saved_facts(Some((17, saved_facts)));
    fake.set_game_read(source(serde_json::json!({"ItemType":BLADE,"ItemCount":1})));
    let runtime = runtime::Runtime::start(fake.backends()).unwrap();
    let wait = |condition: &dyn Fn(&Slices) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let slices = runtime.snapshot().slices;
            if condition(&slices) {
                break slices;
            }
            assert!(Instant::now() < deadline, "runtime fixture timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let saved = wait(&|s| {
        s.collection.overlay_data.catalog.is_some()
            && s.collection.saved_mastery_helper_holdings.is_some()
    });
    let saved_manual = riven::manual_view_for_slices(
        crate::riven_overlay::ManualRead::Reward(
            vec![RewardObservation::certain("Fixture Prime Blade")],
            recognize::Interface::Full,
        ),
        &saved,
    )
    .unwrap()
    .1;
    let ManualView::Reward(saved_manual, _) = saved_manual else {
        panic!("expected manual reward")
    };
    assert!(!saved_manual.cards[0].ownership_verified && saved_manual.cards[0].mastery.is_none());
    runtime.dispatch(CollectionIntent::RefreshInventory);
    let mut slices = wait(&|s| {
        s.collection
            .mastery_helper_holdings
            .as_ref()
            .zip(s.collection.overlay_data.catalog.as_ref())
            .is_some_and(|(h, c)| {
                s.mastery
                    .marks
                    .verified_reward_for(h, c, "Fixture Prime Blade")
                    .is_some()
            })
    });
    Arc::make_mut(&mut slices.reward).session = Some(9);
    Arc::make_mut(&mut slices.reward).phase = RewardPhase::Resolved;
    Arc::make_mut(&mut slices.reward).interface = Some("full".into());
    Arc::make_mut(&mut slices.reward).expected_cards = Some(2);
    Arc::make_mut(&mut slices.reward).cards = vec![
        RewardCard {
            name: "Fixture Prime Blade".into(),
            source: CardSource::Ocr,
            confidence: 1.0,
            is_local: false,
        },
        RewardCard {
            name: "Fixture Prime Blade".into(),
            source: CardSource::Ocr,
            confidence: 0.5,
            is_local: false,
        },
    ];
    let projected = reward_view(&slices, None, None).unwrap();
    assert_eq!(projected.cards[0].owned, 1);
    assert!(projected.cards[0].ownership_verified);
    assert!(matches!(
        projected.cards[0].mastery,
        Some(overlay::MasteryMark::Unmastered {
            missing: true,
            completes: true,
            ..
        })
    ));
    assert!(!projected.cards[1].ownership_verified);
    let manual = riven::manual_view_for_slices(
        crate::riven_overlay::ManualRead::Reward(
            vec![
                RewardObservation::certain("Fixture Prime Blade"),
                RewardObservation::certain("Unread"),
            ],
            recognize::Interface::Full,
        ),
        &slices,
    )
    .unwrap()
    .1;
    let ManualView::Reward(mut manual, _) = manual else {
        panic!("expected manual reward")
    };
    assert_eq!(manual.cards[0].mastery, projected.cards[0].mastery);
    Arc::make_mut(&mut slices.setup).preferences.mastery_marks = false;
    populate_reward_evidence(&mut manual, &slices);
    assert_eq!(manual.cards[0].mastery, None);
    assert!(manual.cards[0].ownership_verified);
    Arc::make_mut(&mut slices.collection).mastery_helper_holdings = None;
    populate_reward_evidence(&mut manual, &slices);
    assert!(!manual.cards[0].ownership_verified && manual.cards[0].mastery.is_none());
    assert!(!reward_view(&slices, None, None).unwrap().cards[0].ownership_verified);

    fake.set_game_read(source(serde_json::json!({"ItemType":BLADE,"ItemCount":2})));
    runtime.dispatch(CollectionIntent::RefreshInventory);
    let mut updated = wait(&|s| {
        s.collection
            .mastery_helper_holdings
            .as_ref()
            .zip(s.collection.overlay_data.catalog.as_ref())
            .is_some_and(|(h, c)| {
                s.mastery
                    .marks
                    .verified_reward_count_for(h, c, "Fixture Prime Blade")
                    == Some(2)
            })
    });
    updated.reward = slices.reward.clone();
    let refreshed = reward_view(&updated, None, None).unwrap();
    assert_eq!(refreshed.session, projected.session);
    assert_eq!(refreshed.cards[0].owned, 2);
    assert!(!refreshed.cards[1].ownership_verified);
    populate_reward_evidence(&mut manual, &updated);
    assert_eq!(manual.cards[0].owned, 2);
    assert!(manual.cards[0].ownership_verified);
    assert!(matches!(
        manual.cards[0].mastery,
        Some(overlay::MasteryMark::Unmastered { missing: false, .. })
    ));

    fake.set_game_read(source(
        serde_json::json!({"ItemType":BLADE,"ItemCount":"invalid"}),
    ));
    runtime.dispatch(CollectionIntent::RefreshInventory);
    let partial = wait(&|s| {
        s.collection
            .mastery_helper_holdings
            .as_ref()
            .is_some_and(|h| h.facts.foundry_count("MiscItems", BLADE) == Some((0, false)))
    });
    assert!(
        partial
            .collection
            .mastery_helper_holdings
            .as_ref()
            .zip(partial.collection.overlay_data.catalog.as_ref())
            .is_some_and(|(h, c)| partial
                .mastery
                .marks
                .verified_reward_for(h, c, "Fixture Prime Blade")
                .is_none())
    );
    populate_reward_evidence(&mut manual, &partial);
    assert!(!manual.cards[0].ownership_verified && manual.cards[0].mastery.is_none());
    fake.fail_inventory(Some(BackendError::Unavailable("fixture".into())));
    runtime.dispatch(CollectionIntent::RefreshInventory);
    let failed = wait(&|s| s.collection.inventory == runtime::collection::RefreshState::Failed);
    assert!(failed.collection.mastery_helper_holdings.is_none());
    fake.fail_inventory(None);
    fake.set_game_read(source(serde_json::json!({"ItemType":BLADE,"ItemCount":1})));
    runtime.dispatch(CollectionIntent::RefreshInventory);
    let restored = wait(&|s| {
        s.collection
            .mastery_helper_holdings
            .as_ref()
            .zip(s.collection.overlay_data.catalog.as_ref())
            .is_some_and(|(h, c)| {
                s.mastery
                    .marks
                    .verified_reward_count_for(h, c, "Fixture Prime Blade")
                    == Some(1)
            })
    });
    populate_reward_evidence(&mut manual, &restored);
    assert!(manual.cards[0].ownership_verified);
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Overlay));
    let downgraded = wait(&|s| {
        s.setup.mode == AccessMode::Overlay && s.collection.mastery_helper_holdings.is_none()
    });
    populate_reward_evidence(&mut manual, &downgraded);
    assert!(!manual.cards[0].ownership_verified && manual.cards[0].mastery.is_none());
    runtime.shutdown();
}
