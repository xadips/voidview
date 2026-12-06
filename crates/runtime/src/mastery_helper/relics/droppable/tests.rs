use super::*;

const CHASSIS: &str = "/Lotus/Types/Recipes/TestPrimeChassisComponent";
const FRAME_BP: &str = "/Lotus/Types/Recipes/TestPrimeBlueprint";
const BLADE: &str = "/Lotus/Types/Recipes/TestGunPrimeBlade";
const GUN_BP: &str = "/Lotus/Types/Recipes/TestGunPrimeBlueprint";
const PLAIN: &str = "/Lotus/Types/Recipes/PlainGunBarrel";

fn catalog(extra: &[serde_json::Value]) -> CatalogIndex {
    let mut items = serde_json::json!([
      {"uniqueName":"/Lotus/Powersuits/Test/TestPrime","name":"Test Prime","type":"Warframe","category":"Warframes","masterable":true,"components":[
        {"uniqueName":FRAME_BP,"name":"Blueprint","tradable":true,"ducats":45},
        {"uniqueName":CHASSIS,"name":"Chassis","tradable":true,"ducats":15}]},
      {"uniqueName":"/Lotus/Weapons/TestGunPrime","name":"Test Gun Prime","type":"Rifle","category":"Primary","masterable":true,"components":[
        {"uniqueName":GUN_BP,"name":"Blueprint","tradable":true,"ducats":45},
        {"uniqueName":BLADE,"name":"Blade","itemCount":2,"tradable":true,"ducats":15}]},
      {"uniqueName":"/Lotus/Weapons/PlainGun","name":"Plain Gun","type":"Rifle","category":"Primary","masterable":true,"components":[
        {"uniqueName":PLAIN,"name":"Barrel","tradable":true}]}
    ]);
    items.as_array_mut().unwrap().extend(extra.iter().cloned());
    CatalogIndex::from_wfcd_json(items.to_string().as_bytes()).unwrap()
}

fn index(rewards: &str) -> RelicRewardIndex {
    RelicRewardIndex::from_wfcd_json(
        format!(
            r#"[
          {{"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","rewards":[{rewards}]}},
          {{"uniqueName":"/Lotus/Types/Game/Projections/Eterna","name":"Requiem Eterna Relic","rewards":[
            {{"chance":100,"item":{{"name":"Plain Gun Barrel"}}}}]}}
        ]"#
        )
        .as_bytes(),
    )
    .unwrap()
}

#[test]
fn prime_parts_and_blueprints_drop_but_requiem_forma_and_unknown_rewards_do_not() {
    let catalog = catalog(&[]);
    let index = index(
        r#"{"chance":20,"item":{"name":"Test Prime Chassis Blueprint"}},
           {"chance":20,"item":{"name":"Test Prime Blueprint"}},
           {"chance":20,"item":{"name":"Test Gun Prime Blade"}},
           {"chance":20,"item":{"name":"2X Forma Blueprint"}},
           {"chance":20,"item":{"name":"Unidentified Reward"}}"#,
    );
    let set = droppable(&catalog, Some(&index));
    assert_eq!(
        set.iter().map(String::as_str).collect::<Vec<_>>(),
        [BLADE, FRAME_BP, CHASSIS],
        "the Blueprint reward maps onto the catalogue's Component slot and the main blueprint drops"
    );
    assert!(!set.contains(PLAIN), "a Requiem table never contributes");
    assert!(
        !set.contains(GUN_BP),
        "a blueprint no relic lists is not droppable"
    );
    assert_eq!(
        droppable_rewards(&catalog, Some(&index))[CHASSIS],
        "Test Prime Chassis Blueprint"
    );
}

#[test]
fn ambiguous_names_are_not_droppable() {
    let catalog = catalog(&[serde_json::json!({
        "uniqueName":"/Lotus/Types/Other", "name":"Test Prime Chassis Blueprint"
    })]);
    let index = index(
        r#"{"chance":50,"item":{"name":"Test Prime Chassis Blueprint"}},
           {"chance":50,"item":{"name":"Test Gun Prime Blade"}}"#,
    );
    let set = droppable(&catalog, Some(&index));
    assert!(!set.contains(CHASSIS) && !set.contains("/Lotus/Types/Other"));
    assert!(set.contains(BLADE));
}

#[test]
fn zero_chance_and_conflicting_duplicate_tables_are_ignored() {
    let catalog = catalog(&[]);
    let zero = index(r#"{"chance":0,"item":{"name":"Test Gun Prime Blade"}}"#);
    assert!(droppable(&catalog, Some(&zero)).is_empty());
    let conflicting = RelicRewardIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","rewards":[{"chance":100,"item":{"name":"Test Gun Prime Blade"}}]},
      {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","rewards":[{"chance":100,"item":{"name":"Test Prime Blueprint"}}]}
    ]"#).unwrap();
    assert!(droppable(&catalog, Some(&conflicting)).is_empty());
}

#[test]
fn pinned_index_wins_and_catalogue_tables_are_the_fallback() {
    let catalog = catalog(&[
        serde_json::json!({"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","type":"Relic","category":"Relics","rewards":[
            {"chance":100,"item":{"name":"Test Gun Prime Blade"}}]}),
        serde_json::json!({"uniqueName":"/Lotus/Types/Game/Projections/NewBronze","name":"Axi C12 Intact","type":"Relic","category":"Relics","rewards":[
            {"chance":100,"item":{"name":"Test Prime Blueprint"}}]}),
    ]);
    let pinned = index(r#"{"chance":100,"item":{"name":"Test Prime Chassis Blueprint"}}"#);
    let set = droppable(&catalog, Some(&pinned));
    assert!(set.contains(CHASSIS), "the pinned table for A1 Intact wins");
    assert!(
        !set.contains(BLADE),
        "the catalogue copy of a pinned relic is ignored"
    );
    assert!(
        set.contains(FRAME_BP),
        "a relic the index lacks falls back to the catalogue"
    );
    assert_eq!(
        droppable(&catalog, None)
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [BLADE, FRAME_BP]
    );
    assert!(droppable(&CatalogIndex::from_wfcd_json(b"[]").unwrap(), None).is_empty());
}

#[test]
fn ownership_never_changes_the_set_and_canonical_paths_are_exposed() {
    use crate::collection::{CollectionRow, RelicHoldings};
    let catalog = catalog(&[]);
    let index = index(r#"{"chance":100,"item":{"name":"Test Prime Chassis Blueprint"}}"#);
    let before = droppable(&catalog, Some(&index));
    let held = RelicHoldings {
        absence_known: true,
        rows: vec![CollectionRow {
            id: "/Lotus/Types/Game/Projections/A1Bronze".into(),
            quantity: 4,
            ..Default::default()
        }]
        .into(),
    };
    let routes = super::super::query(&catalog, Some(&index), Some(&held));
    assert_eq!(droppable(&catalog, Some(&index)), before);
    assert_eq!(
        super::super::canonical_path(&catalog, "/Lotus/Types/Recipes/TestPrimeChassisBlueprint"),
        CHASSIS
    );
    assert_eq!(
        routes
            .for_item(&catalog, "/Lotus/Types/Recipes/TestPrimeChassisBlueprint")
            .len(),
        1
    );
    assert!(routes.for_item(&catalog, "/Lotus/Unrelated").is_empty());
}
