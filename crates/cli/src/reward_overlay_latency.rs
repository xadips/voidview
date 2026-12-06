//! Privacy-safe, bounded measurements for one reward screen.
#[cfg(any(target_os = "linux", test))]
use std::time::{Duration, Instant};

#[cfg(any(target_os = "linux", test))]
use runtime::LogSource;
#[cfg(any(target_os = "linux", test))]
use runtime::reward_session::{Milestones, PreReadStage, ReadProgress, RewardSlice};
#[cfg(any(target_os = "linux", test))]
use serde::Serialize;

#[cfg(any(target_os = "linux", test))]
pub const SCREEN_TIMEOUT: Duration = Duration::from_secs(60);
#[cfg(any(target_os = "linux", test))]
pub const CALLBACK_TIMEOUT: Duration = Duration::from_secs(5);

pub fn help() -> &'static str {
    "voidview-cli check reward-overlay-latency [--result PATH]\n\nFor your native-Wayland-capable Proton build, set Steam launch options to:\nPROTON_ENABLE_WAYLAND=1 PROTON_LOG=1 %command%\n\nOn Hyprland, run `voidview-cli mode overlay` and\n`voidview-cli refresh item-data`, then run:\n`cargo run --release -p cli -- check reward-overlay-latency`. Set the game's interface to Full. Complete a squad Void\nFissure and keep Warframe focused until reward selection ends. After selection, answer\nwhether the cards aligned and, if remembered, the countdown when they first appeared.\nThe check waits up to 15 minutes for one screen, then\nup to 60 seconds for that screen and its frame callback. The result path is printed. From the\nrepository root, the default is target/live-checks/reward-overlay-latency-<unix>.json. Otherwise\nit is in the Voidview state directory's live-checks/.\n"
}

#[cfg(any(target_os = "linux", test))]
#[derive(Default)]
pub struct Progress {
    check_started: Option<Instant>,
    session: Option<u64>,
    observed: Option<Instant>,
    milestones: Milestones,
    submitted_milestones: Option<Milestones>,
    read_progress: Option<ReadProgress>,
    submitted: Option<Instant>,
    callback: Option<Instant>,
    pending_callback: bool,
    ended: bool,
}

#[cfg(any(target_os = "linux", test))]
impl Progress {
    pub fn new(check_started: Instant) -> Self {
        Self {
            check_started: Some(check_started),
            ..Self::default()
        }
    }

    pub fn observe(&mut self, slice: &RewardSlice, now: Instant) {
        // A screen can open and close in one monitor batch before this loop samples the slice.
        // Ignore a closed screen from before this check; prefer the earlier closed session when
        // both a closed and a new active screen arrive together.
        let recent_closed = slice.last_closed.as_ref().filter(|closed| {
            self.check_started
                .zip(closed.milestones.trigger_received)
                .is_some_and(|(start, received)| received >= start)
        });
        if self.session.is_none() {
            if let Some(closed) = recent_closed {
                self.session = Some(closed.session);
                self.observed = Some(now);
            } else if slice.session.is_some() {
                self.session = slice.session;
                self.observed = Some(now);
            }
        }
        if self.session.is_some() && slice.session == self.session {
            self.milestones = slice.milestones;
            self.read_progress = slice.read_progress.clone();
        } else if let Some(closed) = slice
            .last_closed
            .as_ref()
            .filter(|c| Some(c.session) == self.session)
        {
            self.milestones = closed.milestones;
            self.read_progress = Some(closed.read_progress.clone());
            self.ended = true;
        } else if self.session.is_some() {
            self.ended = true;
        }
    }

    pub fn accepts(&self, session: Option<u64>) -> bool {
        self.session.is_some() && session == self.session && !self.ended
    }

    pub fn submitted(&mut self, now: Instant) {
        if self.session.is_some() && self.submitted.is_none() {
            self.submitted = Some(now);
            self.submitted_milestones = Some(self.milestones);
            self.pending_callback = true;
        }
    }

    pub fn callback(&mut self, now: Instant) {
        if self.pending_callback {
            self.callback = Some(now);
            self.pending_callback = false;
        }
    }

    #[cfg(target_os = "linux")]
    pub fn unmapped(&mut self) {
        self.pending_callback = false;
    }
    #[cfg(target_os = "linux")]
    pub fn submitted_frame(&self) -> bool {
        self.submitted.is_some()
    }
    pub fn completion(&self, now: Instant, elapsed: Duration) -> Option<&'static str> {
        if self.ended && self.callback.is_some() {
            Some("completed")
        } else if self.ended && self.submitted.is_none() {
            Some("screen_closed")
        } else if self
            .observed
            .is_some_and(|at| now.duration_since(at) >= SCREEN_TIMEOUT)
            || (self.ended
                && self.submitted.is_some_and(|at| {
                    self.callback.is_none() && now.duration_since(at) >= CALLBACK_TIMEOUT
                }))
            || elapsed >= Duration::from_secs(900)
        {
            Some("timeout")
        } else {
            None
        }
    }
    pub fn report(
        &self,
        reason: &'static str,
        aligned: Option<bool>,
        observed_countdown: Option<u8>,
    ) -> Report {
        let base = self.milestones.trigger_received;
        // Preserve the recognition that actually produced the first submitted frame even if
        // later log evidence withdraws or replaces the view.
        let mut read = self.submitted_milestones.unwrap_or(self.milestones);
        if self.submitted_milestones.is_none()
            && let Some(progress) = &self.read_progress
        {
            let attempts = progress.snapshot();
            if read.first_read_started.is_none() {
                read.first_read_started = attempts.first_read_started;
            }
            read.attempts = read.attempts.max(attempts.attempts);
        }
        let pre_read = if self.submitted.is_none() {
            self.read_progress.as_ref().map(ReadProgress::snapshot)
        } else {
            None
        };
        let offset = |value: Option<Instant>| {
            base.zip(value)
                .and_then(|(base, at)| at.checked_duration_since(base))
                .map(millis)
        };
        Report {
            schema: 1,
            check: "reward-overlay-latency",
            completion_reason: reason,
            outcome: if reason == "completed" && aligned == Some(true) {
                "ok"
            } else {
                "inconclusive"
            },
            trigger_source: source(self.milestones.trigger_source),
            count_source: source(self.milestones.count_source),
            alignment_confirmed: aligned,
            user_observed_countdown_seconds: observed_countdown,
            trigger_received_from_check_start_ms: self
                .check_started
                .zip(base)
                .and_then(|(start, at)| at.checked_duration_since(start))
                .map(millis),
            count_received_from_check_start_ms: self
                .check_started
                .zip(self.milestones.count_received)
                .and_then(|(start, at)| at.checked_duration_since(start))
                .map(millis),
            count_received_after_trigger_ms: offset(self.milestones.count_received),
            first_read_started_after_trigger_ms: offset(read.first_read_started),
            attempts: read.attempts,
            pre_read_stage: pre_read.map(|progress| stage(progress.stage)),
            first_pre_read_failure: pre_read.and_then(|progress| progress.first_failure.map(stage)),
            successful_burst_started_after_trigger_ms: offset(read.successful_burst_started),
            capture_started_after_trigger_ms: offset(read.capture_started),
            capture_duration_ms: read.capture_duration.map(millis),
            ocr_duration_ms: read.ocr_duration.map(millis),
            first_reward_submission_after_trigger_ms: offset(self.submitted),
            frame_callback_after_trigger_ms: offset(self.callback),
            relative_log_staleness_estimate_ms: self.milestones.trigger_staleness_estimate_ms,
        }
    }
}
#[cfg(any(target_os = "linux", test))]
fn stage(stage: PreReadStage) -> &'static str {
    match stage {
        PreReadStage::Waiting => "waiting",
        PreReadStage::Solo => "solo",
        PreReadStage::NoCatalogue => "no_catalogue",
        PreReadStage::StartingWorker => "starting_worker",
        PreReadStage::WorkerStartFailed => "worker_start_failed",
        PreReadStage::OpeningReader => "opening_reader",
        PreReadStage::ModelMissing => "model_missing",
        PreReadStage::ReaderUnavailable => "reader_unavailable",
        PreReadStage::ReaderOpenFailed => "reader_open_failed",
        PreReadStage::ReadStarted => "read_started",
    }
}

#[cfg(any(target_os = "linux", test))]
fn source(source: Option<LogSource>) -> Option<&'static str> {
    source.map(|source| match source {
        LogSource::EeLog => "ee_log",
        LogSource::ProtonDebugStr => "proton_debugstr",
    })
}

#[cfg(any(target_os = "linux", test))]
fn countdown(answer: &str) -> Option<u8> {
    let answer = answer.trim();
    if answer.is_empty() || !answer.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    answer.parse::<u8>().ok().filter(|&seconds| seconds <= 60)
}

#[cfg(target_os = "linux")]
pub fn ask_countdown() -> Option<u8> {
    use std::io::{self, BufRead, Read, Write};
    print!("Countdown seconds when the reward overlay first appeared (0–60; Enter if unknown): ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    io::stdin().lock().take(64).read_line(&mut line).ok()?;
    countdown(&line)
}

#[cfg(any(target_os = "linux", test))]
fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(any(target_os = "linux", test))]
#[derive(Serialize)]
pub struct Report {
    schema: u32,
    check: &'static str,
    completion_reason: &'static str,
    outcome: &'static str,
    trigger_source: Option<&'static str>,
    count_source: Option<&'static str>,
    alignment_confirmed: Option<bool>,
    user_observed_countdown_seconds: Option<u8>,
    trigger_received_from_check_start_ms: Option<u64>,
    count_received_from_check_start_ms: Option<u64>,
    count_received_after_trigger_ms: Option<u64>,
    first_read_started_after_trigger_ms: Option<u64>,
    attempts: u32,
    pre_read_stage: Option<&'static str>,
    first_pre_read_failure: Option<&'static str>,
    successful_burst_started_after_trigger_ms: Option<u64>,
    capture_started_after_trigger_ms: Option<u64>,
    capture_duration_ms: Option<u64>,
    ocr_duration_ms: Option<u64>,
    first_reward_submission_after_trigger_ms: Option<u64>,
    frame_callback_after_trigger_ms: Option<u64>,
    relative_log_staleness_estimate_ms: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_model_stage_is_a_fixed_diagnostic() {
        assert_eq!(stage(PreReadStage::ModelMissing), "model_missing");
        assert_eq!(stage(PreReadStage::NoCatalogue), "no_catalogue");
    }

    #[test]
    fn countdown_is_optional_and_bounded() {
        assert_eq!(countdown(" 6\n"), Some(6));
        for bad in [
            "",
            "unknown",
            "61",
            "-1",
            "6 seconds",
            "99999999999999999999",
        ] {
            assert_eq!(countdown(bad), None);
        }
    }

    #[test]
    fn one_screen_stays_bound_and_timeout_waits_until_after_selection() {
        let now = Instant::now();
        let mut p = Progress::new(now);
        p.observe(
            &RewardSlice {
                session: Some(1),
                ..Default::default()
            },
            now,
        );
        p.submitted(now);
        assert_eq!(p.completion(now + CALLBACK_TIMEOUT, CALLBACK_TIMEOUT), None);
        p.observe(
            &RewardSlice {
                session: Some(2),
                ..Default::default()
            },
            now + CALLBACK_TIMEOUT,
        );
        assert!(!p.accepts(Some(2)));
        assert_eq!(
            p.completion(now + CALLBACK_TIMEOUT, CALLBACK_TIMEOUT),
            Some("timeout")
        );
    }

    #[test]
    fn coalesced_closed_screen_produces_partial_report_and_ignores_older_screen() {
        use runtime::reward_session::ClosedDiagnostics;
        let start = Instant::now();
        let closed = ClosedDiagnostics {
            session: 1,
            milestones: Milestones {
                trigger_received: Some(start + Duration::from_millis(20)),
                count_received: Some(start + Duration::from_millis(30)),
                first_read_started: Some(start + Duration::from_millis(25)),
                attempts: 1,
                ..Default::default()
            },
            read_progress: ReadProgress::default(),
        };
        let mut p = Progress::new(start);
        p.observe(
            &RewardSlice {
                last_closed: Some(closed.clone()),
                ..Default::default()
            },
            start + Duration::from_millis(40),
        );
        assert_eq!(
            p.completion(start + Duration::from_millis(40), Duration::from_millis(40)),
            Some("screen_closed")
        );
        let report = serde_json::to_value(p.report("screen_closed", None, None)).unwrap();
        assert_eq!(report["trigger_received_from_check_start_ms"], 20);
        assert_eq!(report["count_received_after_trigger_ms"], 10);
        assert_eq!(report["first_read_started_after_trigger_ms"], 5);
        assert_eq!(report["attempts"], 1);
        assert!(report["first_reward_submission_after_trigger_ms"].is_null());
        let mut later_check = Progress::new(start + Duration::from_secs(1));
        later_check.observe(
            &RewardSlice {
                last_closed: Some(closed),
                ..Default::default()
            },
            start + Duration::from_secs(1),
        );
        assert_eq!(later_check.session, None);
    }

    #[test]
    fn check_retains_attempt_handle_after_screen_close() {
        let now = Instant::now();
        let progress = ReadProgress::default();
        let mut p = Progress::new(now);
        p.observe(
            &RewardSlice {
                session: Some(7),
                read_progress: Some(progress.clone()),
                ..Default::default()
            },
            now,
        );
        p.observe(&RewardSlice::default(), now);
        assert_eq!(p.read_progress, Some(progress));
        assert_eq!(
            serde_json::to_value(p.report("timeout", None, None)).unwrap()["attempts"],
            0
        );
    }

    #[test]
    fn submitted_read_is_retained_when_later_evidence_replaces_it() {
        let now = Instant::now();
        let mut p = Progress::new(now);
        let mut slice = RewardSlice {
            session: Some(1),
            milestones: Milestones {
                trigger_received: Some(now),
                capture_started: Some(now + Duration::from_millis(10)),
                capture_duration: Some(Duration::from_millis(11)),
                ocr_duration: Some(Duration::from_millis(12)),
                ..Default::default()
            },
            ..Default::default()
        };
        p.observe(&slice, now);
        p.submitted(now + Duration::from_millis(30));
        slice.milestones.capture_duration = Some(Duration::from_millis(99));
        slice.milestones.count_received = Some(now + Duration::from_millis(40));
        p.observe(&slice, now + Duration::from_millis(40));
        let report = serde_json::to_value(p.report("timeout", None, None)).unwrap();
        assert_eq!(report["capture_duration_ms"], 11);
        assert_eq!(report["ocr_duration_ms"], 12);
        assert_eq!(report["count_received_after_trigger_ms"], 40);
    }

    #[test]
    fn callback_is_distinct_from_submission_and_partial_report_is_safe() {
        let now = Instant::now();
        let mut p = Progress::new(now);
        p.observe(
            &RewardSlice {
                session: Some(1),
                milestones: Milestones {
                    trigger_received: Some(now),
                    ..Default::default()
                },
                ..Default::default()
            },
            now,
        );
        p.callback(now);
        p.submitted(now + Duration::from_millis(10));
        let partial = serde_json::to_value(p.report("timeout", None, None)).unwrap();
        assert_eq!(partial["first_reward_submission_after_trigger_ms"], 10);
        assert!(partial["frame_callback_after_trigger_ms"].is_null());
        assert!(partial["capture_started_after_trigger_ms"].is_null());
        p.callback(now + Duration::from_millis(20));
        assert_eq!(
            serde_json::to_value(p.report("completed", Some(true), Some(6))).unwrap()["frame_callback_after_trigger_ms"],
            20
        );
        let text = partial.to_string();
        for forbidden in ["path", "name", "error", "screenshot", "player"] {
            assert!(!text.contains(forbidden));
        }
    }
}
