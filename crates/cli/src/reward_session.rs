//! `check reward-session`: the live check of the reward screen's capture and recognition, and the
//! reward slice's lines for `watch`.

#[cfg(feature = "live-checks")]
use std::path::{Path, PathBuf};
#[cfg(feature = "live-checks")]
use std::time::{Duration, Instant};

#[cfg(feature = "live-checks")]
use backends::Monitor;
#[cfg(feature = "live-checks")]
use platform::paths::Paths;
use runtime::RewardSlice;
use runtime::reward_session::{CardSource, PoolBasis, RewardPhase};
#[cfg(feature = "live-checks")]
use runtime::{AccessMode, BackendHealth, Capability};
#[cfg(feature = "live-checks")]
use serde::Serialize;

#[cfg(feature = "live-checks")]
use crate::check::{SCHEMA, Verdict, default_result_path, write_check_report};
#[cfg(feature = "live-checks")]
use crate::commands::with_session;
#[cfg(feature = "live-checks")]
use crate::render::state_name;
#[cfg(feature = "live-checks")]
use crate::session::{Session, ignore};

/// What the check's arguments ask for.
#[cfg(all(test, feature = "live-checks"))]
#[derive(Debug, Eq, PartialEq)]
pub enum Request {
    Help,
    Run { result: Option<PathBuf> },
}

#[cfg(all(test, feature = "live-checks"))]
fn parse(args: &[std::ffi::OsString]) -> Result<Request, String> {
    use crate::args::{Check, Parsed, ResultArgs, RuntimeCommand};
    let args = [
        std::ffi::OsString::from("check"),
        std::ffi::OsString::from("reward-session"),
    ]
    .into_iter()
    .chain(args.iter().cloned());
    match crate::args::parse(args)? {
        Parsed::Print(_) => Ok(Request::Help),
        Parsed::Run(invocation) => match invocation.command {
            RuntimeCommand::Check {
                check: Check::RewardSession(ResultArgs { result }),
            } => Ok(Request::Run { result }),
            _ => unreachable!("check parser returned a different command"),
        },
        Parsed::Corpus { .. } => unreachable!("check parser returned a different command"),
    }
}

#[cfg(feature = "live-checks")]
pub fn help() -> &'static str {
    "\
voidview-cli check reward-session [--result PATH]

Live check of relic rewards: waits for the next relic reward screen and prints the cards it
read, in screen order, with what named each (the log or the OCR), its confidence and how long
each step took. Nothing is written but the result file.

Steps:
  1. Set the access mode to Overlay or Full once: `voidview-cli mode overlay`. Companion mode
     observes nothing, so the check refuses to run in it.
  2. Run this command from the desktop session Warframe is running on (Wayland, Hyprland).
     The relic catalogue loads from the cache or the network first.
  3. Start a relic mission with at least two players (a solo run has no choice to read) and
     finish it. Do not use the keyboard or mouse for this command; it needs no input.
  4. When the reward screen with its cards is up, the check prints the cards. It waits up to
     15 minutes; Ctrl-C stops it.

Result: PATH, or target/live-checks/reward-session-<unix>.json from the repository root. Otherwise it is in
live-checks/ in the Voidview state directory. The printed result path holds the cards (item
names, the source and confidence of each), the interface mode the read used, the card count the log gave,
the timings (log event to capture, capture, OCR, reads) and the health row. No player names,
account keys, paths or log lines.
"
}

/// How long the check waits for a reward screen.
#[cfg(feature = "live-checks")]
const WAIT: Duration = Duration::from_secs(15 * 60);
#[cfg(feature = "live-checks")]
const POLL: Duration = Duration::from_millis(250);

#[cfg(feature = "live-checks")]
#[derive(Serialize)]
struct CardReport {
    slot: usize,
    name: String,
    source: &'static str,
    confidence: f32,
    local: bool,
}

#[cfg(feature = "live-checks")]
#[derive(Serialize)]
struct TimingReport {
    trigger_to_capture_ms: u64,
    capture_ms: u64,
    ocr_ms: u64,
    reads: u32,
    log_stale_ms: u64,
}

#[cfg(feature = "live-checks")]
#[derive(Serialize)]
struct Report {
    schema: u32,
    check: &'static str,
    unix: u64,
    verdict: Verdict,
    mode: &'static str,
    /// What was wrong, when the verdict is not ok.
    problem: Option<String>,
    interface: Option<String>,
    expected_cards: Option<usize>,
    /// Which names the cards were matched against: `squad`, `everything` or `none`.
    pool: &'static str,
    cards: Vec<CardReport>,
    timings: Option<TimingReport>,
    health_state: &'static str,
    health_message: String,
}

fn source_name(source: CardSource) -> &'static str {
    match source {
        CardSource::Log => "log",
        CardSource::Ocr => "ocr",
    }
}

fn pool_name(pool: PoolBasis) -> &'static str {
    match pool {
        PoolBasis::None => "none",
        PoolBasis::Squad => "squad",
        PoolBasis::Everything => "everything",
    }
}

#[cfg(feature = "live-checks")]
fn report(
    unix: u64,
    mode: AccessMode,
    slice: &RewardSlice,
    health: &BackendHealth,
    problem: Option<String>,
) -> Report {
    Report {
        schema: SCHEMA,
        check: "reward-session",
        unix,
        verdict: if problem.is_none() && slice.phase == RewardPhase::Resolved {
            Verdict::Ok
        } else {
            Verdict::Failed
        },
        mode: mode.as_str(),
        problem,
        interface: slice.interface.clone(),
        expected_cards: slice.expected_cards,
        pool: pool_name(slice.pool),
        cards: slice
            .cards
            .iter()
            .enumerate()
            .map(|(i, card)| CardReport {
                slot: i + 1,
                name: card.name.clone(),
                source: source_name(card.source),
                confidence: card.confidence,
                local: card.is_local,
            })
            .collect(),
        timings: slice.timings.map(|t| TimingReport {
            trigger_to_capture_ms: t.trigger_to_capture_ms,
            capture_ms: t.capture_ms,
            ocr_ms: t.ocr_ms,
            reads: t.attempts,
            log_stale_ms: t.log_stale_ms,
        }),
        health_state: state_name(health.state),
        health_message: health.message.clone(),
    }
}

/// Runs the check and writes its result file; an error is a failed check.
#[cfg(feature = "live-checks")]
pub fn run(paths: &Paths, result: Option<PathBuf>) -> Result<(), String> {
    let unix = ::platform::unix_now().unwrap_or(0);
    let path = result.unwrap_or_else(|| default_result_path(paths, "reward-session", unix));
    with_session(paths, false, Monitor::Log, |session| {
        wait_and_report(session, unix, &path)
    })
}

#[cfg(feature = "live-checks")]
fn wait_and_report(session: &mut Session, unix: u64, path: &Path) -> Result<(), String> {
    let mode = session.slices().setup.mode;
    if !mode.policy().allows(Capability::Capture) {
        return Err(
            "the access mode is Companion, which observes nothing: run `voidview-cli mode overlay` first"
                .to_owned(),
        );
    }
    session.settle(
        Duration::from_secs(60),
        Duration::from_millis(500),
        &mut ignore,
    );
    let health = session.slices().health;
    println!(
        "voidview-cli: waiting for a relic reward screen (mode {}, log monitor: {}, catalogue: {})",
        mode.as_str(),
        state_name(health.log_monitor.state),
        state_name(health.catalog.state),
    );
    println!("voidview-cli: finish a relic mission with two or more players; Ctrl-C stops");
    let deadline = Instant::now() + WAIT;
    let mut announced: Option<(Option<u64>, RewardPhase)> = None;
    let outcome = loop {
        session.pump(POLL, &mut ignore);
        let slice = session.slices().reward;
        let now = (slice.session, slice.phase);
        if announced != Some(now) && slice.phase != RewardPhase::Idle {
            println!("  reward screen: {}", phase_text(slice.phase));
            announced = Some(now);
        }
        match slice.phase {
            RewardPhase::Resolved => break (slice, None),
            RewardPhase::Unread => {
                let why = session.slices().health.rewards.message.clone();
                break (slice, Some(why));
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            break (slice, Some("no reward screen within 15 minutes".to_owned()));
        }
    };
    let (slice, problem) = outcome;
    let health = session.slices().health.rewards.clone();
    for line in card_lines(&slice) {
        println!("{line}");
    }
    let report = report(unix, mode, &slice, &health, problem.clone());
    write_check_report(path, &report)?;
    println!("voidview-cli: result written to {}", path.display());
    match problem {
        None => Ok(()),
        Some(problem) => Err(format!("the reward screen was not read: {problem}")),
    }
}

#[cfg(feature = "live-checks")]
fn phase_text(phase: RewardPhase) -> &'static str {
    match phase {
        RewardPhase::Idle => "none",
        RewardPhase::Armed => "squad loaded, screen not up yet",
        RewardPhase::Reading => "up, reading",
        RewardPhase::Resolved => "read",
        RewardPhase::Unread => "up, could not be read",
    }
}

fn card_lines(slice: &RewardSlice) -> Vec<String> {
    let mut lines = Vec::new();
    if slice.cards.is_empty() {
        return lines;
    }
    let interface = slice.interface.as_deref().unwrap_or("?");
    lines.push(format!(
        "reward: {} cards ({interface} interface, {} pool)",
        slice.cards.len(),
        pool_name(slice.pool),
    ));
    for (i, card) in slice.cards.iter().enumerate() {
        lines.push(format!(
            "  {}. {}  [{} {:.0}%]{}",
            i + 1,
            card.name,
            source_name(card.source),
            card.confidence * 100.0,
            if card.is_local { "  (you)" } else { "" },
        ));
    }
    if let Some(t) = slice.timings {
        lines.push(format!(
            "  timings: log event to capture {} ms, capture {} ms, OCR {} ms ({} read{})",
            t.trigger_to_capture_ms,
            t.capture_ms,
            t.ocr_ms,
            t.attempts,
            if t.attempts == 1 { "" } else { "s" },
        ));
    }
    lines
}

/// What `watch` prints when the reward slice changed.
pub fn lines(slice: &RewardSlice) -> Vec<String> {
    match slice.phase {
        RewardPhase::Idle => vec!["reward: idle".to_owned()],
        RewardPhase::Armed => vec![format!(
            "reward: squad loaded ({} pool)",
            pool_name(slice.pool)
        )],
        RewardPhase::Reading => vec![format!(
            "reward: screen {} up, reading{}",
            slice.session.unwrap_or(0),
            slice
                .expected_cards
                .map_or_else(String::new, |n| format!(" ({n} cards)")),
        )],
        RewardPhase::Unread => vec![format!(
            "reward: screen {} could not be read",
            slice.session.unwrap_or(0)
        )],
        RewardPhase::Resolved => card_lines(slice),
    }
}

#[cfg(test)]
mod tests {
    use runtime::reward_session::{RewardCard, Timings};

    use super::*;

    #[cfg(feature = "live-checks")]
    fn args(list: &[&str]) -> Vec<std::ffi::OsString> {
        list.iter().map(std::ffi::OsString::from).collect()
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn help_and_run_are_told_apart_and_bad_options_are_errors() {
        assert_eq!(parse(&args(&["--help"])), Ok(Request::Help));
        assert_eq!(parse(&args(&["-h"])), Ok(Request::Help));
        assert_eq!(parse(&args(&[])), Ok(Request::Run { result: None }));
        assert_eq!(
            parse(&args(&["--result", "r.json"])),
            Ok(Request::Run {
                result: Some(PathBuf::from("r.json"))
            })
        );
        assert!(parse(&args(&["--result"])).is_err());
        assert!(parse(&args(&["--nope"])).is_err());
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn result_accepts_the_equals_form_and_splits_on_the_first_equals() {
        assert_eq!(
            parse(&args(&["--result=r.json"])),
            Ok(Request::Run {
                result: Some(PathBuf::from("r.json"))
            })
        );
        assert_eq!(
            parse(&args(&["--result=a=b.json"])),
            Ok(Request::Run {
                result: Some(PathBuf::from("a=b.json"))
            })
        );
        assert!(parse(&args(&["--result="])).is_err());
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn help_names_the_command_the_mode_and_the_result_file() {
        let text = help();
        assert!(text.contains("voidview-cli check reward-session"));
        assert!(text.contains("voidview-cli mode overlay"));
        assert!(text.contains("target/live-checks/reward-session-<unix>.json"));
        assert!(text.contains("No player names"));
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn help_runs_without_a_session() {
        assert_eq!(parse(&args(&["--help"])), Ok(Request::Help));
    }

    fn resolved() -> RewardSlice {
        RewardSlice {
            session: Some(3),
            phase: RewardPhase::Resolved,
            expected_cards: Some(2),
            pool: PoolBasis::Squad,
            cards: vec![
                RewardCard {
                    name: "Braton Prime Blueprint".into(),
                    source: CardSource::Log,
                    confidence: 1.0,
                    is_local: true,
                },
                RewardCard {
                    name: "2X Forma Blueprint".into(),
                    source: CardSource::Ocr,
                    confidence: 0.94,
                    is_local: false,
                },
            ],
            interface: Some("full".into()),
            timings: Some(Timings {
                trigger_to_capture_ms: 12,
                capture_ms: 30,
                ocr_ms: 41,
                attempts: 2,
                log_stale_ms: 7_500,
            }),
            ..RewardSlice::default()
        }
    }

    #[test]
    fn a_read_screen_prints_its_cards_in_order_with_source_and_timings() {
        assert_eq!(
            lines(&resolved()),
            [
                "reward: 2 cards (full interface, squad pool)",
                "  1. Braton Prime Blueprint  [log 100%]  (you)",
                "  2. 2X Forma Blueprint  [ocr 94%]",
                "  timings: log event to capture 12 ms, capture 30 ms, OCR 41 ms (2 reads)",
            ]
        );
    }

    #[test]
    fn every_other_phase_prints_one_line() {
        let phase = |phase| {
            lines(&RewardSlice {
                phase,
                session: Some(2),
                ..RewardSlice::default()
            })
        };
        assert_eq!(phase(RewardPhase::Idle), ["reward: idle"]);
        assert_eq!(
            phase(RewardPhase::Reading),
            ["reward: screen 2 up, reading"]
        );
        assert_eq!(
            phase(RewardPhase::Unread),
            ["reward: screen 2 could not be read"]
        );
        assert_eq!(phase(RewardPhase::Armed).len(), 1);
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn the_result_file_has_item_names_sources_timings_and_nothing_personal() {
        let health = BackendHealth::new(
            runtime::HealthState::Ready,
            "OCR reward reader ready (84 ms)",
        );
        let json = serde_json::to_value(report(
            1_800_000_000,
            AccessMode::Overlay,
            &resolved(),
            &health,
            None,
        ))
        .unwrap();
        assert_eq!(json["verdict"], "ok");
        assert_eq!(json["mode"], "overlay");
        assert_eq!(json["interface"], "full");
        assert_eq!(json["cards"][0]["name"], "Braton Prime Blueprint");
        assert_eq!(json["cards"][0]["source"], "log");
        assert_eq!(json["cards"][1]["slot"], 2);
        assert_eq!(json["timings"]["ocr_ms"], 41);
        assert_eq!(json["timings"]["reads"], 2);
        let text = json.to_string();
        assert!(
            !text.contains("/home") && !text.contains("/Lotus"),
            "{text}"
        );
        let failed = report(
            1,
            AccessMode::Full,
            &RewardSlice::default(),
            &health,
            Some("why".into()),
        );
        assert!(matches!(failed.verdict, Verdict::Failed));
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn the_check_refuses_companion_mode() {
        let fake = std::sync::Arc::new(runtime::fake::FakeBackend::new());
        let mut session = Session::start(fake.backends()).unwrap();
        let outcome = wait_and_report(&mut session, 1, Path::new("/nonexistent/result.json"));
        session.shutdown();
        let error = outcome.unwrap_err();
        assert!(error.contains("voidview-cli mode overlay"), "{error}");
    }
}
