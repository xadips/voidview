//! `check kiosk-poller`: the live check of the Ducat Kiosk's capture and recognition, and the
//! kiosk slice's lines for `watch`.

#[cfg(feature = "live-checks")]
use std::path::PathBuf;
#[cfg(any(test, feature = "live-checks"))]
use std::time::Duration;
#[cfg(feature = "live-checks")]
use std::time::Instant;

#[cfg(feature = "live-checks")]
use backends::Monitor;
#[cfg(feature = "live-checks")]
use platform::paths::Paths;
#[cfg(feature = "live-checks")]
use runtime::HealthState;
use runtime::KioskSlice;
use runtime::kiosk_poller::KioskState;
#[cfg(feature = "live-checks")]
use serde::Serialize;

#[cfg(feature = "live-checks")]
use crate::check::{SCHEMA, Verdict, default_result_path, write_check_report};
#[cfg(feature = "live-checks")]
use crate::commands::with_session;
#[cfg(feature = "live-checks")]
use crate::render::state_name;

/// How long the check waits for a visit to end when `--timeout` is not given.
#[cfg(feature = "live-checks")]
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);
#[cfg(feature = "live-checks")]
const PUMP: Duration = Duration::from_millis(250);

/// What the check's arguments ask for.
#[cfg(all(test, feature = "live-checks"))]
#[derive(Debug, Eq, PartialEq)]
pub enum Request {
    Help,
    Run {
        result: Option<PathBuf>,
        timeout: Duration,
    },
}

#[cfg(all(test, feature = "live-checks"))]
fn parse(args: &[std::ffi::OsString]) -> Result<Request, String> {
    use crate::args::{Check, Parsed, ResultArgs, RuntimeCommand};
    let args = [
        std::ffi::OsString::from("check"),
        std::ffi::OsString::from("kiosk-poller"),
    ]
    .into_iter()
    .chain(args.iter().cloned());
    match crate::args::parse(args)? {
        Parsed::Print(_) => Ok(Request::Help),
        Parsed::Run(invocation) => match invocation.command {
            RuntimeCommand::Check {
                check: Check::KioskPoller(ResultArgs { result }),
            } => Ok(Request::Run {
                result,
                timeout: invocation.timeout.unwrap_or(DEFAULT_TIMEOUT),
            }),
            _ => unreachable!("check parser returned a different command"),
        },
        Parsed::Corpus { .. } => unreachable!("check parser returned a different command"),
    }
}

#[cfg(feature = "live-checks")]
pub fn help() -> &'static str {
    "\
voidview-cli check kiosk-poller [--result PATH] [--timeout SECS]

Live check of the Ducat Kiosk: captures the game's Ducat Kiosk and prints what was recognised, per
look. Steps:
  1. Run on the desktop Warframe is shown on, in access mode Overlay or Full (`voidview-cli mode`
     shows it; Companion prohibits capture and the check says so). The item catalogue and the
     OCR models must be installed (the check says which is missing).
  2. Start Warframe, open the Ducat Kiosk (Relays and Dojos: Maroo's Bazaar kiosk, or Prime Vault).
  3. Run the command, then scroll the grid, add a few items to the basket, and sell one if you
     like (the screen rebuilds after a sale and the check records whether the poll rode it out).
  4. Close the kiosk. The check ends once the kiosk stayed closed past the grace window, or after
     --timeout seconds (default 600).
It prints one line per look that changed and the result path. From the repository root the default
is `target/live-checks/kiosk-poller-<unix>.json`. Otherwise it is in the Voidview state directory's
live-checks/. Use --result PATH to choose another location. It records per-look counts, item names,
scroll deltas, look latency median and p95,
the interface mode used and how a reopen was handled. No player names or balances are read or
written. Paste the whole file into the next session.
"
}

#[cfg(feature = "live-checks")]
#[derive(Debug, PartialEq, Serialize)]
pub struct LookRecord {
    pub at_ms: u64,
    pub state: &'static str,
    pub session: Option<u64>,
    pub cells: usize,
    pub basket: usize,
    /// The scroll delta of this look in design pixels; `None` is an unreadable look.
    pub scroll_delta: Option<i32>,
    /// How long the read took, when this look carried a new read.
    pub read_ms: Option<u64>,
    /// Item names of a new read: grid labels, then basket rows with their stack sizes.
    pub items: Vec<String>,
}

#[cfg(feature = "live-checks")]
#[derive(Debug, PartialEq, Serialize)]
pub struct Reopen {
    /// How long the kiosk was reported closed before it reopened.
    pub after_ms: u64,
    pub same_session: bool,
}

#[cfg(feature = "live-checks")]
#[derive(Debug, PartialEq, Serialize)]
pub struct Latency {
    pub reads: usize,
    pub median_ms: Option<u64>,
    pub p95_ms: Option<u64>,
}

#[cfg(feature = "live-checks")]
#[derive(Debug, PartialEq, Serialize)]
pub struct Report {
    pub check: &'static str,
    pub schema: u32,
    pub unix: u64,
    pub os: &'static str,
    pub outcome: Verdict,
    /// A fixed word naming why it failed.
    pub reason: Option<&'static str>,
    pub visits: usize,
    pub looks: Vec<LookRecord>,
    pub reads: usize,
    pub unreadable_looks: usize,
    pub interface: Option<String>,
    pub engine: Option<String>,
    pub latency: Latency,
    pub reopens: Vec<Reopen>,
    /// Closes that no reopen followed: the visit ended.
    pub closes: usize,
    pub kiosk_health: HealthRecord,
}

#[cfg(feature = "live-checks")]
#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct HealthRecord {
    pub state: &'static str,
    pub message: String,
}

fn state_word(state: KioskState) -> &'static str {
    match state {
        KioskState::Closed => "closed",
        KioskState::Open => "open",
        KioskState::Closing => "closing",
    }
}

/// Collects what the kiosk slice did, look by look.
#[cfg(feature = "live-checks")]
#[derive(Default)]
pub struct Recorder {
    previous: KioskSlice,
    closing_since: Option<(u64, u64)>,
    looks: Vec<LookRecord>,
    reopens: Vec<Reopen>,
    visits: usize,
    closes: usize,
    read_ms: Vec<u64>,
    interface: Option<String>,
    engine: Option<String>,
}

#[cfg(feature = "live-checks")]
impl Recorder {
    /// Notes one published slice at `at_ms` since the start; returns the line to print, when
    /// the slice says anything new.
    pub fn observe(&mut self, slice: &KioskSlice, at_ms: u64) -> Option<String> {
        let previous = std::mem::replace(&mut self.previous, slice.clone());
        if slice.session.is_some() && previous.session != slice.session {
            self.visits += 1;
        }
        match (previous.state, slice.state) {
            (_, KioskState::Closing) if previous.state != KioskState::Closing => {
                self.closing_since = Some((at_ms, slice.session.unwrap_or(0)));
            }
            (KioskState::Closing, KioskState::Open) => {
                if let Some((since, session)) = self.closing_since.take() {
                    self.reopens.push(Reopen {
                        after_ms: at_ms.saturating_sub(since),
                        same_session: slice.session == Some(session),
                    });
                }
            }
            (KioskState::Closing, KioskState::Closed) => {
                self.closing_since = None;
                self.closes += 1;
            }
            _ => {}
        }
        if slice.engine.is_some() {
            self.engine.clone_from(&slice.engine);
            self.interface.clone_from(&slice.interface);
        }
        let read = slice.cells != previous.cells || slice.basket != previous.basket;
        let new_read = read && (!slice.cells.is_empty() || !slice.basket.is_empty());
        let moved = slice.scroll != previous.scroll;
        if !new_read && !moved && slice.state == previous.state {
            return None;
        }
        let read_ms = new_read
            .then(|| {
                slice
                    .read_latency
                    .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            })
            .flatten();
        if let Some(ms) = read_ms {
            self.read_ms.push(ms);
        }
        let items = if new_read {
            items_of(slice)
        } else {
            Vec::new()
        };
        let record = LookRecord {
            at_ms,
            state: state_word(slice.state),
            session: slice.session,
            cells: slice.cells.len(),
            basket: slice.basket.len(),
            scroll_delta: slice.scroll.dy,
            read_ms,
            items,
        };
        let line = format!("{:>7} ms  {}", at_ms, lines(slice).join("; "));
        self.looks.push(record);
        Some(line)
    }

    pub fn saw_a_visit(&self) -> bool {
        self.visits > 0
    }

    /// Whether a visit began and has ended again.
    pub fn visit_ended(&self) -> bool {
        self.visits > 0 && self.previous.session.is_none()
    }

    pub fn finish(self, unix: u64, health: HealthRecord) -> Report {
        let reads = self
            .looks
            .iter()
            .filter(|look| look.read_ms.is_some())
            .count();
        let reason = if health.state == "failed" {
            Some("backend-failed")
        } else if self.visits == 0 {
            Some("no-kiosk-seen")
        } else if self.looks.iter().all(|look| look.items.is_empty()) {
            Some("no-chips-read")
        } else {
            None
        };
        let mut sorted = self.read_ms.clone();
        sorted.sort_unstable();
        let latency = Latency {
            reads: sorted.len(),
            median_ms: sorted.get(sorted.len() / 2).copied(),
            p95_ms: (!sorted.is_empty())
                .then(|| sorted[(sorted.len() * 95).div_ceil(100).saturating_sub(1)]),
        };
        let unreadable_looks = self
            .looks
            .iter()
            .filter(|look| look.scroll_delta.is_none() && look.state != "closed")
            .count();
        Report {
            check: "kiosk-poller",
            schema: SCHEMA,
            unix,
            os: std::env::consts::OS,
            outcome: if reason.is_none() {
                Verdict::Ok
            } else {
                Verdict::Failed
            },
            reason,
            visits: self.visits,
            reads,
            unreadable_looks,
            interface: self.interface,
            engine: self.engine,
            latency,
            reopens: self.reopens,
            closes: self.closes,
            looks: self.looks,
            kiosk_health: health,
        }
    }
}

#[cfg(feature = "live-checks")]
fn items_of(slice: &KioskSlice) -> Vec<String> {
    slice
        .cells
        .iter()
        .map(|cell| cell.name.clone())
        .chain(
            slice
                .basket
                .iter()
                .map(|row| format!("{} x{}", row.name, row.quantity)),
        )
        .collect()
}

/// Runs the check and writes its result file; an error is a failed check.
#[cfg(feature = "live-checks")]
pub fn run(paths: &Paths, result: Option<PathBuf>, timeout: Duration) -> Result<(), String> {
    let unix = ::platform::unix_now().unwrap_or(0);
    let path = result.unwrap_or_else(|| default_result_path(paths, "kiosk-poller", unix));
    let report = with_session(paths, true, Monitor::Log, |session| {
        if session.slices().health.kiosk.state == HealthState::Off {
            return Err(
                        "capture is off in this access mode: set Overlay or Full (`voidview-cli mode overlay`)"
                            .to_owned(),
                    );
        }
        println!(
            "Open the Ducat Kiosk in Warframe, scroll, sell one item if you like, then close it."
        );
        let started = Instant::now();
        let deadline = started + timeout;
        let mut recorder = Recorder::default();
        while Instant::now() < deadline && !recorder.visit_ended() {
            session.pump(PUMP, &mut |changes| {
                if let Some(slice) = &changes.kiosk {
                    let at = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
                    if let Some(line) = recorder.observe(slice, at) {
                        println!("{line}");
                    }
                }
            });
            // A backend that cannot start never opens a visit: do not wait it out.
            let health = session.slices().health;
            if !recorder.saw_a_visit() && health.kiosk.state == HealthState::Failed {
                break;
            }
        }
        let health = session.slices().health.kiosk.clone();
        Ok(recorder.finish(
            unix,
            HealthRecord {
                state: state_name(health.state),
                message: health.message,
            },
        ))
    })?;
    write_check_report(&path, &report)?;
    println!(
        "kiosk-poller: {} visit(s), {} read(s), look latency median {} ms / p95 {} ms, {} reopen(s); interface {}; wrote {}",
        report.visits,
        report.reads,
        report
            .latency
            .median_ms
            .map_or("-".into(), |ms| ms.to_string()),
        report
            .latency
            .p95_ms
            .map_or("-".into(), |ms| ms.to_string()),
        report.reopens.len(),
        report.interface.as_deref().unwrap_or("unknown"),
        path.display()
    );
    match report.reason {
        None => Ok(()),
        Some(reason) => Err(format!(
            "the kiosk-poller check failed: {reason} ({})",
            report.kiosk_health.message
        )),
    }
}

/// What `watch` prints when the kiosk slice changed.
pub fn lines(slice: &KioskSlice) -> Vec<String> {
    let Some(session) = slice.session else {
        return vec!["kiosk: closed".to_owned()];
    };
    let scroll = match slice.scroll.dy {
        Some(dy) => format!("scroll {dy:+}"),
        None => "scroll unreadable".to_owned(),
    };
    vec![format!(
        "kiosk: {} (visit {session}), {} grid chip(s), {} basket row(s), {scroll}",
        state_word(slice.state),
        slice.cells.len(),
        slice.basket.len()
    )]
}

#[cfg(test)]
mod tests {
    use runtime::kiosk_poller::{ChipRect, KioskBasketRow, KioskCell, KioskScroll};

    use super::*;

    #[cfg(feature = "live-checks")]
    fn args(list: &[&str]) -> Vec<std::ffi::OsString> {
        list.iter().map(std::ffi::OsString::from).collect()
    }

    #[cfg(feature = "live-checks")]
    fn run_request(result: Option<&str>, timeout: u64) -> Request {
        Request::Run {
            result: result.map(PathBuf::from),
            timeout: Duration::from_secs(timeout),
        }
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn help_and_run_are_told_apart_and_bad_options_are_errors() {
        assert_eq!(parse(&args(&["--help"])), Ok(Request::Help));
        assert_eq!(parse(&args(&["-h"])), Ok(Request::Help));
        assert_eq!(parse(&args(&[])), Ok(run_request(None, 600)));
        assert_eq!(
            parse(&args(&["--result", "r.json"])),
            Ok(run_request(Some("r.json"), 600))
        );
        assert!(parse(&args(&["--result"])).is_err());
        assert!(parse(&args(&["--nope"])).is_err());
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn result_accepts_the_equals_form_and_splits_on_the_first_equals() {
        assert_eq!(
            parse(&args(&["--result=r.json"])),
            Ok(run_request(Some("r.json"), 600))
        );
        assert_eq!(
            parse(&args(&["--result=a=b.json"])),
            Ok(run_request(Some("a=b.json"), 600))
        );
        assert!(parse(&args(&["--result="])).is_err());
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn timeout_takes_whole_seconds_in_both_forms() {
        assert_eq!(
            parse(&args(&["--timeout", "30"])),
            Ok(run_request(None, 30))
        );
        assert_eq!(parse(&args(&["--timeout=45"])), Ok(run_request(None, 45)));
        for bad in [&["--timeout"][..], &["--timeout", "0"], &["--timeout=x"]] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn help_gives_the_steps() {
        let text = help();
        assert!(text.contains("voidview-cli check kiosk-poller"));
        assert!(text.contains("Live check of the Ducat Kiosk"));
        for needed in [
            "Overlay or Full",
            "Ducat Kiosk",
            "sell",
            "kiosk-poller-<unix>.json",
        ] {
            assert!(text.contains(needed), "{needed}");
        }
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn help_runs_without_a_session() {
        assert_eq!(parse(&args(&["--help"])), Ok(Request::Help));
    }

    fn rect() -> ChipRect {
        ChipRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }
    }

    fn slice(
        session: Option<u64>,
        state: KioskState,
        names: &[&str],
        dy: Option<i32>,
    ) -> KioskSlice {
        KioskSlice {
            session,
            state,
            cells: names
                .iter()
                .enumerate()
                .map(|(col, name)| KioskCell {
                    col: col as u32,
                    row: 0,
                    name: (*name).into(),
                    score: 1.0,
                    rect: rect(),
                })
                .collect(),
            basket: if names.is_empty() {
                Vec::new()
            } else {
                vec![KioskBasketRow {
                    index: 0,
                    name: "Ash Prime Systems".into(),
                    quantity: 2,
                    score: 1.0,
                    rect: rect(),
                }]
            },
            scroll: KioskScroll { look: 1, dy },
            read_latency: (!names.is_empty()).then(|| Duration::from_millis(120)),
            engine: Some("ppocr/rten".into()),
            interface: Some("full".into()),
            ..KioskSlice::default()
        }
    }

    #[cfg(feature = "live-checks")]
    fn health(state: &'static str) -> HealthRecord {
        HealthRecord {
            state,
            message: "m".into(),
        }
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn a_visit_with_a_sale_records_the_reopen_and_ends_when_the_slice_clears() {
        let mut recorder = Recorder::default();
        let open = slice(Some(1), KioskState::Open, &["Ash Prime Systems"], Some(0));
        assert!(recorder.observe(&open, 100).is_some());
        assert!(!recorder.visit_ended());

        let moved = slice(Some(1), KioskState::Open, &["Ash Prime Systems"], Some(-37));
        let line = recorder.observe(&moved, 200).unwrap();
        assert!(line.contains("scroll -37"), "{line}");
        assert!(recorder.observe(&moved, 210).is_none(), "nothing new");

        // A sale: closing, then the same visit open again.
        let closing = slice(
            Some(1),
            KioskState::Closing,
            &["Ash Prime Systems"],
            Some(0),
        );
        recorder.observe(&closing, 1_000);
        recorder.observe(&open, 2_700);
        assert!(!recorder.visit_ended());

        recorder.observe(&slice(Some(1), KioskState::Closing, &[], Some(0)), 5_000);
        recorder.observe(&KioskSlice::default(), 8_100);
        assert!(recorder.visit_ended());

        let report = recorder.finish(7, health("idle"));
        assert_eq!(report.outcome, Verdict::Ok);
        assert_eq!(report.visits, 1);
        assert_eq!(
            report.reopens,
            [Reopen {
                after_ms: 1_700,
                same_session: true
            }]
        );
        assert_eq!(report.closes, 1);
        assert_eq!(report.interface.as_deref(), Some("full"));
        assert_eq!(report.engine.as_deref(), Some("ppocr/rten"));
        assert_eq!(report.latency.median_ms, Some(120));
        assert!(
            report.looks[0]
                .items
                .contains(&"Ash Prime Systems x2".to_owned())
        );
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"reopens\""), "{json}");
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn latency_percentiles_come_from_the_reads() {
        let mut recorder = Recorder::default();
        for (i, ms) in [100_u64, 110, 120, 130, 400].into_iter().enumerate() {
            let mut open = slice(
                Some(1),
                KioskState::Open,
                &[["Ash Prime Systems", "Atlas Prime Neuroptics"][i % 2]],
                Some(0),
            );
            open.read_latency = Some(Duration::from_millis(ms));
            recorder.observe(&open, i as u64 * 10);
        }
        recorder.observe(&KioskSlice::default(), 100);
        let report = recorder.finish(1, health("idle"));
        assert_eq!(report.latency.reads, 5);
        assert_eq!(report.latency.median_ms, Some(120));
        assert_eq!(report.latency.p95_ms, Some(400));
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn no_visit_and_no_chips_are_failures_with_a_fixed_reason() {
        let none = Recorder::default().finish(1, health("idle"));
        assert_eq!(none.outcome, Verdict::Failed);
        assert_eq!(none.reason, Some("no-kiosk-seen"));

        let mut empty = Recorder::default();
        empty.observe(&slice(Some(1), KioskState::Open, &[], None), 1);
        empty.observe(&KioskSlice::default(), 2);
        assert_eq!(
            empty.finish(1, health("idle")).reason,
            Some("no-chips-read")
        );

        let failed = Recorder::default().finish(1, health("failed"));
        assert_eq!(failed.reason, Some("backend-failed"));
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn the_report_holds_no_balances_or_names_beyond_items() {
        let mut recorder = Recorder::default();
        recorder.observe(
            &slice(Some(1), KioskState::Open, &["Ash Prime Systems"], Some(0)),
            1,
        );
        let json = serde_json::to_string(&recorder.finish(1, health("ready"))).unwrap();
        for forbidden in ["ducats", "platinum", "credits", "player"] {
            assert!(!json.contains(forbidden), "{forbidden}");
        }
    }

    #[test]
    fn a_changed_slice_prints_one_line() {
        assert_eq!(lines(&KioskSlice::default()), ["kiosk: closed"]);
        assert_eq!(
            lines(&slice(
                Some(3),
                KioskState::Open,
                &["Ash Prime Systems"],
                Some(-4)
            )),
            ["kiosk: open (visit 3), 1 grid chip(s), 1 basket row(s), scroll -4"]
        );
        assert_eq!(
            lines(&slice(Some(3), KioskState::Closing, &[], None))[0],
            "kiosk: closing (visit 3), 0 grid chip(s), 0 basket row(s), scroll unreadable"
        );
    }
}
