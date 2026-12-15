//! Convert process and EE.log updates into runtime observations, one tick at a time.
#[path = "engine_reward.rs"]
mod engine_reward;
use engine_reward::{canonical, observe_reward, relevant_reward};
#[path = "engine_riven.rs"]
mod riven;
#[path = "engine_wine.rs"]
mod wine;
use wine::duplicate_wine_record;
#[path = "engine_whisper.rs"]
mod whisper;
use riven::{
    RivenKind, RivenMarker, observe_ee_riven, observe_proton_riven, select_realtime_authority,
    withdraw_chat,
};
use std::collections::VecDeque;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use runtime_api::{
    BackendHealth, HealthState, KioskEvent, LogSource, LogStamp, Observation, RewardEvent,
};

use crate::config::Config;
use crate::discovery::{self, Candidate};
use crate::kiosk_log::{KioskLogMachine, is_kiosk_line};
use crate::lines::{
    ATTACH_GRACE_SECS, REWARD_STALE_LIMIT_MS, UptimeTracker, complete_lines,
    is_authoritative_uptime, is_inventory_sync_line, latest_session_start, leading_uptime_ms,
    rotation_keep_from, session_start_utc, stale_prefix_end,
};
use crate::picker_log::{PickerLog, PickerMarker};
use crate::process::{Detection, GameProcess, ProcessProbe};
use crate::proton;
use crate::reward_log::{RewardLogEvent, RewardLogMachine};
use crate::tail::{Chunk, Start, Tailer, read_tail};

/// What a recovered kiosk visit may have scrolled out of: enough to carry a visit's open marker
/// through the game's ordinary chatter, without replaying an evening into anything.
const KIOSK_TAIL_SCAN: u64 = 1024 * 1024;
const MISSION_TAIL_SCAN: u64 = 16 * 1024 * 1024;

/// The moment of a tick, on both clocks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Time {
    /// Milliseconds on a monotonic clock; only differences mean anything.
    pub mono_ms: u64,
    /// Seconds since the Unix epoch.
    pub unix_secs: u64,
}

/// Coalesces inventory-sync reports: the first one goes out at once, the rest wait for the
/// cooldown and go out as one.
#[derive(Debug)]
pub(crate) struct RefreshGate {
    cooldown_ms: u64,
    last: Option<u64>,
    pending: bool,
}

impl RefreshGate {
    pub(crate) const fn new(cooldown_ms: u64) -> Self {
        Self {
            cooldown_ms,
            last: None,
            pending: false,
        }
    }

    pub(crate) fn request(&mut self) {
        self.pending = true;
    }

    pub(crate) fn cancel(&mut self) {
        self.pending = false;
    }

    pub(crate) fn poll(&mut self, now_ms: u64) -> bool {
        let ready = self
            .last
            .is_none_or(|last| now_ms.saturating_sub(last) >= self.cooldown_ms);
        if self.pending && ready {
            self.pending = false;
            self.last = Some(now_ms);
            true
        } else {
            false
        }
    }
}

struct Session {
    process: GameProcess,
    attached_mono: u64,
    attached_unix: u64,
    tailer: Option<Tailer>,
    proton: Tailer,
    echoes: VecDeque<(u64, LogSource, u64)>,
    riven_echoes: VecDeque<(u64, LogSource, RivenKind, Option<u64>)>,
    riven_chat: crate::riven_chat::Machine,
    whisper_echoes: VecDeque<(u64, u64)>,
    riven_chat_proton_untimed: bool,
    wine_wide: VecDeque<(u64, (u32, u32), u64)>,
    /// A look for the log has happened since the process was attached.
    resolved_once: bool,
    last_resolve: Option<u64>,
    resolve_soon: bool,
    read_failed: bool,
    proton_observed: bool,
    /// The realtime Proton stream has delivered kiosk lines: EE.log's late copies are ignored.
    kiosk_proton: bool,
    private_history: bool,
    trade_activation: Option<u64>,
    trade_session_start: Option<u64>,
    trade_waiting_header: bool,
    trade: crate::engine_trade::TradeLog,
    picker: PickerLog,
    reward: RewardLogMachine,
    kiosk: KioskLogMachine,
    uptime: UptimeTracker,
    last_uptime_ms: Option<u64>,
}

impl Session {
    fn new(process: GameProcess, now: Time, config: &Config) -> Self {
        let log_dir = config
            .env
            .get("PROTON_LOG_DIR")
            .map_or_else(|| config.home.clone(), std::path::PathBuf::from);
        Self {
            process,
            attached_mono: now.mono_ms,
            attached_unix: now.unix_secs,
            tailer: None,
            proton: proton::source(log_dir.join("steam-230410.log"), now.unix_secs),
            echoes: VecDeque::new(),
            riven_echoes: VecDeque::new(),
            riven_chat: crate::riven_chat::Machine::default(),
            whisper_echoes: VecDeque::new(),
            riven_chat_proton_untimed: false,
            wine_wide: VecDeque::new(),
            resolved_once: false,
            last_resolve: None,
            resolve_soon: false,
            read_failed: false,
            proton_observed: false,
            kiosk_proton: false,
            private_history: false,
            trade_activation: None,
            trade_session_start: None,
            trade_waiting_header: false,
            trade: crate::engine_trade::TradeLog::default(),
            picker: PickerLog::default(),
            reward: RewardLogMachine::default(),
            kiosk: KioskLogMachine::default(),
            uptime: UptimeTracker::default(),
            last_uptime_ms: None,
        }
    }

    fn stamp(&self, stale_ms: u64) -> LogStamp {
        LogStamp {
            uptime_ms: self.last_uptime_ms,
            stale_ms,
            ..LogStamp::default()
        }
    }

    /// What the log narrates is over: close what it left open, forget the rest.
    fn close_screens(&mut self, out: &mut Vec<Observation>) {
        let stamp = self.stamp(0);
        if self.reward.reward_window_open() {
            out.push(Observation::RewardScreen {
                event: RewardEvent::Closed,
                at: stamp,
            });
        }
        if self.kiosk.is_open() {
            out.push(Observation::Kiosk {
                event: KioskEvent::Closed,
                at: stamp,
            });
        }
        self.trade = crate::engine_trade::TradeLog::default();
        self.trade_session_start = None;
        self.trade_waiting_header = false;
        self.picker.reset(stamp, out);
        withdraw_chat(self, out);
        self.reward = RewardLogMachine::default();
        self.kiosk = KioskLogMachine::default();
        self.kiosk_proton = false;
        self.uptime.reset();
        self.last_uptime_ms = None;
        self.echoes.clear();
        self.riven_echoes.clear();
        self.whisper_echoes.clear();
        self.wine_wide.clear();
    }
}

/// The monitor without its thread: feed it the time, get the observations to send.
pub struct Engine {
    config: Config,
    probe: Arc<dyn ProcessProbe>,
    gate: RefreshGate,
    announced: Option<bool>,
    last_probe: Option<u64>,
    probe_failed: bool,
    launcher: bool,
    session: Option<Session>,
    reported: Option<(HealthState, String)>,
    private_history: bool,
    trade_activation: Option<u64>,
}

impl Engine {
    pub fn new(config: Config, probe: Arc<dyn ProcessProbe>) -> Self {
        Self {
            gate: RefreshGate::new(duration_ms(config.sync_cooldown)),
            config,
            probe,
            announced: None,
            last_probe: None,
            probe_failed: false,
            launcher: false,
            session: None,
            reported: None,
            private_history: false,
            trade_activation: None,
        }
    }

    pub fn set_private_history(&mut self, enabled: bool) {
        if self.private_history != enabled {
            self.trade_activation = None;
        }
        self.private_history = enabled;
        if let Some(session) = &mut self.session {
            session.private_history = enabled;
            session.trade_activation = self.trade_activation;
            session.trade = crate::engine_trade::TradeLog::default();
            session.picker.clear_spend_history();
        }
    }

    /// Looks at the process and the log once, as of `now`.
    pub fn tick(&mut self, now: Time) -> Vec<Observation> {
        let mut out = Vec::new();
        if self.private_history && self.trade_activation.is_none() {
            self.trade_activation = Some(now.unix_secs);
            if let Some(session) = &mut self.session {
                session.trade_activation = self.trade_activation;
            }
        }
        if due(
            self.last_probe,
            now.mono_ms,
            duration_ms(self.config.process_interval),
        ) {
            self.last_probe = Some(now.mono_ms);
            match self.probe.probe() {
                Ok(detection) => {
                    self.probe_failed = false;
                    self.apply_detection(detection, now, &mut out);
                }
                Err(error) => {
                    // Not evidence that the game exited: keep what was last confirmed.
                    if !self.probe_failed {
                        tracing::warn!(error = %error.0, "the process table could not be read");
                    }
                    self.probe_failed = true;
                }
            }
        }
        if let Some(session) = &mut self.session {
            step_session(session, &self.config, &mut self.gate, now, &mut out);
            if !session.private_history {
                out.retain(|event| !matches!(event, Observation::RelicOpened { .. }));
            }
        }
        if self.gate.poll(now.mono_ms) {
            out.push(Observation::InventorySynced);
        }
        let health = self.health(now);
        let key = (health.state, health.message.clone());
        if self.reported.as_ref() != Some(&key) {
            self.reported = Some(key);
            out.push(Observation::LogMonitor(health));
        }
        out
    }

    fn apply_detection(&mut self, detection: Detection, now: Time, out: &mut Vec<Observation>) {
        self.launcher = detection.launcher;
        let running = detection.game.is_some();
        if self.announced != Some(running) {
            if running {
                tracing::info!("game process found");
            } else if self.announced == Some(true) {
                tracing::info!("game process gone, resetting");
            }
            self.announced = Some(running);
            out.push(Observation::GameProcess { running });
        }
        let current = self.session.as_ref().map(|session| session.process);
        match (current, detection.game) {
            (None, None) => {}
            (Some(_), None) => {
                if let Some(mut session) = self.session.take() {
                    session.close_screens(out);
                }
                self.gate.cancel();
            }
            (previous, Some(game)) => {
                if previous == Some(game) {
                    return;
                }
                if previous.is_some() {
                    out.push(Observation::GameReplaced);
                }
                if let Some(mut session) = self.session.take() {
                    session.close_screens(out);
                }
                let mut session = Session::new(game, now, &self.config);
                session.private_history = self.private_history;
                session.trade_activation = self.trade_activation;
                self.session = Some(session);
                // Attaching is itself a reason to read the inventory: the game may have synced
                // long before anything was watching.
                self.gate.cancel();
                self.gate.request();
            }
        }
    }

    fn health(&self, now: Time) -> BackendHealth {
        let Some(session) = &self.session else {
            return BackendHealth::new(
                HealthState::Idle,
                if self.launcher {
                    "Waiting for Warframe (the launcher is open)"
                } else {
                    "Waiting for Warframe"
                },
            );
        };
        let mut health = if session.read_failed {
            BackendHealth::new(HealthState::Failed, "EE.log could not be read")
        } else if session.tailer.is_some() {
            BackendHealth::new(HealthState::Ready, "Reading EE.log")
                .with_last_success(Some(now.unix_secs))
        } else if now.mono_ms.saturating_sub(session.attached_mono)
            < duration_ms(self.config.log_grace)
        {
            BackendHealth::new(HealthState::Idle, "Waiting for EE.log")
        } else {
            BackendHealth::new(
                HealthState::Degraded,
                "EE.log was not found for the running game",
            )
        };
        if session.proton_observed {
            health
                .message
                .push_str("; Proton reward debug strings observed this session");
        }
        health
    }
}

fn step_session(
    session: &mut Session,
    config: &Config,
    gate: &mut RefreshGate,
    now: Time,
    out: &mut Vec<Observation>,
) {
    let resolve_every = duration_ms(config.resolve_interval);
    if session.resolve_soon || due(session.last_resolve, now.mono_ms, resolve_every) {
        session.last_resolve = Some(now.mono_ms);
        session.resolve_soon = false;
        follow(session, discovery::resolve(&config.home, &config.env), out);
    }
    let ee_bytes = poll_ee(session, out);
    let mut proton_lines = VecDeque::new();
    let mut kiosk_lines = Vec::new();
    let mut picker_lines = Vec::new();
    let mut riven_lines = Vec::new();
    let mut whisper_lines = Vec::new();
    let prior_identity = session.proton.identity().map(str::to_owned);
    let mut proton_new_file = false;
    if let Ok(chunk) = session.proton.poll() {
        proton_new_file = prior_identity
            .as_deref()
            .zip(session.proton.identity())
            .is_some_and(|(before, after)| before != after);
        if chunk.replaced {
            if prior_identity.is_some() {
                withdraw_chat(session, out);
            }
            session.echoes.clear();
            session.riven_echoes.clear();
            session.wine_wide.clear();
            session.kiosk_proton = false;
            if prior_identity.is_some() {
                session.picker.proton_replaced();
            }
        }
        for line in complete_lines(&chunk.bytes) {
            let record = std::str::from_utf8(line).ok().and_then(proton::parse);
            if let Some(record) = record {
                if duplicate_wine_record(session, &record, now.mono_ms) {
                    continue;
                }
                kiosk_lines.extend(
                    record
                        .text
                        .lines()
                        .filter(|line| is_kiosk_line(line))
                        .map(str::to_owned),
                );
                picker_lines.extend(record.text.lines().filter_map(PickerMarker::parse));
                let remaining = 128 - whisper_lines.len();
                whisper_lines.extend(
                    record
                        .text
                        .lines()
                        .filter_map(whisper::tab_hash)
                        .take(remaining),
                );
                let remaining = 128 - riven_lines.len();
                riven_lines.extend(
                    record
                        .text
                        .lines()
                        .filter_map(RivenMarker::parse)
                        .take(remaining),
                );
                for line in record.text.lines().filter(|line| relevant_reward(line)) {
                    if proton_lines.len() == 512 {
                        break;
                    }
                    proton_lines.push_back(line.to_owned());
                }
            }
        }
    }
    for line in kiosk_lines {
        observe_proton_kiosk(session, &line, out);
    }
    let mut pending = PendingProton {
        picker: picker_lines,
        rewards: proton_lines,
        riven: riven_lines,
        whispers: whisper_lines,
        new_file: proton_new_file,
    };
    read_lines(session, gate, &ee_bytes, &mut pending, now, out);
    observe_proton_riven(session, pending.riven, now, out);
    for hash in pending.whispers {
        let mut at = session.stamp(0);
        at.source = LogSource::ProtonDebugStr;
        whisper::observe(session, hash, at, now, out);
    }
    while let Some(line) = pending.rewards.pop_front() {
        observe_reward(
            session,
            &line,
            LogSource::ProtonDebugStr,
            0,
            false,
            now,
            out,
        );
    }
}

fn poll_ee(session: &mut Session, out: &mut Vec<Observation>) -> Vec<u8> {
    let polled = session.tailer.as_mut().map(Tailer::poll);
    let mut ee_bytes = Vec::new();
    if let Some(polled) = polled {
        match polled {
            Ok(Chunk { bytes, replaced }) => {
                if session.read_failed {
                    tracing::info!("EE.log is readable again");
                    session.read_failed = false;
                }
                if replaced {
                    session.close_screens(out);
                    session.trade_session_start = trade_head_session_start(session);
                    session.trade_waiting_header = session.trade_session_start.is_none();
                }
                ee_bytes = bytes;
            }
            Err(error) => {
                if !session.read_failed {
                    tracing::warn!(error = %error.0, "EE.log could not be read");
                    session.resolve_soon = true;
                }
                session.read_failed = true;
            }
        }
    }
    ee_bytes
}

/// Points the session at `candidate`: the first log found beside a game that is already writing
/// it is followed from its end; any later one is new, and is read from its beginning.
fn follow(session: &mut Session, candidate: Option<Candidate>, out: &mut Vec<Observation>) {
    let first_look = !session.resolved_once;
    session.resolved_once = true;
    let Some(candidate) = candidate else {
        return;
    };
    if session
        .tailer
        .as_ref()
        .is_some_and(|tailer| tailer.path() == candidate.path)
    {
        return;
    }
    if session.tailer.is_some() {
        tracing::info!(source = ?candidate.source, "following another EE.log");
        session.close_screens(out);
    } else {
        tracing::info!(source = ?candidate.source, "following EE.log");
    }
    let start = if first_look {
        Start::End
    } else {
        Start::Beginning
    };
    if first_look {
        adopt_open_kiosk(session, &candidate, out);
        adopt_current_mission(session, &candidate);
    }
    session.trade_session_start = read_trade_head(&candidate.path);
    session.trade_waiting_header = session.trade_session_start.is_none();
    session.read_failed = false;
    session.tailer = Some(Tailer::new(
        candidate.path,
        start,
        Some(session.attached_unix),
    ));
}

/// Recover mission and relic-spend context from a validated current-session log.
/// No picker or reward UI events are replayed.
fn adopt_current_mission(session: &mut Session, candidate: &Candidate) {
    let modified = candidate
        .modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    if modified < session.attached_unix.saturating_sub(120) {
        return;
    }
    let tail = read_tail(&candidate.path, MISSION_TAIL_SCAN);
    let Some((offset, started)) = latest_session_start(&tail)
        .or_else(|| read_head_session_start(&candidate.path).map(|started| (0, started)))
    else {
        return;
    };
    let current = &tail[offset..];
    let Some(uptime) = crate::lines::complete_lines(current)
        .iter()
        .rev()
        .find_map(|line| leading_uptime_ms(line))
    else {
        return;
    };
    let observed_unix = started.saturating_add(uptime / 1000);
    if observed_unix.abs_diff(session.attached_unix) > 120 {
        return;
    }
    session.picker.adopt_mission(current, started);
}

/// A kiosk already on screen when the monitor attached left its open marker in the past. Fold
/// the recent tail once to adopt it, if the log is from this session at all.
fn adopt_open_kiosk(session: &mut Session, candidate: &Candidate, out: &mut Vec<Observation>) {
    let modified = candidate
        .modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    if modified < session.attached_unix.saturating_sub(ATTACH_GRACE_SECS) {
        return;
    }
    let tail = read_tail(&candidate.path, KIOSK_TAIL_SCAN);
    let Some(keep) = kiosk_tail_keep_from(&candidate.path, &tail, session.attached_unix) else {
        return;
    };
    if KioskLogMachine::state_after(&tail[keep..]) {
        session.kiosk.adopt_open();
        out.push(Observation::Kiosk {
            event: KioskEvent::Opened,
            at: session.stamp(0),
        });
    }
}

fn kiosk_tail_keep_from(path: &Path, tail: &[u8], attached_unix: u64) -> Option<usize> {
    let metadata = fs::metadata(path).ok();
    let created = metadata
        .as_ref()
        .and_then(|meta| meta.created().ok())
        .and_then(|created| created.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|since| since.as_secs());
    // A log longer than KIOSK_TAIL_SCAN has its [UTC: ...] header before the tail; read the top
    // so long sessions still get a wall-clock floor when the tail carries no newer header.
    if latest_session_start(tail).is_none()
        && metadata
            .as_ref()
            .is_some_and(|meta| meta.len() > KIOSK_TAIL_SCAN)
        && let Some(session_start) = read_head_session_start(path)
    {
        let floor = attached_unix.saturating_sub(ATTACH_GRACE_SECS);
        return stale_prefix_end(tail, session_start, floor);
    }
    rotation_keep_from(tail, created, Some(attached_unix))
}

fn read_trade_head(path: &Path) -> Option<u64> {
    let file = fs::File::open(path).ok()?;
    let mut head = Vec::new();
    file.take(4096).read_to_end(&mut head).ok()?;
    crate::engine_trade::session_header(&head)
}

fn trade_head_session_start(session: &Session) -> Option<u64> {
    read_trade_head(session.tailer.as_ref()?.path())
}

fn read_head_session_start(path: &Path) -> Option<u64> {
    let file = fs::File::open(path).ok()?;
    let mut head = Vec::new();
    file.take(4096).read_to_end(&mut head).ok()?;
    session_start_utc(&head)
}

fn reset_for_uptime_restart(
    session: &mut Session,
    pending: &mut PendingProton,
    was_open: bool,
    now: Time,
    out: &mut Vec<Observation>,
) {
    if was_open && session.reward.reward_window_open() {
        out.push(Observation::RewardScreen {
            event: RewardEvent::Closed,
            at: session.stamp(0),
        });
    }
    withdraw_chat(session, out);
    session.reward = RewardLogMachine::default();
    session.trade = crate::engine_trade::TradeLog::default();
    session.trade_session_start = None;
    session.trade_waiting_header = true;
    session.echoes.clear();
    session.riven_echoes.clear();
    session.wine_wide.clear();
    session.proton_observed = false;
    session.kiosk_proton = false;
    let at = session.stamp(0);
    session.picker.reset(at, out);
    session
        .picker
        .proton(&mut pending.picker, now.mono_ms, now.unix_secs, out);
}

struct PendingProton {
    picker: Vec<PickerMarker>,
    rewards: VecDeque<String>,
    riven: Vec<RivenMarker>,
    whispers: Vec<u64>,
    new_file: bool,
}

fn discard_old_proton(session: &mut Session, pending: &mut PendingProton) {
    pending.rewards.clear();
    pending.whispers.clear();
    pending.picker.clear();
    pending
        .riven
        .retain(|marker| matches!(marker.kind, RivenKind::Chat(_)));
    session.proton.discard_pending();
}

fn observe_trade_header(session: &mut Session, line: &[u8], uptime: Option<u64>) {
    if session.trade_waiting_header {
        if let Some(started) = crate::engine_trade::session_header(line) {
            session.trade_session_start = Some(started);
            session.trade_waiting_header = false;
        } else if uptime.is_some_and(|up| up > 10_000) {
            session.trade_waiting_header = false;
        }
    }
}

fn observe_trade(
    session: &mut Session,
    text: &str,
    uptime: Option<u64>,
    stale_ms: u64,
    now: Time,
    out: &mut Vec<Observation>,
) {
    let clock_fresh = session
        .trade_session_start
        .zip(session.last_uptime_ms)
        .is_some_and(|(start, up)| start.saturating_add(up / 1000).abs_diff(now.unix_secs) <= 120);
    let before_activation = uptime
        .zip(session.trade_session_start)
        .zip(session.trade_activation)
        .is_some_and(|((up, start), activation)| start.saturating_add(up / 1000) < activation);
    if !clock_fresh || before_activation {
        session.trade = crate::engine_trade::TradeLog::default();
    }
    if session.private_history
        && session.trade_activation.is_some()
        && clock_fresh
        && !before_activation
        && let Some(started) = session.trade_session_start
        && let Some(trade) = session.trade.observe(
            text,
            uptime,
            stale_ms,
            started
                .saturating_add(uptime.unwrap_or(0) / 1000)
                .saturating_add(stale_ms / 1000),
        )
    {
        out.push(Observation::TradeCompleted(trade));
    }
}

fn read_lines(
    session: &mut Session,
    gate: &mut RefreshGate,
    bytes: &[u8],
    pending: &mut PendingProton,
    now: Time,
    out: &mut Vec<Observation>,
) {
    let lines = complete_lines(bytes);
    let was_open = session.reward.reward_window_open();
    let uptimes: Vec<Option<u64>> = lines.iter().map(|line| leading_uptime_ms(line)).collect();
    let (staleness, restart_at) =
        session
            .uptime
            .observe_batch_split(&uptimes, now.mono_ms, |index| {
                is_authoritative_uptime(lines[index])
            });
    // Matching text cannot distinguish an old session from the new one. At a rollback,
    // only a newly identified Proton file qualifies; otherwise EE supplies this batch.
    if restart_at.is_some() && !pending.new_file {
        discard_old_proton(session, pending);
    }
    if restart_at.is_none() {
        session
            .picker
            .proton(&mut pending.picker, now.mono_ms, now.unix_secs, out);
    }
    select_realtime_authority(session, &pending.riven);
    let mut alignments = 0;
    let mut riven_alignments = 0;
    for (index, ((line, uptime), stale_ms)) in
        lines.into_iter().zip(uptimes).zip(staleness).enumerate()
    {
        if restart_at == Some(index) {
            reset_for_uptime_restart(session, pending, was_open, now, out);
        }
        if uptime.is_some() {
            session.last_uptime_ms = uptime;
        }
        observe_trade_header(session, line, uptime);
        if is_inventory_sync_line(line) {
            gate.request();
        }
        let text = String::from_utf8_lossy(line);
        // Align the two streams on common records, retaining EE-only precursors in order.
        let pre_restart = restart_at.is_some_and(|restart| index < restart);
        let align = !pre_restart && alignments < 512 && relevant_reward(&text);
        if align {
            alignments += 1;
        }
        if align
            && let Some(index) = pending
                .rewards
                .iter()
                .position(|candidate| canonical(candidate) == canonical(&text))
        {
            for _ in 0..=index {
                if let Some(candidate) = pending.rewards.pop_front() {
                    observe_reward(
                        session,
                        &candidate,
                        LogSource::ProtonDebugStr,
                        0,
                        false,
                        now,
                        out,
                    );
                }
            }
        } else if align
            && !session.reward.reward_window_open()
            && !text.contains("OpenVoidProjectionRewardScreen")
            && text.contains("ProjectionRewardChoice.lua:")
            && let Some(index) = pending
                .rewards
                .iter()
                .position(|candidate| candidate.contains("OpenVoidProjectionRewardScreen"))
        {
            for _ in 0..=index {
                if let Some(candidate) = pending.rewards.pop_front() {
                    observe_reward(
                        session,
                        &candidate,
                        LogSource::ProtonDebugStr,
                        0,
                        false,
                        now,
                        out,
                    );
                }
            }
        }
        let at = session.stamp(stale_ms);
        observe_reward(
            session,
            &text,
            LogSource::EeLog,
            stale_ms,
            pre_restart,
            now,
            out,
        );
        if !pre_restart {
            observe_trade(session, &text, uptime, stale_ms, now, out);
            let mut riven_at = at;
            riven_at.uptime_ms = uptime;
            observe_ee_riven(
                session,
                &text,
                riven_at,
                now,
                &mut pending.riven,
                &mut riven_alignments,
                out,
            );
            session
                .picker
                .ee(&text, at, now.mono_ms, now.unix_secs, out);
            if let Some(hash) = whisper::tab_hash(&text) {
                whisper::observe(session, hash, at, now, out);
            }
        }
        if !session.kiosk_proton
            && let Some(event) = session.kiosk.observe_line(&text)
        {
            out.push(Observation::Kiosk { event, at });
        }
    }
}

/// Kiosk markers from the realtime Proton stream. Once one arrives, it is the only source: the
/// EE.log copies come seconds late and would replay finished visits.
fn observe_proton_kiosk(session: &mut Session, line: &str, out: &mut Vec<Observation>) {
    let mut at = session.stamp(0);
    at.source = LogSource::ProtonDebugStr;
    at.uptime_ms = leading_uptime_ms(line.as_bytes());
    if !session.kiosk_proton {
        session.kiosk_proton = true;
        tracing::debug!("kiosk events now come from the Proton stream");
        // A visit adopted from the EE.log tail may be stale; a fresh open marker proves it ended.
        if session.kiosk.is_open()
            && KioskLogMachine::default().observe_line(line) == Some(KioskEvent::Opened)
        {
            session.kiosk = KioskLogMachine::default();
            out.push(Observation::Kiosk {
                event: KioskEvent::Closed,
                at,
            });
        }
    }
    if let Some(event) = session.kiosk.observe_line(line) {
        out.push(Observation::Kiosk { event, at });
    }
}

fn due(last: Option<u64>, now_ms: u64, every_ms: u64) -> bool {
    last.is_none_or(|last| now_ms.saturating_sub(last) >= every_ms)
}

fn duration_ms(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
