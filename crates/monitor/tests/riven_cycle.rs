//! Fake log sources exercise candidate events without exposing their contents.
mod common;
use common::World;
use runtime_api::{LogSource, Observation};

fn cues(items: &[Observation]) -> Vec<LogSource> {
    items
        .iter()
        .filter_map(|item| match item {
            Observation::RivenCycle { at } => Some(at.source),
            _ => None,
        })
        .collect()
}

#[test]
fn proton_candidate_wins_over_its_delayed_ee_copy_and_does_not_carry_text() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"10.000 Sys [Info]: Created /Lotus/Interface/OmegaRerollSelection.swf private-fixture-sentinel\\n\"\n");
    let events = world.after(1);
    assert_eq!(cues(&events), [LogSource::ProtonDebugStr]);
    assert!(!format!("{events:?}").contains("private-fixture-sentinel"));
    world.append(&ee, b"10.000 Sys [Info]: Created /Lotus/Interface/OmegaRerollSelection.swf private-fixture-sentinel\n");
    assert!(cues(&world.after(15)).is_empty());
}

#[test]
fn fresh_distinct_ee_marker_survives_an_earlier_proton_cue() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"10.000 Sys [Info]: Are you sure you want to cycle\\n\"\n");
    assert_eq!(cues(&world.after(1)), [LogSource::ProtonDebugStr]);
    world.append(&ee, b"10.000 Sys [Info]: Are you sure you want to cycle\n11.000 Sys [Info]: Created /Lotus/Interface/OmegaRerollSelection.swf\n");
    let events = world.after(1);
    assert_eq!(cues(&events), [LogSource::EeLog]);
    assert!(events.iter().any(|event| matches!(event,
        Observation::RivenCycle { at } if at.uptime_ms == Some(11_000)
    )));
}

#[test]
fn simultaneous_matching_copies_prefer_proton_without_dropping_other_markers() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"10.000 Sys [Info]: Are you sure you want to cycle\\n\"\n");
    world.append(&ee, b"10.000 Sys [Info]: Are you sure you want to cycle\n11.000 Sys [Info]: Cycle Riven into current selection?\n");
    let events = world.after(1);
    assert_eq!(cues(&events), [LogSource::ProtonDebugStr, LogSource::EeLog]);
}

#[test]
fn many_long_proton_candidates_keep_order_and_suppress_matching_ee_copy() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    let padding = "private-fixture-sentinel".repeat(48);
    for time in 1..=16 {
        world.append(&proton, format!("0638:0648:warn:debugstr:OutputDebugStringA \"{time}.000 Sys [Info]: Are you sure you want to cycle {padding}\\n\"\n").as_bytes());
    }
    world.append(&ee, b"16.000 Sys [Info]: Are you sure you want to cycle\n17.000 Sys [Info]: Cycle Riven into current selection?\n");
    let events = world.after(1);
    let expected: Vec<_> = std::iter::repeat_n(LogSource::ProtonDebugStr, 16)
        .chain([LogSource::EeLog])
        .collect();
    assert_eq!(cues(&events), expected);
    assert!(!format!("{events:?}").contains("private-fixture-sentinel"));
}

#[test]
fn riven_alignment_work_is_bounded_per_poll() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"513.000 Sys [Info]: Are you sure you want to cycle\\n\"\n");
    for time in 1..=513 {
        world.append(
            &ee,
            format!("{time}.000 Sys [Info]: Are you sure you want to cycle\n").as_bytes(),
        );
    }
    let events = world.after(1);
    assert_eq!(cues(&events), vec![LogSource::EeLog; 513]);
}

#[test]
fn repeating_the_same_marker_at_another_uptime_is_a_distinct_event() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"10.000 Sys [Info]: Are you sure you want to cycle\\n\"\n");
    assert_eq!(cues(&world.after(1)), [LogSource::ProtonDebugStr]);
    world.append(&ee, b"11.000 Sys [Info]: Are you sure you want to cycle\n");
    assert_eq!(cues(&world.after(1)), [LogSource::EeLog]);
}

#[test]
fn no_candidate_or_only_an_unrelated_line_emits_nothing() {
    let mut world = World::new();
    let ee = world.steam_log();
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"1.000 Sys [Info]: unrelated\n");
    assert!(cues(&world.after(1)).is_empty());
    world.append(&ee, b"2.000 Sys [Info]: Are you sure you want to cycle\n");
    assert_eq!(cues(&world.after(1)), [LogSource::EeLog]);
}

#[test]
fn an_uptime_restart_discards_old_proton_cues_and_uses_the_new_ee_line() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"500.000 Sys [Info]: heartbeat\n");
    world.after(1);
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"500.001 Sys [Info]: Created /Lotus/Interface/OmegaRerollSelection.swf\\n\"\n");
    world.append(
        &ee,
        b"1.000 Sys [Info]: Created /Lotus/Interface/OmegaRerollSelection.swf\n",
    );
    assert_eq!(cues(&world.after(1)), [LogSource::EeLog]);
}
