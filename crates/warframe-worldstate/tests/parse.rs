//! The parser on the scrubbed live fixture and on synthetic edge cases.

use serde_json::{Value, json};
use warframe_worldstate::{
    ArchimedeaKind, ChallengeKind, ParseError, Worldstate, cycles::CycleKind, parse,
};

const FIXTURE: &[u8] = include_bytes!("fixtures/worldstate.json");

fn fixture() -> Worldstate {
    parse(FIXTURE).expect("the fixture parses")
}

fn with(mut base: Value, key: &str, value: Value) -> Vec<u8> {
    base[key] = value;
    serde_json::to_vec(&base).expect("json")
}

fn bare() -> Value {
    json!({ "Time": 1_794_941_225 })
}

fn ts(ms: i64) -> Value {
    json!({ "$date": { "$numberLong": ms.to_string() } })
}

#[test]
fn the_fixture_has_no_player_made_text_or_dropped_sections() {
    let text = std::str::from_utf8(FIXTURE).expect("utf8");
    for banned in [
        "FeaturedGuilds",
        "\"Tmp\"",
        "Twitter",
        "\"Events\"",
        "\"Goals\"",
    ] {
        assert!(!text.contains(banned), "{banned} is in the fixture");
    }
}

#[test]
fn the_fixture_parses_without_skipping_anything() {
    let state = fixture();
    assert_eq!(state.time_s, 1_794_941_225);
    assert_eq!(state.skipped, 0);
    assert_eq!(state.bounty_end_ms, Some(1_794_944_265_656));
}

#[test]
fn sortie_and_archon_hunt_resolve_names() {
    let state = fixture();
    let sortie = state.sortie.expect("sortie");
    assert_eq!(sortie.boss, "Kela De Thaym");
    assert_eq!(sortie.faction.as_deref(), Some("Grineer"));
    assert_eq!(sortie.window.activation_ms, 1_794_934_800_000);
    assert_eq!(sortie.window.expiry_ms, 1_795_021_200_000);
    assert_eq!(sortie.missions.len(), 3);
    assert_eq!(sortie.missions[0].mission_type, "Assault");
    assert_eq!(sortie.missions[0].node, "Taveuni (Kuva Fortress)");
    assert_eq!(
        sortie.missions[0].modifier.as_deref(),
        Some("Enemy Physical Enhancement: Puncture")
    );
    assert_eq!(sortie.missions[1].mission_type, "Mobile Defense");
    assert_eq!(sortie.missions[1].node, "Oro (Earth)");

    let hunt = state.archon_hunt.expect("archon hunt");
    assert_eq!(hunt.boss, "Archon Nira");
    assert_eq!(hunt.window.expiry_ms, 1_795_392_000_000);
    assert_eq!(hunt.missions.len(), 3);
    assert_eq!(hunt.missions[0].mission_type, "Sabotage");
    assert!(hunt.missions.iter().all(|m| m.modifier.is_none()));
}

#[test]
fn the_circuit_lists_warframes_and_weapons() {
    let circuit = fixture().circuit.expect("circuit");
    assert_eq!(circuit.warframes, ["Gara", "Khora", "Revenant"]);
    assert_eq!(circuit.weapons, ["Bo", "Latron", "Furis", "Furax", "Strun"]);
    assert_eq!(circuit.window.expiry_ms, 1_795_392_000_000);
}

#[test]
fn archimedea_has_both_kinds() {
    let state = fixture();
    let kinds: Vec<_> = state.archimedea.iter().map(|a| a.kind).collect();
    assert_eq!(kinds, [ArchimedeaKind::Temporal, ArchimedeaKind::Deep]);
    let deep = &state.archimedea[1];
    assert_eq!(deep.missions.len(), 3);
    assert_eq!(deep.missions[0].faction, "Man in the Wall");
    assert_eq!(deep.missions[0].mission_type, "Disruption");
    assert_eq!(deep.missions[0].deviation, "Double Trouble");
    // Normal risk first, then the harder difficulty's extra one.
    let risks: Vec<_> = deep.missions[0]
        .risks
        .iter()
        .map(|r| (r.name.as_str(), r.hard))
        .collect();
    assert_eq!(risks, [("Point Blank", false), ("Quicksand", true)]);
    assert_eq!(
        deep.modifiers,
        [
            "Infected Wounds",
            "Range Debuff",
            "Anti Guard",
            "Aoe Debuff"
        ]
    );
}

#[test]
fn baro_and_the_resurgence_vendor() {
    let state = fixture();
    let baro = state.baro.expect("baro");
    assert_eq!(baro.name, "Baro Ki'Teer");
    assert_eq!(baro.location, "Strata Relay (Earth)");
    assert_eq!(baro.window.activation_ms, 1_795_788_000_000);
    assert_eq!(baro.window.expiry_ms, 1_795_960_800_000);
    assert_eq!(baro.item_count, 0);
    let varzia = state.resurgence.expect("resurgence");
    assert_eq!(varzia.name, "Varzia");
    assert_eq!(varzia.location, "Maroo's Bazaar (Mars)");
    assert_eq!(varzia.window.expiry_ms, 1_795_719_600_000);
    assert_eq!(varzia.item_count, 5);
}

#[test]
fn nightwave_challenges_get_readable_names() {
    let wave = fixture().nightwave.expect("nightwave");
    assert_eq!(wave.season, 18);
    assert_eq!(wave.name, "Intermission 16");
    let daily: Vec<_> = wave
        .challenges
        .iter()
        .filter(|c| c.kind == ChallengeKind::Daily)
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(
        daily,
        [
            "Donate Leverian",
            "Transmute Mods",
            "Complete Mission Primary"
        ]
    );
    let elite: Vec<_> = wave
        .challenges
        .iter()
        .filter(|c| c.kind == ChallengeKind::Elite)
        .map(|c| c.name.as_str())
        .collect();
    assert!(elite.contains(&"Kill Thumper"), "{elite:?}");
    assert!(
        wave.challenges
            .iter()
            .any(|c| c.kind == ChallengeKind::Weekly && c.name == "Complete Missions 15")
    );
}

#[test]
fn darvos_deal_and_alerts() {
    let state = fixture();
    let deal = &state.daily_deals[0];
    assert_eq!(deal.item, "Trapper");
    assert_eq!(
        (deal.original_price, deal.sale_price, deal.discount_percent),
        (300, 180, 40)
    );
    assert_eq!((deal.total, deal.sold), (150, 54));
    assert_eq!(deal.window.expiry_ms, 1_794_992_400_000);
    assert_eq!(state.alerts.len(), 2);
    let alert = &state.alerts[0];
    assert_eq!(alert.mission_type, "Interception");
    assert_eq!(alert.faction, "Grineer");
    assert_eq!((alert.min_level, alert.max_level), (20, 30));
    assert_eq!(alert.reward.credits, 10_000);
    assert_eq!(alert.reward.items, ["Utility Unlocker"]);
    assert_eq!(state.alerts[1].reward.items, ["Weapon Utility Unlocker x2"]);
}

#[test]
fn invasions_cover_factions_and_outbreaks() {
    let state = fixture();
    assert_eq!(state.invasions.len(), 14);
    let versus = &state.invasions[1];
    assert_eq!(
        (
            versus.attacker.faction.as_str(),
            versus.defender.faction.as_str()
        ),
        ("Grineer", "Corpus")
    );
    assert!(!versus.vs_infestation && !versus.completed);
    assert!((versus.completion_percent - (1.0 - 24_824.0 / 36_000.0) * 50.0).abs() < 1e-9);
    assert_eq!(versus.attacker.reward.items, ["Chem Component x3"]);
    assert_eq!(
        versus.attacker.reward.item_paths,
        ["/Lotus/Types/Items/Research/ChemComponent"]
    );
    assert_eq!(versus.defender.reward.items, ["Energy Component x3"]);
    let outbreak = state
        .invasions
        .iter()
        .find(|i| i.vs_infestation && !i.completed)
        .expect("outbreak");
    assert_eq!(outbreak.attacker.faction, "Infested");
    assert!(
        outbreak.attacker.reward.is_empty(),
        "an outbreak's attacker side pays nothing"
    );
    assert!(!outbreak.defender.reward.is_empty());
    assert!(state.invasions.iter().any(|i| i.completed));
}

#[test]
fn fissures_include_steel_path_and_railjack_storms() {
    let state = fixture();
    assert_eq!(state.fissures.len(), 24 + 12);
    assert!(
        state
            .fissures
            .windows(2)
            .all(|w| (w[0].tier_num, w[0].window.expiry_ms)
                <= (w[1].tier_num, w[1].window.expiry_ms))
    );
    assert_eq!(state.fissures.iter().filter(|f| f.storm).count(), 12);
    let steel = state
        .fissures
        .iter()
        .find(|f| f.hard && !f.storm)
        .expect("a steel path fissure");
    assert!((1..=6).contains(&steel.tier_num));
    assert!(["Lith", "Meso", "Neo", "Axi", "Requiem", "Omnia"].contains(&steel.tier.as_str()));
    let neo = state
        .fissures
        .iter()
        .find(|f| f.node == "Hydron (Sedna)" || f.tier == "Neo")
        .expect("a neo fissure");
    assert!(!neo.mission_type.is_empty());
    // A storm has no MissionType: the node table supplies one.
    let storm = state.fissures.iter().find(|f| f.storm).expect("storm");
    assert!(!storm.mission_type.is_empty() && !storm.node.starts_with("CrewBattleNode"));
}

#[test]
fn every_mission_node_in_the_fixture_resolves_to_a_name() {
    let state = fixture();
    let mut nodes: Vec<&str> = Vec::new();
    nodes.extend(
        state
            .sortie
            .iter()
            .flat_map(|s| s.missions.iter().map(|m| m.node.as_str())),
    );
    nodes.extend(
        state
            .archon_hunt
            .iter()
            .flat_map(|s| s.missions.iter().map(|m| m.node.as_str())),
    );
    nodes.extend(state.alerts.iter().map(|a| a.node.as_str()));
    nodes.extend(state.invasions.iter().map(|i| i.node.as_str()));
    nodes.extend(state.fissures.iter().map(|f| f.node.as_str()));
    assert!(!nodes.is_empty());
    for node in nodes {
        assert!(node.contains('('), "unresolved node {node}");
    }
}

#[test]
fn cycles_from_the_fixture_match_the_reference_values() {
    let state = fixture();
    let now = state.time_s * 1000;
    let cycles = state.cycles(now);
    let by = |kind| cycles.iter().find(|c| c.kind == kind).expect("cycle");
    assert_eq!(by(CycleKind::Earth).phase.label(), "day");
    assert_eq!(by(CycleKind::Cetus).phase.label(), "night");
    assert_eq!(by(CycleKind::Cetus).expiry_ms, 1_794_944_220_000);
    assert_eq!(by(CycleKind::CambionDrift).phase.label(), "vome");
    assert_eq!(by(CycleKind::Zariman).phase.label(), "grineer");
    assert_eq!(by(CycleKind::OrbVallis).phase.label(), "cold");
    assert_eq!(by(CycleKind::Duviri).phase.label(), "joy");
}

// ---------------------------------------------------------------------------------------------
// Synthetic edge cases.

#[test]
fn a_body_that_is_not_a_worldstate_is_an_error() {
    assert!(matches!(
        parse(b"<html>Just a moment...</html>"),
        Err(ParseError::Json(_))
    ));
    assert_eq!(parse(b"[1,2]"), Err(ParseError::NotAnObject));
    assert_eq!(parse(b"{}"), Err(ParseError::MissingTime));
    assert_eq!(parse(br#"{"Time":"soon"}"#), Err(ParseError::MissingTime));
    assert!(matches!(parse(b""), Err(ParseError::Json(_))));
}

#[test]
fn a_bare_payload_is_an_empty_worldstate() {
    let state = parse(&serde_json::to_vec(&bare()).expect("json")).expect("parses");
    assert_eq!(state.time_s, 1_794_941_225);
    assert_eq!(state.skipped, 0);
    assert!(state.sortie.is_none() && state.baro.is_none() && state.nightwave.is_none());
    assert!(state.fissures.is_empty() && state.invasions.is_empty() && state.alerts.is_empty());
    assert_eq!(state.bounty_end_ms, None);
    // Without the bounty expiry only the formula cycles that need nothing else remain.
    assert_eq!(state.cycles(0).len(), 3);
}

#[test]
fn time_may_be_a_string_or_a_float() {
    assert_eq!(
        parse(br#"{"Time":"1794941225"}"#).expect("string").time_s,
        1_794_941_225
    );
    assert_eq!(
        parse(br#"{"Time":1794941225.9}"#).expect("float").time_s,
        1_794_941_225
    );
}

#[test]
fn timestamps_accept_every_shape_of_number_long() {
    let entry = |activation: Value, expiry: Value| {
        json!({
            "Activation": activation, "Expiry": expiry,
            "Boss": "SORTIE_BOSS_VOR", "Variants": [],
        })
    };
    let body = with(
        bare(),
        "Sorties",
        json!([entry(
            json!({"$date": {"$numberLong": "1000"}}),
            json!({"$date": {"$numberLong": 2000}})
        )]),
    );
    let sortie = parse(&body).expect("parses").sortie.expect("sortie");
    assert_eq!(
        (sortie.window.activation_ms, sortie.window.expiry_ms),
        (1000, 2000)
    );
    let body = with(
        bare(),
        "Sorties",
        json!([entry(json!({"$date": 3000}), json!(4000))]),
    );
    let sortie = parse(&body).expect("parses").sortie.expect("sortie");
    assert_eq!(
        (sortie.window.activation_ms, sortie.window.expiry_ms),
        (3000, 4000)
    );
}

#[test]
fn one_bad_entry_is_skipped_and_counted() {
    let good = json!({
        "Activation": ts(1000), "Expiry": ts(2000), "Node": "SolNode24",
        "MissionType": "MT_SURVIVAL", "Modifier": "VoidT2",
    });
    let no_expiry = json!({ "Activation": ts(1000), "Node": "SolNode24", "Modifier": "VoidT1" });
    let wrong_shape = json!({ "Activation": "yesterday", "Expiry": ts(2000), "Node": "SolNode24", "Modifier": "VoidT1" });
    let not_an_object = json!(7);
    let body = with(
        bare(),
        "ActiveMissions",
        json!([no_expiry, good, wrong_shape, not_an_object]),
    );
    let state = parse(&body).expect("parses");
    assert_eq!(state.fissures.len(), 1);
    assert_eq!(state.fissures[0].tier, "Meso");
    assert_eq!(state.fissures[0].mission_type, "Survival");
    assert_eq!(state.skipped, 3);
}

#[test]
fn a_section_of_the_wrong_type_is_counted_once_and_does_not_fail_the_rest() {
    let mut body = bare();
    body["Invasions"] = json!({ "oops": true });
    body["Alerts"] = json!(null);
    body["Sorties"] = json!("none");
    body["SeasonInfo"] = json!([1]);
    let state = parse(&serde_json::to_vec(&body).expect("json")).expect("parses");
    assert_eq!(state.skipped, 3); // Invasions, Sorties, SeasonInfo; the null section is just absent
    assert!(state.invasions.is_empty() && state.alerts.is_empty());
}

#[test]
fn unknown_keys_and_ids_are_ignored_and_fall_back_to_the_raw_id() {
    let mut body = bare();
    body["BrandNewSection"] = json!([{ "Anything": 1 }]);
    body["Sorties"] = json!([{
        "Activation": ts(1000), "Expiry": ts(2000), "Boss": "SORTIE_BOSS_FUTURE_BOSS", "Extra": 1,
        "Variants": [{ "missionType": "MT_NEW_THING", "modifierType": "SORTIE_MODIFIER_NEW_RULE", "node": "SolNode424242", "tileset": "x" }],
    }]);
    let state = parse(&serde_json::to_vec(&body).expect("json")).expect("parses");
    assert_eq!(state.skipped, 0);
    let sortie = state.sortie.expect("sortie");
    assert_eq!(sortie.boss, "Future Boss");
    assert_eq!(sortie.faction, None);
    assert_eq!(sortie.missions[0].mission_type, "New Thing");
    assert_eq!(sortie.missions[0].modifier.as_deref(), Some("New Rule"));
    assert_eq!(sortie.missions[0].node, "SolNode424242");
}

#[test]
fn the_older_circuit_key_and_a_missing_window_are_handled() {
    let old = json!([{ "Activation": ts(1), "Expiry": ts(2), "EndlessXpChoices": [{ "Category": "EXC_NORMAL", "Choices": ["Ash"] }] }]);
    let circuit = parse(&with(bare(), "EndlessXpSchedule", old))
        .expect("parses")
        .circuit
        .expect("circuit");
    assert_eq!(circuit.warframes, ["Ash"]);
    assert!(circuit.weapons.is_empty());
    let no_window = json!([{ "CategoryChoices": [] }]);
    let state = parse(&with(bare(), "EndlessXpSchedule", no_window)).expect("parses");
    assert!(state.circuit.is_none());
    assert_eq!(state.skipped, 1);
}

#[test]
fn an_unknown_conquest_type_is_ignored_without_counting() {
    let conquests =
        json!([{ "Activation": ts(1), "Expiry": ts(2), "Type": "CT_FUTURE", "Missions": [] }]);
    let state = parse(&with(bare(), "Conquests", conquests)).expect("parses");
    assert!(state.archimedea.is_empty());
    assert_eq!(state.skipped, 0);
}

#[test]
fn the_first_valid_trader_wins_and_a_missing_manifest_is_zero_items() {
    let traders = json!([
        { "Node": "EarthHUB" },
        { "Activation": ts(10), "Expiry": ts(20), "Character": "Baro'Ki Teel", "Node": "EarthHUB" },
        { "Activation": ts(30), "Expiry": ts(40), "Character": "Someone Else", "Node": "MercuryHUB" },
    ]);
    let state = parse(&with(bare(), "VoidTraders", traders)).expect("parses");
    let baro = state.baro.expect("baro");
    assert_eq!((baro.window.activation_ms, baro.window.expiry_ms), (10, 20));
    assert_eq!(baro.item_count, 0);
    assert_eq!(state.skipped, 1);
}

#[test]
fn an_invasion_with_an_empty_array_reward_pays_nothing_and_a_zero_goal_is_safe() {
    let invasion = json!([{
        "Activation": ts(5), "Faction": "FC_INFESTATION", "DefenderFaction": "FC_GRINEER", "Node": "SolNode24",
        "Count": 0, "Goal": 0, "Completed": false, "AttackerReward": [], "DefenderReward": {"credits": 5000},
    }]);
    let state = parse(&with(bare(), "Invasions", invasion)).expect("parses");
    let parsed = &state.invasions[0];
    assert_eq!(parsed.completion_percent, 0.0);
    assert!(parsed.attacker.reward.is_empty());
    assert_eq!(parsed.defender.reward.credits, 5000);
}

#[test]
fn the_unknown_nightwave_tag_falls_back_to_the_season_number() {
    let season = json!({ "Activation": ts(1), "Expiry": ts(2), "AffiliationTag": "", "Season": 3, "ActiveChallenges": [
        { "Daily": true, "Activation": ts(1), "Expiry": ts(2), "Challenge": "/Lotus/Types/Challenges/Seasons/Daily/SeasonDailyKillEnemies" },
        { "Activation": ts(1), "Challenge": "/x/NoExpiry" },
    ]});
    let wave = parse(&with(bare(), "SeasonInfo", season))
        .expect("parses")
        .nightwave
        .expect("wave");
    assert_eq!(wave.name, "Season 3");
    assert_eq!(wave.challenges.len(), 1);
    assert_eq!(wave.challenges[0].name, "Kill Enemies");
}
