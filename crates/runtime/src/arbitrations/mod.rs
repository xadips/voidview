//! Public scheduled Arbitration rotations and tier evidence.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub const VERIFIED_START: i64 = 1_727_884_800;
pub const VERIFIED_END: i64 = 1_886_486_400;
pub const HOUR: i64 = 3_600;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Rotation {
    pub start: i64,
    pub node: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    pub rotations: Vec<Rotation>,
    pub source: String,
}

impl Schedule {
    pub fn start(&self) -> i64 {
        self.rotations[0].start
    }
    pub fn end(&self) -> i64 {
        self.rotations.last().expect("validated schedule").start + HOUR
    }
    pub fn current(&self, now: i64) -> Option<usize> {
        if now < self.start() || now >= self.end() {
            return None;
        }
        usize::try_from((now - self.start()) / HOUR).ok()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Tiers {
    pub nodes: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArbitrationSlice {
    pub schedule: Option<Arc<Schedule>>,
    pub tiers: Option<Arc<Tiers>>,
    pub schedule_error: Option<String>,
    pub tiers_error: Option<String>,
    pub cached: bool,
    pub tiers_cached: bool,
}

fn node_valid(node: &str) -> bool {
    !node.is_empty()
        && node.len() <= 64
        && node.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Parse contiguous hourly UTC slots, requiring the verified baseline coverage.
pub fn parse_schedule(body: &[u8], source: &str) -> Result<Schedule, String> {
    let text = std::str::from_utf8(body).map_err(|_| "schedule is not UTF-8")?;
    let mut rotations: Vec<Rotation> = Vec::new();
    for line in text.lines() {
        let (time, node) = line
            .trim_end_matches('\r')
            .split_once(',')
            .ok_or("invalid schedule row")?;
        let start: i64 = time.parse().map_err(|_| "invalid schedule time")?;
        if start < 0
            || start % HOUR != 0
            || !node_valid(node)
            || rotations
                .last()
                .is_some_and(|last| last.start.checked_add(HOUR) != Some(start))
        {
            return Err("invalid or non-contiguous schedule".into());
        }
        rotations.push(Rotation {
            start,
            node: node.to_owned(),
        });
    }
    if rotations.first().is_none_or(|r| r.start > VERIFIED_START)
        || rotations
            .last()
            .and_then(|r| r.start.checked_add(HOUR))
            .is_none_or(|end| end < VERIFIED_END)
    {
        return Err("schedule does not cover the verified range".into());
    }
    Ok(Schedule {
        rotations,
        source: source.to_owned(),
    })
}

/// Parse the published JavaScript assignment as restricted data, without evaluating it.
pub fn parse_tiers(body: &[u8]) -> Result<Tiers, String> {
    let text = std::str::from_utf8(body).map_err(|_| "tiers are not UTF-8")?;
    let text = text
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let content = text
        .trim()
        .strip_prefix("window.arbyTiers = {")
        .and_then(|s| s.strip_suffix("};"))
        .ok_or("invalid tier assignment")?;
    let mut nodes = BTreeMap::new();
    let content = content.trim().strip_suffix(',').unwrap_or(content.trim());
    for row in content.split(',') {
        let row = row.trim();
        if row.is_empty() {
            return Err("empty tier row".into());
        }
        let (node, value) = row.split_once(':').ok_or("invalid tier row")?;
        let node = node.trim();
        let value = value
            .trim()
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .ok_or("invalid tier value")?;
        if !node_valid(node)
            || !matches!(value, "S" | "A" | "B" | "C" | "D")
            || nodes.insert(node.to_owned(), value.to_owned()).is_some()
        {
            return Err("invalid or duplicate tier".into());
        }
    }
    if nodes.is_empty() {
        return Err("empty tier map".into());
    }
    Ok(Tiers { nodes })
}

/// Network and persistence seam. Fetches run on disposable helper threads, commits only on the worker.
pub trait ArbitrationBackend: Send + Sync {
    fn available(&self) -> bool;
    fn has_cache(&self) -> bool {
        false
    }
    fn cached(&self) -> ArbitrationSlice;
    fn fetch_schedule(&self) -> Result<(Vec<u8>, String), String>;
    fn fetch_tiers(&self) -> Result<Vec<u8>, String>;
    fn commit_schedule(
        &self,
        body: Vec<u8>,
        source: String,
        order: u64,
    ) -> Result<Schedule, String>;
    fn commit_tiers(&self, body: Vec<u8>, order: u64) -> Result<Tiers, String>;
}

pub struct NoArbitrations;
impl ArbitrationBackend for NoArbitrations {
    fn available(&self) -> bool {
        false
    }
    fn cached(&self) -> ArbitrationSlice {
        ArbitrationSlice::default()
    }
    fn fetch_schedule(&self) -> Result<(Vec<u8>, String), String> {
        Err("No schedule source".into())
    }
    fn fetch_tiers(&self) -> Result<Vec<u8>, String> {
        Err("No tier source".into())
    }
    fn commit_schedule(&self, _: Vec<u8>, _: String, _: u64) -> Result<Schedule, String> {
        Err("No schedule source".into())
    }
    fn commit_tiers(&self, _: Vec<u8>, _: u64) -> Result<Tiers, String> {
        Err("No tier source".into())
    }
}

#[derive(Debug)]
pub enum Event {
    Stopped,
}

pub(crate) fn on_start(backend: &Arc<dyn ArbitrationBackend>, ctx: &mut crate::core::Ctx<'_>) {
    if !backend.available() && !backend.has_cache() {
        return;
    }
    let backend = Arc::clone(backend);
    let commands = ctx.command_sender();
    if let Err(error) = ctx.spawn(
        "arbitrations",
        crate::worker::Capability::Network,
        None,
        crate::core::Event::Arbitrations(Event::Stopped),
        move |cancel| {
            run(backend, cancel, commands);
            crate::core::Event::Arbitrations(Event::Stopped)
        },
    ) {
        tracing::warn!(%error, "could not start Arbitration worker");
    }
}

fn run(
    backend: Arc<dyn ArbitrationBackend>,
    cancel: &crate::worker::CancelToken,
    commands: std::sync::mpsc::Sender<crate::core::Command>,
) {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let mut slice = backend.cached();
    if !backend.available() {
        slice.schedule_error = Some("Network source unavailable".into());
        slice.tiers_error = Some("Network source unavailable".into());
    }
    let _ = commands.send(crate::core::Command::ArbitrationsUpdated(Box::new(
        slice.clone(),
    )));
    if !backend.available() {
        return;
    }
    let mut next_schedule = Instant::now();
    let mut next_tiers = Instant::now();
    let (mut schedule_failures, mut tiers_failures) = (0_u32, 0_u32);
    while !cancel.is_cancelled() {
        let schedule_due = Instant::now() >= next_schedule;
        let tiers_due = Instant::now() >= next_tiers;
        if !schedule_due && !tiers_due {
            if !cancel.sleep(
                next_schedule
                    .min(next_tiers)
                    .saturating_duration_since(Instant::now()),
            ) {
                break;
            }
            continue;
        }
        let (send, receive) = mpsc::channel();
        let helper = Arc::clone(&backend);
        let order =
            crate::worldstate::WorldstateAttempt::new(crate::worldstate::system_now_ms()).order;
        let started = std::thread::Builder::new()
            .name("voidview-arbitrations-fetch".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if schedule_due {
                        Download::Schedule(helper.fetch_schedule())
                    } else {
                        Download::Tiers(helper.fetch_tiers())
                    }
                }));
                let _ = send.send(outcome);
            });
        let result = if started.is_ok() {
            loop {
                match receive.recv_timeout(Duration::from_millis(250)) {
                    Ok(result) => break result.ok(),
                    Err(mpsc::RecvTimeoutError::Timeout) if !cancel.is_cancelled() => {}
                    Err(_) => return,
                }
            }
        } else {
            None
        };
        if cancel.is_cancelled() {
            break;
        }
        match result {
            Some(Download::Schedule(result)) => {
                let result =
                    result.and_then(|(body, source)| backend.commit_schedule(body, source, order));
                match result {
                    Ok(schedule) => {
                        slice.schedule = Some(Arc::new(schedule));
                        slice.schedule_error = None;
                        slice.cached = false;
                        schedule_failures = 0;
                    }
                    Err(error) => {
                        retain_schedule(&mut slice, &*backend, error);
                        schedule_failures = schedule_failures.saturating_add(1);
                    }
                }
                next_schedule = Instant::now() + retry_delay(schedule_failures);
            }
            Some(Download::Tiers(result)) => {
                let result = result.and_then(|body| backend.commit_tiers(body, order));
                match result {
                    Ok(tiers) => {
                        slice.tiers = Some(Arc::new(tiers));
                        slice.tiers_error = None;
                        slice.tiers_cached = false;
                        tiers_failures = 0;
                    }
                    Err(error) => {
                        retain_tiers(&mut slice, &*backend, error);
                        tiers_failures = tiers_failures.saturating_add(1);
                    }
                }
                next_tiers = Instant::now() + retry_delay(tiers_failures);
            }
            None if schedule_due => {
                retain_schedule(
                    &mut slice,
                    &*backend,
                    "Schedule fetch stopped unexpectedly".into(),
                );
                schedule_failures = schedule_failures.saturating_add(1);
                next_schedule = Instant::now() + retry_delay(schedule_failures);
            }
            None => {
                retain_tiers(
                    &mut slice,
                    &*backend,
                    "Tier fetch stopped unexpectedly".into(),
                );
                tiers_failures = tiers_failures.saturating_add(1);
                next_tiers = Instant::now() + retry_delay(tiers_failures);
            }
        }
        let _ = commands.send(crate::core::Command::ArbitrationsUpdated(Box::new(
            slice.clone(),
        )));
    }
}

fn retain_schedule(slice: &mut ArbitrationSlice, backend: &dyn ArbitrationBackend, error: String) {
    if let Some(saved) = backend.cached().schedule
        && slice
            .schedule
            .as_ref()
            .is_none_or(|current| saved.start() <= current.start() && saved.end() >= current.end())
    {
        slice.schedule = Some(saved);
        slice.cached = true;
    }
    slice.schedule_error = Some(error);
}

fn retain_tiers(slice: &mut ArbitrationSlice, backend: &dyn ArbitrationBackend, error: String) {
    if let Some(saved) = backend.cached().tiers {
        slice.tiers = Some(saved);
        slice.tiers_cached = true;
    }
    slice.tiers_error = Some(error);
}

enum Download {
    Schedule(Result<(Vec<u8>, String), String>),
    Tiers(Result<Vec<u8>, String>),
}

fn retry_delay(failures: u32) -> std::time::Duration {
    use std::time::Duration;
    if failures == 0 {
        Duration::from_secs(24 * 60 * 60)
    } else {
        Duration::from_secs((300_u64 << failures.saturating_sub(1).min(8)).min(6 * 60 * 60))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> String {
        (VERIFIED_START..VERIFIED_END)
            .step_by(HOUR as usize)
            .map(|at| format!("{at},SolNode1\n"))
            .collect()
    }

    #[test]
    fn schedule_requires_contiguous_verified_coverage() {
        let body = fixture();
        let schedule = parse_schedule(body.as_bytes(), "fixture").unwrap();
        assert_eq!(
            (schedule.start(), schedule.end()),
            (VERIFIED_START, VERIFIED_END)
        );
        assert_eq!(schedule.current(VERIFIED_START - 1), None);
        assert_eq!(schedule.current(VERIFIED_START), Some(0));
        assert_eq!(schedule.current(VERIFIED_START + HOUR), Some(1));
        assert_eq!(schedule.current(VERIFIED_END), None);
        let truncated = body.lines().skip(1).collect::<Vec<_>>().join("\n");
        assert!(parse_schedule(truncated.as_bytes(), "fixture").is_err());
        let gap = body.replacen(&format!("{},SolNode1\n", VERIFIED_START + HOUR), "", 1);
        assert!(parse_schedule(gap.as_bytes(), "fixture").is_err());
        assert!(parse_schedule(body.replace("SolNode1", "<bad>").as_bytes(), "fixture").is_err());
    }

    #[test]
    fn tiers_accept_only_restricted_complete_data() {
        let body =
            b"// credit\r\nwindow.arbyTiers = {\r\nSolNode1: \"S\",\r\nSolNode2: \"D\",\r\n};\r\n";
        let tiers = parse_tiers(body).unwrap();
        assert_eq!(tiers.nodes.get("SolNode1").map(String::as_str), Some("S"));
        for invalid in [
            "window.arbyTiers = {SolNode1: \"S\",,SolNode2: \"A\"};",
            "window.arbyTiers = {SolNode1: \"S\",SolNode1: \"A\"};",
            "window.arbyTiers = {SolNode1: \"X\"};",
            "window.arbyTiers = {SolNode1: \"S\"}; alert(1)",
            "window.arbyTiers = {SolNode1: \"S\"",
            "window.arbyTiers = {};",
        ] {
            assert!(parse_tiers(invalid.as_bytes()).is_err(), "{invalid}");
        }
    }
}
