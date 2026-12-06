//! `voidview-cli timers`: the worldstate slice as text.
//!
//! Rendering is pure (`timers_text` over a slice and a `now`), so it is tested at a fixed instant;
//! `run` starts a session, refreshes once and prints.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use backends::{Monitor, Options, WorldstateSource};
use platform::paths::Paths;
use runtime::Outcome;
use runtime::worldstate::data::cycles::{self, Cycle, CycleKind};
use runtime::worldstate::data::{
    Alert, Archimedea, ChallengeKind, Fissure, Invasion, Nightwave, Reward, Sortie, Trader, Window,
    Worldstate,
};
use runtime::worldstate::{WorldstateIntent, WorldstateSlice};

use crate::commands::start_session;
use crate::render;
use crate::session::ignore;

/// Longer than the client's own 30 s request limit.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(45);

/// `offline` keeps the network out: only the formula cycles and resets are printed. Otherwise the
/// worldstate is fetched once (waiting at most the global `--timeout`, else 45 s); on failure the
/// formula timers are printed with the reason, and the exit status stays success because they are
/// still correct. This is the only command that polls the worldstate.
pub fn run(paths: &Paths, offline: bool, timeout: Option<Duration>) -> Result<(), String> {
    let timeout = timeout.unwrap_or(DEFAULT_TIMEOUT);
    let options = Options::from_env(Monitor::Idle, offline).with_worldstate(WorldstateSource::Live);
    let report = start_session(paths, &options, |session| {
        let outcome =
            (!offline).then(|| session.run(WorldstateIntent::Refresh, timeout, &mut ignore));
        let slice = session.slices().worldstate;
        let fallback = if slice.state.is_some() {
            CACHED_NOTE
        } else {
            FORMULA_NOTE
        };
        let note = match outcome {
            None => Some(OFFLINE_NOTE.to_owned()),
            Some(Some(Outcome::Done)) => None,
            Some(Some(Outcome::Failed(error))) => Some(format!(
                "could not fetch the worldstate ({}); {fallback}",
                render::failure_text(&error)
            )),
            Some(Some(Outcome::Accepted) | None) => Some(format!(
                "no worldstate within {} seconds (--timeout SECS waits longer); {fallback}",
                timeout.as_secs()
            )),
        };
        Ok(timers_text(&slice, now_ms(), note.as_deref()))
    })?;
    print!("{report}");
    Ok(())
}

const FORMULA_NOTE: &str =
    "showing the cycles and resets computed from their formulas, without the rotations";
const CACHED_NOTE: &str = "showing the last worldstate fetched in this run";
const OFFLINE_NOTE: &str =
    "offline: showing the cycles and resets computed from their formulas, without the rotations";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// Format a countdown with second precision.
pub fn countdown(ms: i64) -> String {
    runtime::presentation::countdown(ms, runtime::presentation::CountdownStyle::Seconds)
}

fn clock(ms: i64) -> String {
    let seconds = ms.div_euclid(1000).rem_euclid(86_400);
    format!(
        "{:02}:{:02}:{:02} UTC",
        seconds / 3_600,
        seconds % 3_600 / 60,
        seconds % 60
    )
}

fn left(window: &Window, now: i64) -> String {
    countdown(window.remaining_ms(now))
}

fn reward_text(reward: &Reward) -> String {
    runtime::presentation::reward_text(reward, "cr", "")
}

fn cycle_line(cycle: &Cycle, now: i64) -> String {
    format!(
        "  {}: {}, {} left (then {})",
        cycle.kind.label(),
        cycle.phase,
        countdown(cycle.remaining_ms(now)),
        cycle.next
    )
}

fn sortie_lines(title: &str, sortie: &Sortie, now: i64) -> Vec<String> {
    let boss = match &sortie.faction {
        Some(faction) => format!("{} ({faction})", sortie.boss),
        None => sortie.boss.clone(),
    };
    let mut lines = vec![format!(
        "{title}: {boss}, {} left",
        left(&sortie.window, now)
    )];
    for (index, mission) in sortie.missions.iter().enumerate() {
        let modifier = mission
            .modifier
            .as_ref()
            .map_or_else(String::new, |m| format!(" - {m}"));
        lines.push(format!(
            "  {}. {} at {}{modifier}",
            index + 1,
            mission.mission_type,
            mission.node
        ));
    }
    lines
}

fn archimedea_lines(archimedea: &Archimedea, now: i64) -> Vec<String> {
    let mut lines = vec![format!(
        "{}, {} left",
        archimedea.kind.label(),
        left(&archimedea.window, now)
    )];
    for mission in &archimedea.missions {
        let risks: Vec<String> = mission
            .risks
            .iter()
            .map(|r| {
                if r.hard {
                    format!("{} (hard)", r.name)
                } else {
                    r.name.clone()
                }
            })
            .collect();
        lines.push(format!(
            "  {} {}: {}; risks: {}",
            mission.faction,
            mission.mission_type,
            mission.deviation,
            risks.join(", ")
        ));
    }
    if !archimedea.modifiers.is_empty() {
        lines.push(format!("  modifiers: {}", archimedea.modifiers.join(", ")));
    }
    lines
}

fn trader_line(trader: &Trader, label: &str, now: i64) -> Option<String> {
    let window = &trader.window;
    if now >= window.expiry_ms {
        return None;
    }
    let items = if trader.item_count > 0 {
        format!(", {} items", trader.item_count)
    } else {
        String::new()
    };
    Some(if now < window.activation_ms {
        format!(
            "{label}: arrives in {} at {}",
            countdown(window.activation_ms - now),
            trader.location
        )
    } else {
        format!(
            "{label}: at {}, leaves in {}{items}",
            trader.location,
            left(window, now)
        )
    })
}

fn nightwave_lines(wave: &Nightwave, now: i64) -> Vec<String> {
    let mut lines = vec![format!(
        "Nightwave: {} (season {}), ends in {}",
        wave.name,
        wave.season,
        left(&wave.window, now)
    )];
    for (kind, label) in [
        (ChallengeKind::Daily, "daily"),
        (ChallengeKind::Weekly, "weekly"),
        (ChallengeKind::Elite, "elite weekly"),
    ] {
        for challenge in wave
            .challenges
            .iter()
            .filter(|c| c.kind == kind && c.window.is_active(now))
        {
            lines.push(format!(
                "  {label}: {}, {} left",
                challenge.name,
                left(&challenge.window, now)
            ));
        }
    }
    lines
}

fn alert_line(alert: &Alert, now: i64) -> String {
    format!(
        "  {} {} at {} (level {}-{}): {}, {} left",
        alert.faction,
        alert.mission_type,
        alert.node,
        alert.min_level,
        alert.max_level,
        reward_text(&alert.reward),
        left(&alert.window, now)
    )
}

fn invasion_line(invasion: &Invasion) -> String {
    let attacker = invasion.completion_percent;
    let defender = 100.0 - attacker;
    let progress = if invasion.vs_infestation {
        format!("{defender:.0}% defended")
    } else {
        format!(
            "{} {attacker:.0}% - {} {defender:.0}%",
            invasion.attacker.faction, invasion.defender.faction
        )
    };
    let pays: Vec<String> = [&invasion.attacker, &invasion.defender]
        .into_iter()
        .filter(|side| !side.reward.is_empty())
        .map(|side| format!("{}: {}", side.faction, reward_text(&side.reward)))
        .collect();
    format!(
        "  {}: {} vs {}, {progress}; {}",
        invasion.node,
        invasion.attacker.faction,
        invasion.defender.faction,
        pays.join(" | ")
    )
}

fn fissure_line(fissure: &Fissure, now: i64) -> String {
    let steel = if fissure.hard { " (Steel Path)" } else { "" };
    let enemy = if fissure.enemy.is_empty() {
        String::new()
    } else {
        format!(" [{}]", fissure.enemy)
    };
    format!(
        "  {}{steel}: {} at {}{enemy}, {} left",
        fissure.tier,
        fissure.mission_type,
        fissure.node,
        left(&fissure.window, now)
    )
}

/// The rotations a worldstate carries, as text, at `now`.
fn rotation_lines(state: &Worldstate, now: i64) -> Vec<String> {
    let mut lines = Vec::new();
    let mut section = |title: &str, body: Vec<String>| {
        if body.is_empty() {
            return;
        }
        lines.push(String::new());
        lines.push(title.to_owned());
        lines.extend(body);
    };
    if let Some(sortie) = state.sortie.as_ref().filter(|s| s.window.is_active(now)) {
        section("Sortie", sortie_lines("Boss", sortie, now));
    }
    if let Some(hunt) = state
        .archon_hunt
        .as_ref()
        .filter(|s| s.window.is_active(now))
    {
        section("Archon Hunt", sortie_lines("Archon", hunt, now));
    }
    if let Some(circuit) = state.circuit.as_ref().filter(|c| c.window.is_active(now)) {
        section(
            "The Circuit",
            vec![
                format!("  resets in {}", left(&circuit.window, now)),
                format!("  Warframes: {}", circuit.warframes.join(", ")),
                format!("  Steel Path weapons: {}", circuit.weapons.join(", ")),
            ],
        );
    }
    let archimedea: Vec<String> = state
        .archimedea
        .iter()
        .filter(|a| a.window.is_active(now))
        .flat_map(|a| archimedea_lines(a, now))
        .collect();
    section("Archimedea", archimedea);
    let traders: Vec<String> = [
        state.baro.as_ref().map(|t| (t, t.name.clone())),
        state
            .resurgence
            .as_ref()
            .map(|t| (t, format!("{} (Prime Resurgence)", t.name))),
    ]
    .into_iter()
    .flatten()
    .filter_map(|(trader, label)| trader_line(trader, &label, now).map(|line| format!("  {line}")))
    .collect();
    section("Vendors", traders);
    if let Some(wave) = state.nightwave.as_ref().filter(|w| w.window.is_active(now)) {
        // The first line names the season and says when it ends; it heads the section.
        let mut body = nightwave_lines(wave, now);
        let title = body.remove(0);
        section(&title, body);
    }
    let deals: Vec<String> = state
        .daily_deals
        .iter()
        .filter(|d| d.window.is_active(now))
        .map(|d| {
            format!(
                "  {}: {} platinum (was {}, -{}%), {} left of {}, {} left",
                d.item,
                d.sale_price,
                d.original_price,
                d.discount_percent,
                (d.total - d.sold).max(0),
                d.total,
                left(&d.window, now)
            )
        })
        .collect();
    section("Darvo's deal", deals);
    let alerts: Vec<String> = state
        .alerts
        .iter()
        .filter(|a| a.window.is_active(now))
        .map(|a| alert_line(a, now))
        .collect();
    section("Alerts", alerts);
    let invasions: Vec<String> = state
        .invasions
        .iter()
        .filter(|i| !i.completed)
        .map(invasion_line)
        .collect();
    section("Invasions", invasions);
    for (title, storm) in [("Void fissures", false), ("Railjack void storms", true)] {
        let fissures: Vec<String> = state
            .fissures
            .iter()
            .filter(|f| f.storm == storm && f.window.is_active(now))
            .map(|f| fissure_line(f, now))
            .collect();
        section(title, fissures);
    }
    lines
}

/// The whole report. `note` explains a missing worldstate (offline, a failed fetch); with none
/// the slice's own state of health is mentioned only when polling is failing.
pub fn timers_text(slice: &WorldstateSlice, now: i64, note: Option<&str>) -> String {
    let state = slice.state.as_deref();
    let mut lines = vec![format!("World timers at {}", clock(now))];
    if let Some(state) = state {
        let age = slice.fetched_at_ms.map_or_else(String::new, |at| {
            format!(
                ", fetched {} ago",
                runtime::presentation::fetched_age(
                    now,
                    at,
                    runtime::presentation::CountdownStyle::Seconds
                )
            )
        });
        lines.push(format!(
            "Worldstate time {}{age}",
            clock(state.time_s * 1000)
        ));
        if state.skipped > 0 {
            lines.push(format!("({} entries could not be read)", state.skipped));
        }
    }
    lines.push(String::new());
    lines.push("Cycles".to_owned());
    let bounty = state.and_then(|s| s.bounty_end_ms);
    for cycle in cycles::all(now, bounty) {
        lines.push(cycle_line(&cycle, now));
    }
    if bounty.is_none() {
        let hidden: Vec<&str> = [
            CycleKind::Cetus,
            CycleKind::CambionDrift,
            CycleKind::Zariman,
        ]
        .iter()
        .map(|k| k.label())
        .collect();
        lines.push(format!("  ({} need a worldstate)", hidden.join(", ")));
    }
    lines.push(String::new());
    lines.push("Resets".to_owned());
    lines.push(format!(
        "  Daily reset (00:00 UTC): in {}",
        countdown(cycles::next_daily_reset(now) - now)
    ));
    lines.push(format!(
        "  Weekly reset (Monday 00:00 UTC): in {}",
        countdown(cycles::next_weekly_reset(now) - now)
    ));
    if let Some(state) = state {
        lines.extend(rotation_lines(state, now));
    }
    if let (Some(error), Some(_)) = (&slice.status.last_error, state) {
        lines.push(String::new());
        lines.push(format!(
            "Note: the last refresh failed ({error}); this is older data."
        ));
    }
    if let Some(note) = note {
        lines.push(String::new());
        lines.push(format!("Note: {note}."));
    }
    lines.push(String::new());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::worldstate::data::parse;
    use std::sync::Arc;

    const FIXTURE: &[u8] =
        include_bytes!("../../warframe-worldstate/tests/fixtures/worldstate.json");
    /// The fixture's own `Time`.
    const NOW: i64 = 1_794_941_225_000;

    fn fixture_slice() -> WorldstateSlice {
        WorldstateSlice {
            state: Some(Arc::new(parse(FIXTURE).expect("fixture"))),
            fetched_at_ms: Some(NOW - 12_000),
            ..WorldstateSlice::default()
        }
    }

    #[test]
    fn the_global_timeout_reaches_the_timers_command() {
        let parse = |args: &[&str]| crate::args::parse(args.iter().map(|a| (*a).to_owned()));
        let Ok(crate::args::Parsed::Run(invocation)) = parse(&["timers", "--timeout", "7"]) else {
            panic!("timers parses");
        };
        assert_eq!(invocation.timeout, Some(Duration::from_secs(7)));
        assert_eq!(invocation.command, crate::args::RuntimeCommand::Timers);
        let Ok(crate::args::Parsed::Run(invocation)) = parse(&["timers"]) else {
            panic!("timers parses");
        };
        assert_eq!(invocation.timeout, None);
    }

    #[test]
    fn countdowns_pick_their_units_and_round_up() {
        assert_eq!(countdown(0), "0s");
        assert_eq!(countdown(-5_000), "0s");
        assert_eq!(countdown(1), "1s");
        assert_eq!(countdown(45_000), "45s");
        assert_eq!(countdown(60_000), "1m 0s");
        assert_eq!(countdown(23 * 60_000 + 10_000), "23m 10s");
        assert_eq!(countdown(3_600_000), "1h 0m 0s");
        assert_eq!(countdown((72 * 60 + 55) * 1000), "1h 12m 55s");
        assert_eq!(countdown(86_400_000), "1d 0h 0m");
        assert_eq!(
            countdown((5 * 86_400 + 5 * 3_600 + 12 * 60) * 1000),
            "5d 5h 12m"
        );
        assert_eq!(countdown(2_995_001), "49m 56s");
    }

    #[test]
    fn the_offline_report_prints_the_formula_cycles_and_resets_with_a_note() {
        let text = timers_text(&WorldstateSlice::default(), NOW, Some(OFFLINE_NOTE));
        let expected = "\
World timers at 18:47:05 UTC

Cycles
  Earth: day, 1h 12m 55s left (then night)
  Orb Vallis: cold, 6m 23s left (then warm)
  Duviri: joy, 1h 13m 47s left (then anger)
  (Cetus, Cambion Drift, Zariman need a worldstate)

Resets
  Daily reset (00:00 UTC): in 5h 12m 55s
  Weekly reset (Monday 00:00 UTC): in 5d 5h 12m

Note: offline: showing the cycles and resets computed from their formulas, without the rotations.
";
        assert_eq!(text, expected);
    }

    #[test]
    fn the_fixture_report_matches_the_known_values() {
        let text = timers_text(&fixture_slice(), NOW, None);
        let expected_head = "\
World timers at 18:47:05 UTC
Worldstate time 18:47:05 UTC, fetched 12s ago

Cycles
  Earth: day, 1h 12m 55s left (then night)
  Cetus: night, 49m 55s left (then day)
  Orb Vallis: cold, 6m 23s left (then warm)
  Cambion Drift: vome, 49m 55s left (then fass)
  Zariman: grineer, 50m 55s left (then corpus)
  Duviri: joy, 1h 13m 47s left (then anger)

Resets
  Daily reset (00:00 UTC): in 5h 12m 55s
  Weekly reset (Monday 00:00 UTC): in 5d 5h 12m

Sortie
Boss: Kela De Thaym (Grineer), 22h 12m 55s left
  1. Assault at Taveuni (Kuva Fortress) - Enemy Physical Enhancement: Puncture
  2. Mobile Defense at Oro (Earth) - Environmental Hazard: Dense Fog
  3. Assassination at Merrow (Sedna) - Weapon Restriction: Shotgun Only
";
        assert!(text.starts_with(expected_head), "{text}");
        for needle in [
            "Archon Hunt\nArchon: Archon Nira (Narmer), 5d 5h 12m left",
            "The Circuit\n  resets in 5d 5h 12m\n  Warframes: Gara, Khora, Revenant",
            "Steel Path weapons: Bo, Latron, Furis, Furax, Strun",
            "Deep Archimedea, 5d 5h 12m left",
            "Temporal Archimedea",
            "Baro Ki'Teer: arrives in 9d 19h 12m at Strata Relay (Earth)",
            "Varzia (Prime Resurgence): at Maroo's Bazaar (Mars), leaves in 9d 0h 12m, 5 items",
            "\nNightwave: Intermission 16 (season 18), ends in",
            "daily: Donate Leverian",
            "elite weekly: Kill Thumper",
            "Darvo's deal\n  Trapper: 180 platinum (was 300, -40%), 96 left of 150",
            "Alerts\n  Grineer Interception at",
            "Invasions\n",
            "Infested vs Corpus",
            "Void fissures\n",
            "(Steel Path)",
            "Railjack void storms\n",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
        }
        assert!(!text.contains("Note:"), "{text}");
    }

    #[test]
    fn expired_rotations_and_completed_invasions_are_left_out() {
        let later = NOW + 3 * 86_400_000;
        let text = timers_text(&fixture_slice(), later, None);
        assert!(
            !text.contains("\nSortie\n"),
            "the sortie ended a day after the fixture"
        );
        assert!(text.contains("Archon Hunt"), "the archon hunt runs a week");
        assert!(!text.contains("Darvo's deal"), "the deal expired");
        assert!(
            text.contains("Grineer Interception at"),
            "the alerts run for two weeks"
        );
        let much_later = timers_text(&fixture_slice(), NOW + 14 * 86_400_000, None);
        assert!(
            !much_later.contains("Grineer Interception at"),
            "the alerts expired"
        );
        assert!(!much_later.contains("Archon Hunt"), "the archon hunt ended");
        assert!(!much_later.contains("Baro"), "Baro left");
        let state = fixture_slice().state.expect("state");
        let open = state.invasions.iter().filter(|i| !i.completed).count();
        let printed = text.split("Invasions\n").nth(1).map_or(0, |rest| {
            rest.lines().take_while(|l| l.starts_with("  ")).count()
        });
        assert_eq!(printed, open);
    }

    #[test]
    fn a_failed_refresh_with_old_data_says_so() {
        let mut slice = fixture_slice();
        slice.status.last_error = Some("the server failed (HTTP 503)".to_owned());
        let text = timers_text(&slice, NOW, None);
        assert!(
            text.contains(
                "Note: the last refresh failed (the server failed (HTTP 503)); this is older data."
            ),
            "{text}"
        );
        assert!(text.contains("Cetus: night"));
    }

    #[test]
    fn a_fetch_failure_note_keeps_the_formula_timers() {
        let note = format!("could not fetch the worldstate (down); {FORMULA_NOTE}");
        let text = timers_text(&WorldstateSlice::default(), NOW, Some(&note));
        assert!(text.contains("Earth: day"));
        assert!(text.ends_with(&format!("Note: {note}.\n")), "{text}");
    }
}
