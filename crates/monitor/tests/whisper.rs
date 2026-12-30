//! Private synthetic log records exercise the log paths without personal data.
mod common;
use common::World;
use runtime_api::Observation;

fn count(events: &[Observation]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, Observation::WhisperTab { .. }))
        .count()
}

#[test]
fn new_tab_alerts_once_across_sources_and_does_not_expose_the_identifier() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"1.000 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"10.000 Sys [Info]: ChatRedux::AddTab: Adding tab with channel name: FSyntheticPlayer to index 4\\n\"\n");
    let events = world.after(1);
    assert_eq!(count(&events), 1);
    assert!(!format!("{events:?}").contains("SyntheticPlayer"));
    world.append(&ee, b"10.000 Sys [Info]: ChatRedux::AddTab: Adding tab with channel name: FSyntheticPlayer to index 4\n11.000 Sys [Info]: ChatRedux::AddTab: Adding tab with channel name: FAnotherPlayer to index 5\n");
    assert_eq!(count(&world.after(1)), 1);
}

#[test]
fn attaching_does_not_replay_old_tabs() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"1.000 Sys [Info]: ChatRedux::AddTab: Adding tab with channel name: FSyntheticPlayer to index 4\n");
    world.write(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"1.000 Sys [Info]: ChatRedux::AddTab: Adding tab with channel name: FAnotherPlayer to index 5\\n\"\n");
    world.start_game(7, 100);
    assert_eq!(count(&world.tick()), 0);
}

#[test]
fn windows_local_appdata_crlf_alerts_without_replaying_or_exposing_names() {
    let mut world = World::with(|config| {
        let local = config.home.join("AppData/Local");
        config.env = monitor::discovery::Env::new().with("LOCALAPPDATA", local.to_string_lossy());
    });
    let log = world.home.join("AppData/Local/Warframe/EE.log");
    world.write(&log, b"1.000 Sys [Info]: ChatRedux::AddTab: Adding tab with channel name: FOldFixture to index 4\r\n");
    world.start_game(7, 100);
    assert_eq!(count(&world.tick()), 0);
    world.append(&log, b"10.000 Sys [Info]: ChatRedux::AddTab: Adding tab with channel name: FNewFixture to index 5\r\n");
    let events = world.after(1);
    assert_eq!(count(&events), 1);
    assert!(!format!("{events:?}").contains("Fixture"));
    world.append(&log, b"10.000 Sys [Info]: ChatRedux::AddTab: Adding tab with channel name: FNewFixture to index 5\r\n");
    assert_eq!(count(&world.after(1)), 0);
}
