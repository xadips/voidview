//! What the log's reward and kiosk lines become as observations, with their stamps and the
//! staleness rule, driven through the engine over a temp home.

mod common;

use common::{NOW_HEADER, STALE_HEADER, World, ee_log, set_mtime};
use runtime_api::{KioskEvent, LogStamp, Observation, PlayerKey, RewardEvent};

const RELIC_A: &str =
    "Resource load completed (/Lotus/Types/Game/Projections/T1VoidProjectionStyanaxPrimeDBronze)";
const RELIC_B: &str =
    "Resource load completed (/Lotus/Types/Game/Projections/T1VoidProjectionGyrePrimeDBronze)";

fn attached(world: &mut World) -> std::path::PathBuf {
    let log = world.steam_log();
    world.write(&log, b"0.001 Sys [Info]: boot\n");
    world.start_game(7, 100);
    world.tick();
    log
}

fn rewards(observations: &[Observation]) -> Vec<(RewardEvent, LogStamp)> {
    observations
        .iter()
        .filter_map(|observation| match observation {
            Observation::RewardScreen { event, at } => Some((event.clone(), *at)),
            _ => None,
        })
        .collect()
}

fn kiosk(observations: &[Observation]) -> Vec<(KioskEvent, LogStamp)> {
    observations
        .iter()
        .filter_map(|observation| match observation {
            Observation::Kiosk { event, at } => Some((*event, *at)),
            _ => None,
        })
        .collect()
}

#[test]
fn an_online_reward_screen_becomes_ordered_events_with_uptime_stamps() {
    let mut world = World::new();
    let log = attached(&mut world);
    world.append(
        &log,
        format!(
            "100.000 Sys [Info]: {RELIC_A}\n101.000 Sys [Info]: {RELIC_B}\n\
             190.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n\
             190.100 Sys [Info]: VoidProjections: Client got reward info from de1e7ed00000000000000005\n\
             190.200 Sys [Info]: VoidProjections: de1e7ed00000000000000006 gets reward /Lotus/StoreItems/Types/Recipes/Weapons/WeaponParts/PrimeDaikyuUpperLimb\n\
             190.200 Sys [Info]: VoidProjections: Client got reward info from de1e7ed00000000000000006\n\
             190.300 Sys [Info]: VoidProjections: Client has reward info for all players now\n\
             190.400 Script [Info]: ProjectionRewardChoice.lua: Missing icon data!\n\
             190.400 Script [Info]: ProjectionRewardChoice.lua: Missing icon data!\n\
             190.500 Script [Info]: ProjectionsCountdown.lua: Initialize timer nil\t15\n\
             205.500 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down\n"
        )
        .as_bytes(),
    );
    let events = rewards(&world.after(1));
    let kinds: Vec<_> = events.iter().map(|(event, _)| event.clone()).collect();
    assert_eq!(kinds.len(), 7, "{kinds:?}");
    assert!(
        matches!(&kinds[0], RewardEvent::RelicsLoaded { relic_paths } if relic_paths.len() == 2)
    );
    assert_eq!(kinds[1], RewardEvent::Opened);
    assert_eq!(
        kinds[2],
        RewardEvent::ResponderReceived {
            player: PlayerKey::new("de1e7ed00000000000000005"),
            is_local: false
        }
    );
    assert!(matches!(
        &kinds[3],
        RewardEvent::ResponderReceived { is_local: true, .. }
    ));
    assert!(matches!(
        &kinds[4],
        RewardEvent::ResponsesComplete { responders, screen_order, local_player: Some(local), .. }
            if responders.len() == 2 && screen_order[0] == *local && local.as_str().ends_with('6')
    ));
    assert_eq!(
        kinds[5],
        RewardEvent::Choices {
            expected_choices: 2,
            local_reward_path: Some(
                "/Lotus/StoreItems/Types/Recipes/Weapons/WeaponParts/PrimeDaikyuUpperLimb".into()
            )
        }
    );
    assert_eq!(kinds[6], RewardEvent::Closed);
    assert_eq!(
        events[1].1.uptime_ms,
        Some(190_000),
        "the stamp is the line's own uptime"
    );
    assert_eq!(events[6].1.uptime_ms, Some(205_500));
    // One flush: everything was read at one instant, so the oldest line is as stale as the span.
    assert_eq!(
        events[0].1.stale_ms, 104_500,
        "the second relic line, 104.5 s before the last line"
    );
}

#[test]
fn player_keys_are_never_printed_by_debug() {
    let key = PlayerKey::new("de1e7ed00000000000000005");
    assert!(!format!("{key:?}").contains("de1e7ed"));
    let event = RewardEvent::ResponderExpected { player: key };
    assert!(!format!("{event:?}").contains("de1e7ed"));
}

#[test]
fn a_reward_trigger_older_than_its_screen_is_dropped() {
    let mut world = World::new();
    let log = attached(&mut world);
    world.append(
        &log,
        b"1000.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n\
          1000.100 Sys [Info]: VoidProjections: Client got reward info from de1e7ed00000000000000005\n\
          1000.200 Sys [Info]: VoidProjections: Client got reward info from de1e7ed00000000000000006\n\
          1000.300 Sys [Info]: VoidProjections: Client has reward info for all players now\n\
          1000.400 Script [Info]: ProjectionRewardChoice.lua: Missing icon data!\n\
          1000.400 Script [Info]: ProjectionRewardChoice.lua: Missing icon data!\n\
          1000.500 Script [Info]: ProjectionsCountdown.lua: Initialize timer nil\t15\n\
          1015.500 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down\n\
          1100.000 Sys [Info]: a much later line the flush carried along\n",
    );
    let events = rewards(&world.after(1));
    let kinds: Vec<_> = events.into_iter().map(|(event, _)| event).collect();
    assert_eq!(
        kinds,
        [RewardEvent::Closed],
        "everything that needed the screen to be up is dropped; the close is not"
    );
}

#[test]
fn a_trigger_inside_the_staleness_limit_is_kept() {
    let mut world = World::new();
    let log = attached(&mut world);
    world.append(
        &log,
        b"1000.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n\
          1007.500 Sys [Info]: something else the flush carried\n",
    );
    let kinds: Vec<_> = rewards(&world.after(1))
        .into_iter()
        .map(|(event, _)| event)
        .collect();
    assert_eq!(kinds, [RewardEvent::Opened]);
}

#[test]
fn a_later_flush_that_trails_the_game_clock_is_judged_against_the_best_drift() {
    let mut world = World::new();
    let log = attached(&mut world);
    // Uptime 1000 read at once, 1 s old: drift established.
    world.append(&log, b"1000.000 Sys [Info]: heartbeat\n");
    world.after(1);
    // The next line is from uptime 1010 but is read 50 s after the first: the file was held.
    world.append(
        &log,
        b"1010.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n",
    );
    let events = rewards(&world.after(50));
    assert!(
        events.is_empty(),
        "40 s late: its screen is gone, got {events:?}"
    );
}

#[test]
fn the_kiosk_opens_populates_and_closes() {
    let mut world = World::new();
    let log = attached(&mut world);
    world.append(
        &log,
        b"10.000 Script [Info]: InventoryTest.lua: InventoryTest - CurrMode: Selling Prime Parts\n\
          10.100 Script [Info]: InventoryTest.lua: PopulateGrid()\n\
          12.000 Script [Info]: InventoryTest.lua: DBG: HudVis 0\n",
    );
    let events = kiosk(&world.after(1));
    assert_eq!(
        events.iter().map(|(event, _)| *event).collect::<Vec<_>>(),
        [
            KioskEvent::Opened,
            KioskEvent::GridPopulated,
            KioskEvent::Closed
        ]
    );
    assert_eq!(events[2].1.uptime_ms, Some(12_000));
}

#[test]
fn a_kiosk_already_open_when_the_monitor_attaches_is_adopted() {
    let mut world = World::new();
    let log = world.steam_log();
    world.write(
        &log,
        b"10.000 Script [Info]: InventoryTest.lua: InventoryTest - CurrMode: Selling Prime Parts\n\
          11.000 Script [Info]: unrelated chatter\n",
    );
    set_mtime(&log, -5);
    world.start_game(7, 100);
    let attach = world.tick();
    assert_eq!(
        kiosk(&attach)
            .iter()
            .map(|(event, _)| *event)
            .collect::<Vec<_>>(),
        [KioskEvent::Opened]
    );

    world.append(
        &log,
        b"20.000 Script [Info]: InventoryTest.lua: DBG: HudVis 0\n",
    );
    assert_eq!(
        kiosk(&world.after(1))
            .iter()
            .map(|(event, _)| *event)
            .collect::<Vec<_>>(),
        [KioskEvent::Closed],
        "the adopted visit can end"
    );
}

#[test]
fn a_kiosk_open_in_a_log_from_before_this_session_is_not_adopted() {
    let mut world = World::new();
    let log = world.steam_log();
    world.write(
        &log,
        b"10.000 Script [Info]: InventoryTest.lua: InventoryTest - CurrMode: Selling Prime Parts\n",
    );
    set_mtime(&log, -3600);
    world.start_game(7, 100);
    assert!(kiosk(&world.tick()).is_empty());
}

#[test]
fn a_rotated_log_closes_what_the_old_one_left_open() {
    let mut world = World::new();
    let log = attached(&mut world);
    world.append(
        &log,
        b"10.000 Script [Info]: InventoryTest.lua: InventoryTest - CurrMode: Selling Prime Parts\n",
    );
    assert_eq!(kiosk(&world.after(1)).len(), 1);

    std::fs::rename(&log, log.with_file_name("EE.prev.log")).unwrap();
    world.write(
        &log,
        format!(
            "0.028 Sys [Diag]: Current time: x [UTC: {}]\n",
            "Sat Aug 22 02:03:00 2026"
        )
        .as_bytes(),
    );
    let rotated = world.after(1);
    assert_eq!(
        kiosk(&rotated)
            .iter()
            .map(|(event, _)| *event)
            .collect::<Vec<_>>(),
        [KioskEvent::Closed]
    );
}

#[test]
fn crlf_logs_are_read_like_lf_logs() {
    let mut world = World::new();
    let log = attached(&mut world);
    world.append(
        &log,
        b"10.000 Script [Info]: InventoryTest.lua: InventoryTest - CurrMode: Selling Prime Parts\r\n\
          12.000 Script [Info]: InventoryTest.lua: DBG: HudVis 0\r\n",
    );
    assert_eq!(kiosk(&world.after(1)).len(), 2);
}

#[test]
fn bytes_that_are_not_utf8_do_not_stop_the_tail() {
    let mut world = World::new();
    let log = attached(&mut world);
    world.append(&log, b"1.000 Sys [Info]: caf\xe9 \xff\xfe\n");
    world.append(
        &log,
        b"10.000 Script [Info]: InventoryTest.lua: InventoryTest - CurrMode: Selling Prime Parts\n",
    );
    assert_eq!(kiosk(&world.after(1)).len(), 1);
}

#[test]
fn a_reward_sequence_before_an_in_batch_restart_is_dropped() {
    let mut world = World::new();
    let log = attached(&mut world);
    world.append(
        &log,
        format!(
            "100.000 Sys [Info]: {RELIC_A}\n\
             101.000 Sys [Info]: {RELIC_B}\n\
             190.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n\
             190.100 Sys [Info]: VoidProjections: Client got reward info from de1e7ed00000000000000005\n\
             190.200 Sys [Info]: VoidProjections: Client got reward info from de1e7ed00000000000000006\n\
             190.300 Sys [Info]: VoidProjections: Client has reward info for all players now\n\
             190.400 Script [Info]: ProjectionRewardChoice.lua: Missing icon data!\n\
             190.400 Script [Info]: ProjectionRewardChoice.lua: Missing icon data!\n\
             190.500 Script [Info]: ProjectionsCountdown.lua: Initialize timer nil\t15\n\
             0.028 Sys [Diag]: Current time: {NOW_HEADER} {NOW_HEADER}\n\
             1.000 Sys [Info]: Cache warmed\n\
             2.000 Sys [Info]: Heartbeat\n"
        )
        .as_bytes(),
    );
    let events = rewards(&world.after(1));
    assert!(
        events.is_empty(),
        "no reward observation from the pre-restart session may emit, got {events:?}"
    );

    world.append(
        &log,
        b"10.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n",
    );
    let next = rewards(&world.after(1));
    assert_eq!(
        next.into_iter().map(|(event, _)| event).collect::<Vec<_>>(),
        [RewardEvent::Opened],
        "the restarted session opens its own reward screen cleanly"
    );
}

#[test]
fn an_earlier_sessions_kiosk_open_before_a_new_session_start_is_not_adopted() {
    let mut world = World::new();
    let log = world.steam_log();
    let mut bytes = ee_log(
        STALE_HEADER,
        &[(
            10.0,
            "InventoryTest.lua: InventoryTest - CurrMode: Selling Prime Parts",
        )],
    );
    bytes.extend_from_slice(&ee_log(NOW_HEADER, &[(1.0, "Cache warmed")]));
    world.write(&log, &bytes);
    set_mtime(&log, -5);
    world.start_game(7, 100);
    let attach = world.tick();
    assert!(
        kiosk(&attach).is_empty(),
        "an earlier session's kiosk open must not be adopted after a new session start, got {attach:?}"
    );
}

#[test]
fn a_kiosk_opened_in_the_current_session_after_an_earlier_one_is_adopted() {
    let mut world = World::new();
    let log = world.steam_log();
    let mut bytes = ee_log(
        STALE_HEADER,
        &[(
            10.0,
            "InventoryTest.lua: InventoryTest - CurrMode: Selling Prime Parts",
        )],
    );
    bytes.extend_from_slice(&ee_log(
        NOW_HEADER,
        &[(
            5.0,
            "InventoryTest.lua: InventoryTest - CurrMode: Selling Prime Parts",
        )],
    ));
    world.write(&log, &bytes);
    set_mtime(&log, -5);
    world.start_game(7, 100);
    let attach = world.tick();
    assert_eq!(
        kiosk(&attach)
            .iter()
            .map(|(event, _)| *event)
            .collect::<Vec<_>>(),
        [KioskEvent::Opened]
    );
}
