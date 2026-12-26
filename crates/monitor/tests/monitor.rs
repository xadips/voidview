//! Process and log events translated to runtime observations.
mod common;

use std::fs;

use common::{World, game_process, health, health_state, syncs};
use runtime_api::{HealthState, KioskEvent, Observation, RewardEvent};

#[test]
fn startup_detection_triggers_once_and_absence_publishes_health() {
    let mut world = World::new();
    let first = world.tick();
    assert_eq!(
        game_process(&first),
        [false],
        "the first look is always reported"
    );
    assert_eq!(health_state(&first), Some(HealthState::Idle));
    assert_eq!(syncs(&first), 0);

    world.start_game(7, 100);
    let found = world.after(1);
    assert_eq!(game_process(&found), [true]);
    assert_eq!(syncs(&found), 1, "attaching asks for one read");
    assert!(
        world.after(1).is_empty(),
        "nothing changed, nothing is sent"
    );

    world.stop_process(7);
    let gone = world.after(1);
    assert_eq!(game_process(&gone), [false]);
    assert_eq!(health_state(&gone), Some(HealthState::Idle));
    assert!(world.after(1).is_empty());
}

#[test]
fn an_absent_game_with_the_launcher_visible_is_reported_distinctly() {
    let mut world = World::new();
    world.start_launcher(3);
    let seen = world.tick();
    assert_eq!(game_process(&seen), [false], "the launcher is not the game");
    assert!(
        health(&seen).unwrap().message.contains("launcher"),
        "{:?}",
        health(&seen)
    );
    assert_eq!(syncs(&seen), 0);

    world.stop_process(3);
    let closed = world.after(1);
    assert!(!health(&closed).unwrap().message.contains("launcher"));
}

#[test]
fn a_complete_appended_line_triggers_once_and_the_cooldown_coalesces() {
    let mut world = World::new();
    let log = world.steam_log();
    world.write(&log, b"0.001 Sys [Info]: boot\n");
    world.start_game(7, 100);
    assert_eq!(syncs(&world.tick()), 1, "attach");

    world.append(&log, b"2.000 Sys [Info]: Hub.lua: Inventory sync done\n");
    assert_eq!(syncs(&world.after(2)), 0, "inside the cooldown");
    world.append(&log, b"10.000 Sys [Info]: Hub.lua: Inventory sync done\n");
    assert_eq!(syncs(&world.after(8)), 0, "still inside it");
    assert_eq!(
        syncs(&world.after(5)),
        1,
        "the cooldown has passed: the two reports go out as one"
    );
    assert_eq!(syncs(&world.after(1)), 0);
    assert_eq!(syncs(&world.after(60)), 0);
}

#[test]
fn only_a_complete_inventory_sync_log_line_triggers_refresh() {
    use monitor::lines::contains_inventory_sync_trigger;
    assert!(contains_inventory_sync_trigger(
        b"123 Inventory sync done\n"
    ));
    assert!(!contains_inventory_sync_trigger(b"123 Inventory sync do"));
    assert!(!contains_inventory_sync_trigger(
        b"authorization request done\n"
    ));
}

#[test]
fn only_a_complete_line_is_a_trigger() {
    let mut world = World::new();
    let log = world.steam_log();
    world.write(&log, b"");
    world.start_game(7, 100);
    world.tick();
    world.advance(20);

    world.append(&log, b"1.000 Sys [Info]: Inventory sync do");
    assert_eq!(syncs(&world.after(20)), 0);
    world.append(&log, b"ne\n");
    assert_eq!(
        syncs(&world.after(1)),
        1,
        "the line completed across two reads"
    );
    world.append(&log, b"2.000 Sys [Info]: authorization request done\n");
    assert_eq!(syncs(&world.after(30)), 0);
}

#[test]
fn a_read_error_is_published_and_independent_of_the_startup_refresh() {
    let mut world = World::new();
    let log = world.steam_log();
    world.write(&log, b"");
    world.start_game(7, 100);
    let attached = world.tick();
    assert_eq!(health_state(&attached), Some(HealthState::Ready));

    // The path now names a directory: it exists but cannot be read as a log.
    fs::remove_file(&log).unwrap();
    fs::create_dir_all(&log).unwrap();
    let failed = world.after(1);
    assert_eq!(health_state(&failed), Some(HealthState::Failed));
    assert_eq!(health(&failed).unwrap().message, "EE.log could not be read");
    assert!(
        world.after(1).is_empty(),
        "a repeated failure is not repeated"
    );

    fs::remove_dir(&log).unwrap();
    world.write(&log, b"");
    assert_eq!(health_state(&world.after(6)), Some(HealthState::Ready));
}

#[test]
fn a_game_that_starts_without_a_log_waits_and_then_reports_it_missing() {
    let mut world = World::new();
    world.start_game(7, 100);
    let waiting = world.tick();
    assert_eq!(
        syncs(&waiting),
        1,
        "the startup refresh does not need the log"
    );
    assert_eq!(health_state(&waiting), Some(HealthState::Idle));
    assert!(
        world
            .after(10)
            .iter()
            .all(|o| !matches!(o, Observation::LogMonitor(_)))
    );
    assert_eq!(health_state(&world.after(25)), Some(HealthState::Degraded));

    let log = world.steam_log();
    world.write(&log, b"");
    assert_eq!(health_state(&world.after(5)), Some(HealthState::Ready));
}

#[test]
fn the_ready_log_monitor_goes_idle_when_the_game_disappears() {
    let mut world = World::new();
    let log = world.steam_log();
    world.write(&log, b"");
    world.start_game(7, 100);
    assert_eq!(health_state(&world.tick()), Some(HealthState::Ready));
    world.stop_process(7);
    assert_eq!(health_state(&world.after(1)), Some(HealthState::Idle));
}

#[test]
fn an_unreadable_process_table_is_not_evidence_that_the_game_exited() {
    let mut world = World::new();
    let log = world.steam_log();
    world.write(&log, b"");
    world.start_game(7, 100);
    world.tick();

    let moved = world.dir.path().join("proc-away");
    fs::rename(&world.proc_root, &moved).unwrap();
    assert!(
        world.after(1).is_empty(),
        "no game-process change and no health change while procfs cannot be read"
    );
    fs::rename(&moved, &world.proc_root).unwrap();
    assert!(world.after(1).is_empty(), "the same process is still there");
}

#[test]
fn a_game_that_is_replaced_without_an_absent_poll_is_a_new_attach() {
    let mut world = World::new();
    let log = world.steam_log();
    world.write(&log, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(
        &log,
        b"1.000 Sys [Info]: InventoryTest.lua: InventoryTest - CurrMode: Selling Prime Parts\n",
    );
    let opened = world.after(1);
    assert!(opened.contains(&Observation::Kiosk {
        event: KioskEvent::Opened,
        at: runtime_api::LogStamp {
            uptime_ms: Some(1000),
            stale_ms: 0,
            ..runtime_api::LogStamp::default()
        },
    }));

    world.stop_process(7);
    world.start_game(9, 200);
    let replaced = world.after(1);
    assert!(replaced.contains(&Observation::GameReplaced));
    assert!(
        replaced.iter().any(|o| matches!(
            o,
            Observation::Kiosk {
                event: KioskEvent::Closed,
                ..
            }
        )),
        "the old process's kiosk is retired"
    );
    assert_eq!(
        game_process(&replaced),
        Vec::<bool>::new(),
        "the game never went away"
    );
    assert_eq!(
        syncs(&replaced),
        0,
        "the cooldown still runs from the last request"
    );
    assert_eq!(
        syncs(&world.after(15)),
        1,
        "the new process is attached like any other"
    );
}

#[test]
fn closing_the_game_closes_what_its_log_left_open() {
    let mut world = World::new();
    let log = world.steam_log();
    world.write(&log, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(
        &log,
        b"1.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n2.000 Sys [Info]: InventoryTest.lua: InventoryTest - CurrMode: Selling Prime Parts\n",
    );
    let open = world.after(1);
    assert!(open.iter().any(|o| matches!(
        o,
        Observation::RewardScreen {
            event: RewardEvent::Opened,
            ..
        }
    )));

    world.stop_process(7);
    let gone = world.after(1);
    assert!(gone.iter().any(|o| matches!(
        o,
        Observation::RewardScreen {
            event: RewardEvent::Closed,
            ..
        }
    )));
    assert!(gone.iter().any(|o| matches!(
        o,
        Observation::Kiosk {
            event: KioskEvent::Closed,
            ..
        }
    )));
}

#[test]
fn session_markers_are_ordered_scrubbed_and_logout_cancels_pending_sync() {
    let mut world = World::new();
    let log = world.steam_log();
    world.write(&log, b"0.001 Sys [Info]: boot\n");
    world.start_game(7, 100);
    world.tick();
    world.append(&log, b"2.000 Chat [Info]: Sys [Info]: Logged in fake\n3.000 Sys [Info]: Logged in synthetic\n4.000 Sys [Info]: Inventory sync done\n5.000 Sys [Info]: Logged out\n");
    let observed = world.after(5);
    let markers: Vec<_> = observed
        .iter()
        .filter(|o| {
            matches!(
                o,
                Observation::AccountLogin
                    | Observation::AccountLogout
                    | Observation::InventoryVerificationRequired
            )
        })
        .collect();
    assert_eq!(
        markers,
        [
            &Observation::AccountLogin,
            &Observation::InventoryVerificationRequired,
            &Observation::AccountLogout
        ]
    );
    assert_eq!(syncs(&world.after(30)), 0);
}
