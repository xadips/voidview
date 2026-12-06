//! Replay a scrubbed relic-run log and verify the reward poller arms before the screen opens.
use monitor::reward_log::{RewardLogEvent, RewardLogMachine};

const RUN: &str = include_str!("fixtures/relic-run-ee.log");

/// Seconds from the game's own clock at the start of a line, so the fixture stays the source of
/// truth for timing instead of a number copied into the test.
fn timestamp(line: &str) -> Option<f64> {
    line.split_whitespace().next()?.parse().ok()
}

#[test]
fn a_real_run_arms_the_poller_before_the_reward_screen_opens() {
    let mut machine = RewardLogMachine::default();
    let mut armed_at = None;
    let mut screen_at = None;

    for line in RUN.lines() {
        for event in machine.observe_line(line) {
            match event {
                RewardLogEvent::RelicsLoaded { .. } if armed_at.is_none() => {
                    armed_at = timestamp(line);
                }
                RewardLogEvent::Opened if screen_at.is_none() => {
                    screen_at = timestamp(line);
                }
                _ => {}
            }
        }
    }

    let armed_at = armed_at.expect("no BaselineRequested: the poller never arms on a real run");
    let screen_at = screen_at.expect("fixture never opened the reward screen");
    let lead = screen_at - armed_at;
    assert!(
        lead > 30.0,
        "poller armed only {lead:.1}s before the screen; the log flush delay alone is ~7.5s"
    );
}

#[test]
fn a_real_run_names_the_squads_relics_before_the_screen() {
    let mut machine = RewardLogMachine::default();
    let mut relics = Vec::new();

    for line in RUN.lines() {
        for event in machine.observe_line(line) {
            match event {
                RewardLogEvent::RelicsLoaded { relic_paths } => relics = relic_paths,
                RewardLogEvent::Opened => {
                    assert_eq!(
                        relics.len(),
                        4,
                        "expected four relics by the time the screen opened, got {relics:?}"
                    );
                    return;
                }
                _ => {}
            }
        }
    }
    panic!("fixture never opened the reward screen");
}

#[test]
fn a_second_run_in_the_same_session_arms_again() {
    let mut machine = RewardLogMachine::default();
    let mut arms = 0;

    for _ in 0..2 {
        for line in RUN.lines() {
            for event in machine.observe_line(line) {
                if matches!(event, RewardLogEvent::RelicsLoaded { .. }) {
                    arms += 1;
                }
            }
        }
    }

    assert!(
        arms >= 2,
        "only {arms} baseline request(s) across two runs; the second fissure never armed"
    );
}
