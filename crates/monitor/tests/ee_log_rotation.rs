//! Log replacement and rotation must not replay lines from before the current session.

mod common;

use common::{NOW, NOW_HEADER, STALE_HEADER, World, ee_log, set_mtime, syncs};
use monitor::lines::{rotation_keep_from, session_start_utc, stale_prefix_end};
use runtime_api::{Observation, RewardEvent};

const STYANAX_RELIC: &str =
    "Resource load completed (/Lotus/Types/Game/Projections/T1VoidProjectionStyanaxPrimeDBronze)";
const GYRE_RELIC: &str =
    "Resource load completed (/Lotus/Types/Game/Projections/T1VoidProjectionGyrePrimeDBronze)";
const INVENTORY_SYNC: &str = "Hub.lua: Inventory sync done";
const REWARD_SCREEN: &str = "VoidProjections: OpenVoidProjectionRewardScreenRMI";

/// Attach to `first` at `NOW`, then let `next` (another prefix) become the newest log 20 s later:
/// far enough past the refresh cooldown that a replayed inventory marker alone decides whether a
/// sync is reported. Returns the observations of the flip.
fn flip_to(world: &mut World, first: Vec<u8>, next: Vec<u8>) -> Vec<Observation> {
    let first_path = world.steam_log();
    let next_path = world.wine_log();
    world.write(&first_path, &first);
    set_mtime(&first_path, -100);
    world.start_game(3_469_115, 100);
    let attached = world.tick();
    assert_eq!(syncs(&attached), 1);
    world.write(&next_path, &next);
    set_mtime(&next_path, 10);
    world.after(20)
}

fn reward_events(observations: &[Observation]) -> Vec<&RewardEvent> {
    observations
        .iter()
        .filter_map(|observation| match observation {
            Observation::RewardScreen { event, .. } => Some(event),
            _ => None,
        })
        .collect()
}

#[test]
fn a_prefix_flip_to_a_stale_ee_log_replays_nothing() {
    let mut world = World::new();
    let flipped = flip_to(
        &mut world,
        ee_log(STALE_HEADER, &[(1.0, "Cache warmed")]),
        ee_log(
            STALE_HEADER,
            &[
                (10.0, STYANAX_RELIC),
                (11.0, GYRE_RELIC),
                (20.6, INVENTORY_SYNC),
                (182.1, REWARD_SCREEN),
            ],
        ),
    );

    assert!(
        reward_events(&flipped).is_empty(),
        "a log from a session that ended hours before the process was attached must not emit \
         reward events, got {flipped:?}"
    );
    assert_eq!(
        syncs(&flipped),
        0,
        "an inventory marker replayed from a stale log must not request a read"
    );
    assert!(
        world.after(1).is_empty(),
        "and the stale file is not drained piecemeal"
    );
}

#[test]
fn a_replacement_ee_log_from_the_live_session_still_flows() {
    let mut world = World::new();
    let flipped = flip_to(
        &mut world,
        ee_log(NOW_HEADER, &[(1.0, "Cache warmed")]),
        ee_log(
            NOW_HEADER,
            &[
                (10.0, STYANAX_RELIC),
                (11.0, GYRE_RELIC),
                (20.6, INVENTORY_SYNC),
                (182.1, REWARD_SCREEN),
            ],
        ),
    );

    assert!(matches!(
        reward_events(&flipped).first(),
        Some(RewardEvent::RelicsLoaded { .. })
    ));
    assert_eq!(
        syncs(&flipped),
        1,
        "a live inventory marker still requests a read"
    );
}

#[test]
fn a_long_session_log_keeps_only_its_recent_lines() {
    let mut world = World::new();
    let eleven_hours = 39_600.0;
    let flipped = flip_to(
        &mut world,
        ee_log(STALE_HEADER, &[(1.0, "Cache warmed")]),
        ee_log(
            STALE_HEADER,
            &[
                (100.0, STYANAX_RELIC),
                (eleven_hours, INVENTORY_SYNC),
                (eleven_hours + 0.5, GYRE_RELIC),
            ],
        ),
    );

    // The first relic load is eleven hours stale and must not reach the reward machine; the one
    // survivor leaves the pool below the baseline threshold of two.
    assert!(
        reward_events(&flipped).is_empty(),
        "only the fresh tail of a long session may emit events, got {flipped:?}"
    );
    assert_eq!(
        syncs(&flipped),
        1,
        "the kept tail carries a live inventory marker"
    );
}

#[test]
fn stale_prefix_ends_at_the_first_line_reaching_the_floor() {
    let session = 1_000_000_u64;
    let bytes = b"10.000 Sys [Info]: first\n\
                  20.000 Sys [Info]: second\n\
                  bare tail without an uptime\n\
                  40.000 Sys [Info]: fourth\n\
                  50.000 Sys [Info]: unterminated"[..]
        .to_vec();
    let offset_of = |needle: &[u8]| {
        bytes
            .windows(needle.len())
            .position(|window| window == needle)
            .unwrap()
    };

    assert_eq!(stale_prefix_end(&bytes, session, session), Some(0));
    assert_eq!(
        stale_prefix_end(&bytes, session, session + 25),
        Some(offset_of(b"40.000"))
    );
    assert_eq!(
        stale_prefix_end(&bytes, session, session + 45),
        Some(offset_of(b"50.000"))
    );
    assert_eq!(stale_prefix_end(&bytes, session, session + 100), None);
}

#[test]
fn session_start_reads_the_utc_clock_line() {
    let header = b"0.028 Sys [Diag]: Current time: Sat Aug 22 05:01:50 2026 \
                   [UTC: Sat Aug 22 02:01:50 2026]\n"[..]
        .to_vec();
    assert_eq!(session_start_utc(&header), Some(NOW));

    let january = b"0.031 Sys [Diag]: Current time: Mon Jan 02 10:04:05 2023 \
                    [UTC: Mon Jan 02 08:04:05 2023]"[..]
        .to_vec();
    assert_eq!(session_start_utc(&january), Some(1_672_646_645));

    assert_eq!(
        session_start_utc(b"[UTC: Mon Jan  2 08:04:05 2023]"),
        session_start_utc(b"[UTC: Mon Jan 2 08:04:05 2023]")
    );
    assert_eq!(session_start_utc(b"[UTC: Mon Feb 30 08:04:05 2023]"), None);

    assert_eq!(session_start_utc(b"no clock line at all"), None);
    assert_eq!(session_start_utc(b"[UTC: Sat Xyz 22 02:01:50 2026]"), None);
}

#[test]
fn rotation_keep_from_falls_back_to_the_file_creation_time() {
    let bytes = b"20.000 Sys [Info]: no clock line\n".to_vec();
    assert_eq!(rotation_keep_from(&bytes, Some(970), Some(1_000)), Some(0));
    assert_eq!(rotation_keep_from(&bytes, Some(500), Some(1_000)), None);
    assert_eq!(rotation_keep_from(&bytes, None, Some(1_000)), None);
    assert_eq!(rotation_keep_from(&bytes, None, None), Some(0));
}

#[test]
fn the_freshness_floor_follows_the_current_process_only() {
    let mut world = World::new();
    let steam = world.steam_log();
    world.write(&steam, &ee_log(NOW_HEADER, &[(1.0, "Cache warmed")]));
    set_mtime(&steam, -100);
    world.start_game(7, 100);
    world.tick();
    world.stop_process(7);
    world.after(1);

    // Two hours later another game starts; its log is replaced by one that was fresh for the
    // first session only.
    world.advance(7_200);
    world.start_game(9, 900);
    world.tick();
    // The game rotates by moving the old log aside and writing a new one.
    std::fs::rename(&steam, steam.with_file_name("EE.prev.log")).unwrap();
    world.write(
        &steam,
        &ee_log(
            NOW_HEADER,
            &[
                (5.0, STYANAX_RELIC),
                (6.0, GYRE_RELIC),
                (7.0, INVENTORY_SYNC),
            ],
        ),
    );
    world.advance(20);
    let stale = world.tick();
    assert!(reward_events(&stale).is_empty());
    assert_eq!(syncs(&stale), 0);
}
