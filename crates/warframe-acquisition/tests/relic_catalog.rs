use warframe_acquisition::RelicRewardIndex;

#[test]
fn loaded_projection_paths_resolve_to_sorted_unique_reward_names() {
    let relics = RelicRewardIndex::from_wfcd_json(
        br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/TestABronze","rewards":[
            {"item":{"name":" Perigale Prime Receiver "}},
            {"item":{"name":"Forma Blueprint"}},
            {"item":{"name":" "}}
          ]},
          {"uniqueName":"/Lotus/Types/Game/Projections/TestBBronze","rewards":[
            {"item":{"name":"Perigale Prime Receiver"}},
            {"item":{"name":"Burston Prime Receiver"}}
          ]}
        ]"#,
    )
    .unwrap();

    let paths = [
        "/Lotus/Types/Game/Projections/TestBBronze".into(),
        "/Lotus/Unknown".into(),
        "/Lotus/Types/Game/Projections/TestABronze".into(),
        "/Lotus/Types/Game/Projections/TestBBronze".into(),
    ];
    assert_eq!(
        relics.reward_names_for_projection_paths(&paths),
        [
            "Burston Prime Receiver",
            "Forma Blueprint",
            "Perigale Prime Receiver"
        ]
    );
}

#[test]
fn unrelated_projection_paths_produce_no_candidates() {
    let relics = RelicRewardIndex::from_wfcd_json(br#"[]"#).unwrap();
    assert!(
        relics
            .reward_names_for_projection_paths(&["/Lotus/Unknown".into()])
            .is_empty()
    );
}

#[test]
fn drop_tables_preserve_missing_fields_and_rounded_chances() {
    let index = RelicRewardIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Types/Game/Projections/TestBronze","name":"Lith T1 Intact","vaulted":false,"rewards":[
        {"chance":25.33,"item":{"name":"Part A"}}, {"item":{"name":"Part B"}}
      ]}
    ]"#).unwrap();
    let table = &index.tables()[0];
    assert_eq!(table.name, "Lith T1 Intact");
    assert_eq!(table.vaulted, Some(false));
    assert_eq!(table.rewards[0].chance_percent, Some(25.33));
    assert_eq!(table.rewards[1].chance_percent, None);
}

#[test]
fn artwork_accepts_only_safe_filenames_and_preserves_absence() {
    let names = [
        Some("Relic Lith.png"),
        Some("../secret"),
        Some(".."),
        Some("."),
        Some("a\\b.png"),
        Some("x?y.png"),
        None,
    ];
    let source: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, image)| {
            serde_json::json!({
                "uniqueName": format!("/Lotus/Types/Game/Projections/Test{i}"),
                "name": format!("Lith T{i} Intact"),
                "imageName": image,
                "rewards": []
            })
        })
        .collect();
    let index = RelicRewardIndex::from_wfcd_json(&serde_json::to_vec(&source).unwrap()).unwrap();
    assert_eq!(
        index.tables()[0].image_name.as_deref(),
        Some("Relic Lith.png")
    );
    assert!(
        index.tables()[1..]
            .iter()
            .all(|table| table.image_name.is_none())
    );
}

#[test]
fn conflicting_reward_identity_is_not_exposed() {
    let source = br#"[{"uniqueName":"/Lotus/Types/Game/Projections/TestBronze","name":"Lith T1 Intact","rewards":[{"item":{"name":"Same","uniqueName":"/Lotus/Items/A"},"rarity":"COMMON","count":1},{"item":{"name":"Same","uniqueName":"/Lotus/Items/B"},"rarity":"RARE","count":1}]}]"#;
    let index = RelicRewardIndex::from_wfcd_json(source).unwrap();
    assert_eq!(
        index.reward_evidence("/Lotus/Types/Game/Projections/TestBronze", "Same"),
        None
    );
}
