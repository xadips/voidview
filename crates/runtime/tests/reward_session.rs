//! Reward session reads, slices and health through the runtime and scripted backends.
use crate::lock::lock;
use crate::setup::setup;
use crate::wait::{WAIT, wait_until};

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use runtime::access::{AccessIntent, AccessMode};
use runtime::fake::FakeBackend;
use runtime::reward_session::{
    Candidates, CardSource, PoolBasis, PreReadStage, Read, ReadCard, ReadError, ReadRequest,
    RewardBackend, RewardPhase, RewardReader, Timing,
};
use runtime::{
    Backends, HealthState, Intent, LogSource, LogStamp, Observation, Outcome, PlayerKey,
    RewardEvent, RewardSlice, Runtime, SliceId,
};
use warframe_acquisition::RelicRewardIndex;

const NOW: u64 = 1_800_000_000;

const RELIC_A: &str = "/Lotus/Types/Game/Projections/T1VoidProjectionLithA1Bronze";
const RELIC_B: &str = "/Lotus/Types/Game/Projections/T1VoidProjectionMesoB1Bronze";
const RELICS: &[u8] = br#"[
  {"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionLithA1Bronze","rewards":[
    {"item":{"name":"Braton Prime Blueprint"}},{"item":{"name":"Burston Prime Stock"}},
    {"item":{"name":"2X Forma Blueprint"}}]},
  {"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionMesoB1Bronze","rewards":[
    {"item":{"name":"Trumna Prime Blueprint"}},{"item":{"name":"Paris Prime String"}}]},
  {"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionNeoC1Bronze","rewards":[
    {"item":{"name":"Kuva"}}]}
]"#;

// ---- the scripted reader ----------------------------------------------------------------------

fn cards(names: &[&str]) -> Vec<ReadCard> {
    names
        .iter()
        .map(|name| ReadCard {
            name: (*name).to_owned(),
            confidence: 0.93,
        })
        .collect()
}

fn read_of(names: &[&str]) -> Result<Read, ReadError> {
    Ok(Read {
        win32_window: None,
        window_geometry: None,
        cards: cards(names),
        interface: "Full".to_owned(),
        capture: Duration::from_millis(7),
        ocr: Duration::from_millis(31),
    })
}

fn blank() -> Result<Read, ReadError> {
    Err(ReadError::Failed {
        reason: "a reward card read as blank".to_owned(),
        routine: true,
    })
}

#[derive(Default)]
struct Scripted {
    /// One entry per read; the last repeats.
    script: Mutex<VecDeque<Result<Read, ReadError>>>,
    opens: AtomicUsize,
    panic_read: std::sync::atomic::AtomicBool,
    reads: AtomicUsize,
    releases: AtomicUsize,
    requests: Mutex<Vec<(Option<usize>, PoolBasis, usize)>>,
    open_error: Mutex<Option<ReadError>>,
    open_error_once: Mutex<Option<ReadError>>,
    timing_gate: Mutex<Option<bool>>,
    timing_gate_changed: Condvar,
    timing_calls: AtomicUsize,
    open_gate: Mutex<Option<bool>>,
    open_gate_changed: Condvar,
    /// While set, the next read waits for `release_gate`.
    gate: Mutex<Option<bool>>,
    gate_changed: Condvar,
}

impl Scripted {
    fn new(script: Vec<Result<Read, ReadError>>) -> Arc<Self> {
        let scripted = Self::default();
        *lock(&scripted.script) = script.into();
        Arc::new(scripted)
    }

    fn hold_next_read(&self) {
        *lock(&self.gate) = Some(false);
    }

    fn release_gate(&self) {
        *lock(&self.gate) = Some(true);
        self.gate_changed.notify_all();
    }

    fn opens(&self) -> usize {
        self.opens.load(Ordering::SeqCst)
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    fn releases(&self) -> usize {
        self.releases.load(Ordering::SeqCst)
    }
}

struct Reader(Arc<Scripted>);

impl RewardReader for Reader {
    fn read(&mut self, request: &ReadRequest<'_>) -> Result<Read, ReadError> {
        let shared = &self.0;
        lock(&shared.requests).push((
            request.expected_cards,
            request.candidates.basis,
            request.candidates.pool.len(),
        ));
        // The result is fixed when the read starts: a held read returns what it saw.
        let result = {
            let mut script = lock(&shared.script);
            if script.len() > 1 {
                script.pop_front().expect("one left")
            } else {
                script.front().cloned().unwrap_or_else(blank)
            }
        };
        let mut gate = lock(&shared.gate);
        if matches!(*gate, Some(false)) {
            while matches!(*gate, Some(false)) {
                gate = shared
                    .gate_changed
                    .wait_timeout(gate, WAIT)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            *gate = None;
        }
        drop(gate);
        assert!(
            !shared.panic_read.swap(false, Ordering::SeqCst),
            "scripted reward panic"
        );
        shared.reads.fetch_add(1, Ordering::SeqCst);
        result
    }

    fn release(&mut self) {
        self.0.releases.fetch_add(1, Ordering::SeqCst);
    }
}

/// The backend the runtime holds; readers share the scripted state through its `Arc`.
struct Shared(Arc<Scripted>);

impl RewardBackend for Shared {
    fn open(&self) -> Result<Box<dyn RewardReader>, ReadError> {
        let error = lock(&self.0.open_error_once)
            .take()
            .or_else(|| lock(&self.0.open_error).clone());
        self.0.opens.fetch_add(1, Ordering::SeqCst);
        let mut gate = lock(&self.0.open_gate);
        while matches!(*gate, Some(false)) {
            gate = self
                .0
                .open_gate_changed
                .wait_timeout(gate, WAIT)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        *gate = None;
        drop(gate);
        if let Some(error) = error {
            return Err(error);
        }
        Ok(Box::new(Reader(Arc::clone(&self.0))))
    }

    fn timing(&self) -> Timing {
        self.0.timing_calls.fetch_add(1, Ordering::SeqCst);
        let mut gate = lock(&self.0.timing_gate);
        while matches!(*gate, Some(false)) {
            gate = self
                .0
                .timing_gate_changed
                .wait_timeout(gate, WAIT)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        *gate = None;
        drop(gate);
        Timing {
            interval: Duration::from_millis(5),
            deadline: Duration::from_millis(400),
        }
    }
}

// ---- the session ------------------------------------------------------------------------------

fn relics() -> RelicRewardIndex {
    RelicRewardIndex::from_wfcd_json(RELICS).expect("relics parse")
}

fn fake(mode: AccessMode, with_relics: bool) -> Arc<FakeBackend> {
    let fake = FakeBackend::new().with_setup(setup(mode)).with_clock(NOW);
    Arc::new(if with_relics {
        fake.with_cached_relic_catalog(relics(), NOW)
    } else {
        fake
    })
}

struct SessionKind;
type Session = crate::session::Session<SessionKind>;

impl Session {
    fn start(mode: AccessMode, reader: &Arc<Scripted>) -> Self {
        Self::with(fake(mode, true), reader, true)
    }

    fn with(fake: Arc<FakeBackend>, reader: &Arc<Scripted>, wait_for_relics: bool) -> Self {
        let backends = Backends {
            reward_session: Arc::new(Shared(Arc::clone(reader))),
            ..fake.backends()
        };
        let backends = backends;
        let session = Self::new(fake, backends);
        if wait_for_relics {
            wait_until("the relic catalogue", || {
                session
                    .runtime
                    .snapshot()
                    .slices
                    .collection
                    .relic_catalog
                    .is_some()
            });
        }
        session
    }

    fn run(&mut self, intent: impl Into<Intent>) -> Outcome {
        let id = self.runtime.dispatch(intent);
        self.finish(id)
    }

    fn sink(&self) -> runtime::ObservationSink {
        wait_until("the monitor sink", || !self.fake.monitor_sinks().is_empty());
        self.fake.monitor_sinks().pop().expect("a monitor ran")
    }

    fn log(&mut self, event: RewardEvent) {
        self.log_at(event, LogStamp::default());
    }

    fn log_at(&mut self, event: RewardEvent, at: LogStamp) {
        let sink = self.sink();
        assert!(sink.send(Observation::RewardScreen { event, at }));
        self.settle();
    }

    fn reward(&self) -> Arc<RewardSlice> {
        self.runtime.snapshot().slices.reward
    }

    fn health(&self) -> runtime::BackendHealth {
        self.runtime.snapshot().slices.health.rewards.clone()
    }

    fn wait_for_phase(&self, phase: RewardPhase) {
        wait_until(&format!("the {phase:?} phase"), || {
            self.reward().phase == phase
        });
    }

    fn names(&self) -> Vec<String> {
        self.reward().cards.iter().map(|c| c.name.clone()).collect()
    }
}

fn key(n: u8) -> PlayerKey {
    PlayerKey::new(format!("de1e7ed0000000000000000{n}"))
}

fn relics_loaded(paths: &[&str]) -> RewardEvent {
    RewardEvent::RelicsLoaded {
        relic_paths: paths.iter().map(|p| (*p).to_owned()).collect(),
    }
}

fn choices(expected: usize, local: Option<&str>) -> RewardEvent {
    RewardEvent::Choices {
        expected_choices: expected,
        local_reward_path: local.map(str::to_owned),
    }
}

fn complete(players: usize, local_reward: Option<&str>) -> RewardEvent {
    let order: Vec<PlayerKey> = (0..players)
        .map(|n| key(u8::try_from(n).unwrap()))
        .collect();
    RewardEvent::ResponsesComplete {
        responders: order.clone(),
        screen_order: order,
        local_reward_path: local_reward.map(str::to_owned),
        local_player: Some(key(0)),
    }
}

const BRATON_PATH: &str = "/Lotus/StoreItems/Types/Recipes/Weapons/BratonPrimeBlueprint";
const FORMA_PATH: &str = "/Lotus/StoreItems/Types/Recipes/Components/FormaBlueprint";
const FOUR: [&str; 4] = [
    "Braton Prime Blueprint",
    "2X Forma Blueprint",
    "Burston Prime Stock",
    "Trumna Prime Blueprint",
];

// ---- the tests --------------------------------------------------------------------------------
#[test]
fn a_reward_screen_is_read_in_screen_order_and_the_local_card_comes_from_the_log() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    assert_eq!(*session.reward(), RewardSlice::default());

    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    let armed = session.reward();
    assert_eq!(armed.phase, RewardPhase::Armed);
    assert_eq!(armed.pool, PoolBasis::Squad);
    assert_eq!(session.health().state, HealthState::Idle);

    session.log(complete(4, Some(BRATON_PATH)));
    session.wait_for_phase(RewardPhase::Resolved);
    session.log(choices(4, Some(BRATON_PATH)));

    let slice = session.reward();
    assert_eq!(slice.session, Some(1));
    assert_eq!(slice.expected_cards, Some(4));
    assert_eq!(
        slice.local_reward.as_deref(),
        Some("Braton Prime Blueprint")
    );
    assert_eq!(slice.interface.as_deref(), Some("Full"));
    assert_eq!(session.names(), FOUR);
    assert!(
        slice.cards[0].is_local,
        "the local player's card comes first"
    );
    assert_eq!(slice.cards[0].source, CardSource::Log);
    assert!(
        slice.cards[1..]
            .iter()
            .all(|c| c.source == CardSource::Ocr && !c.is_local)
    );
    let timings = slice.timings.expect("timings");
    assert_eq!((timings.capture_ms, timings.ocr_ms), (7, 31));
    assert_eq!(timings.attempts, 1);

    assert_eq!(reader.opens(), 1);
    wait_until("the release", || reader.releases() == 1);
}

#[test]
fn the_card_the_log_names_for_the_local_player_is_marked_with_the_log_as_source() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    // The cards are read before the log says whose is whose.
    session.log(RewardEvent::Opened);
    session.wait_for_phase(RewardPhase::Resolved);
    session.log(complete(4, Some(BRATON_PATH)));
    let slice = session.reward();
    assert_eq!(slice.phase, RewardPhase::Resolved);
    assert_eq!(slice.cards[0].source, CardSource::Log);
    assert!(slice.cards[0].is_local);
    assert!((slice.cards[0].confidence - 1.0).abs() < f32::EPSILON);
    assert!(
        slice.cards[1..]
            .iter()
            .all(|c| c.source == CardSource::Ocr && !c.is_local)
    );
}

#[test]
fn reward_application_preserves_source_order() {
    let names = ["Low Ducats", "First High", "Uncertain", "Second High"];
    let reader = Scripted::new(vec![Ok(Read {
        win32_window: None,
        window_geometry: None,
        cards: vec![
            ReadCard {
                name: names[0].into(),
                confidence: 0.8,
            },
            ReadCard {
                name: names[1].into(),
                confidence: 0.8,
            },
            ReadCard {
                name: names[2].into(),
                confidence: 0.79,
            },
            ReadCard {
                name: names[3].into(),
                confidence: 1.0,
            },
        ],
        interface: "Full".into(),
        capture: Duration::ZERO,
        ocr: Duration::ZERO,
    })]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A]));
    session.log(RewardEvent::Opened);
    session.wait_for_phase(RewardPhase::Resolved);
    assert_eq!(session.names(), names);
    let confidences: Vec<f32> = session
        .reward()
        .cards
        .iter()
        .map(|c| c.confidence)
        .collect();
    assert_eq!(confidences, [0.8, 0.8, 0.79, 1.0]);
}

#[test]
fn reward_observer_health_exposes_only_source_and_bounded_timing() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(RewardEvent::Opened);
    session.wait_for_phase(RewardPhase::Resolved);
    wait_until("the health row", || {
        session.health().state == HealthState::Ready
    });
    let health = session.health();
    assert!(
        health.message.starts_with("OCR reward reader ready ("),
        "{}",
        health.message
    );
    let ms: u64 = health
        .message
        .trim_start_matches("OCR reward reader ready (")
        .trim_end_matches(" ms)")
        .parse()
        .expect("a bounded number of milliseconds");
    assert!(ms <= 60_000);
    assert!(health.last_success.is_some());
    let shown = format!("{health:?}");
    for name in FOUR {
        assert!(!shown.contains(name), "{shown}");
    }
    assert!(
        !shown.contains("0x") && !shown.contains("/Lotus/"),
        "{shown}"
    );
}

#[test]
fn reads_that_fail_first_are_retried_until_the_cards_are_up() {
    let reader = Scripted::new(vec![blank(), blank(), read_of(&FOUR)]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(RewardEvent::Opened);
    session.wait_for_phase(RewardPhase::Resolved);
    assert_eq!(reader.reads(), 3);
    assert_eq!(session.reward().timings.expect("timings").attempts, 3);
    assert_eq!(reader.opens(), 1, "one reader serves the burst");
    wait_until("the release", || reader.releases() == 1);
}

#[test]
fn a_three_card_read_waits_for_the_log_and_is_then_accepted() {
    let three = [
        "Braton Prime Blueprint",
        "2X Forma Blueprint",
        "Burston Prime Stock",
    ];
    let reader = Scripted::new(vec![read_of(&three)]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(RewardEvent::Opened);
    wait_until("a few withheld reads", || reader.reads() >= 3);
    assert_eq!(session.reward().phase, RewardPhase::Reading);
    assert!(session.reward().cards.is_empty());
    let first = session
        .reward()
        .milestones
        .trigger_received
        .expect("first trigger");
    assert!(session.reward().milestones.count_received.is_none());

    session.log(choices(3, None));
    session.wait_for_phase(RewardPhase::Resolved);
    assert_eq!(session.names(), three);
    assert_eq!(session.reward().expected_cards, Some(3));
    let milestones = session.reward().milestones;
    assert_eq!(milestones.trigger_received, Some(first));
    assert!(milestones.count_received.unwrap() >= first);
    assert!(milestones.capture_started.is_some());
    assert_eq!(milestones.capture_duration, Some(Duration::from_millis(7)));
    assert_eq!(milestones.ocr_duration, Some(Duration::from_millis(31)));
    // Once known, the count is the only layout the reader is asked for.
    let requests = lock(&reader.requests).clone();
    assert_eq!(requests.first().map(|r| r.0), Some(None));
    assert_eq!(requests.last().map(|r| r.0), Some(Some(3)));
}

#[test]
fn first_trigger_and_count_preserve_their_source_and_receipt() {
    let reader = Scripted::new(vec![read_of(&FOUR[..3])]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    let trigger = Instant::now() - Duration::from_secs(2);
    let count = trigger + Duration::from_secs(1);
    session.log_at(
        RewardEvent::Opened,
        LogStamp {
            source: LogSource::ProtonDebugStr,
            observed_at: Some(trigger),
            stale_ms: 999,
            ..Default::default()
        },
    );
    session.log_at(
        choices(3, None),
        LogStamp {
            source: LogSource::EeLog,
            observed_at: Some(count),
            stale_ms: 17,
            ..Default::default()
        },
    );
    session.wait_for_phase(RewardPhase::Resolved);
    let milestones = session.reward().milestones;
    assert_eq!(milestones.trigger_received, Some(trigger));
    assert_eq!(milestones.trigger_source, Some(LogSource::ProtonDebugStr));
    assert_eq!(milestones.count_received, Some(count));
    assert_eq!(milestones.count_source, Some(LogSource::EeLog));
    assert_eq!(milestones.trigger_staleness_estimate_ms, None);
}

#[test]
fn an_incomplete_read_is_not_published_and_the_burst_gives_up() {
    let reader = Scripted::new(vec![read_of(&FOUR[..2])]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(choices(4, None));
    session.wait_for_phase(RewardPhase::Unread);
    assert!(session.reward().cards.is_empty());
    let milestones = session.reward().milestones;
    assert!(milestones.first_read_started.is_some());
    assert!(milestones.attempts > 0);
    assert!(milestones.capture_started.is_none());
    let health = session.health();
    assert_eq!(health.state, HealthState::Degraded);
    assert!(
        health.message.contains("different number of cards"),
        "{}",
        health.message
    );
    wait_until("the release", || reader.releases() == 1);
}

#[test]
fn a_solo_screen_is_not_read() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A]));
    session.log(choices(1, None));
    session.log(complete(1, None));
    let slice = session.reward();
    assert_eq!(slice.phase, RewardPhase::Unread);
    assert!(slice.cards.is_empty());
    assert_eq!((reader.opens(), reader.reads()), (0, 0));
}

#[test]
fn a_read_the_log_contradicts_afterwards_is_withdrawn_and_read_again() {
    let mut first = read_of(&FOUR).unwrap();
    first.win32_window = Some((123, 456));
    let reader = Scripted::new(vec![Ok(first), read_of(&FOUR[..3])]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(RewardEvent::Opened);
    session.wait_for_phase(RewardPhase::Resolved);
    assert_eq!(session.reward().win32_window, Some((123, 456)));
    let first_trigger = session.reward().milestones.trigger_received;
    let first_burst = session.reward().milestones.successful_burst_started;
    // The log says three: the four-card read was wrong.
    session.log(choices(3, None));
    session.wait_for_phase(RewardPhase::Resolved);
    assert_eq!(session.names(), FOUR[..3]);
    assert_eq!(session.reward().win32_window, None);
    assert_eq!(session.reward().expected_cards, Some(3));
    let milestones = session.reward().milestones;
    assert_eq!(milestones.trigger_received, first_trigger);
    assert!(milestones.successful_burst_started > first_burst);
    assert!(milestones.attempts >= 2);
}

#[test]
fn a_closed_screen_keeps_bounded_progress_for_a_blocked_read() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    reader.hold_next_read();
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(RewardEvent::Opened);
    wait_until("the read to block", || !lock(&reader.requests).is_empty());
    let retained = session
        .reward()
        .read_progress
        .clone()
        .expect("screen progress");
    session.log(RewardEvent::Closed);
    let mut idle = (*session.reward()).clone();
    let closed = idle.last_closed.take().expect("closed diagnostic");
    assert_eq!(idle, RewardSlice::default());
    assert!(closed.milestones.trigger_received.is_some());
    assert_eq!(closed.read_progress.snapshot().attempts, 1);
    assert_eq!(closed.milestones.attempts, 1);
    assert!(closed.milestones.first_read_started.is_some());
    let attempts = retained.snapshot();
    assert_eq!(attempts.attempts, 1);
    assert!(attempts.first_read_started.is_some());
    reader.release_gate();
    wait_until("reader released", || reader.releases() == 1);
    assert_eq!(retained.snapshot(), attempts);
}

#[test]
fn one_batch_open_count_and_close_remains_in_the_final_snapshot() {
    let reader = Scripted::new(vec![blank()]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    let stamp = Instant::now();
    let sink = session.sink();
    for event in [RewardEvent::Opened, choices(3, None), RewardEvent::Closed] {
        assert!(sink.send(Observation::RewardScreen {
            event,
            at: LogStamp {
                observed_at: Some(stamp),
                ..Default::default()
            },
        }));
    }
    session.settle();
    let reward = session.reward();
    assert_eq!(reward.phase, RewardPhase::Idle);
    assert!(reward.session.is_none());
    let closed = reward.last_closed.as_ref().expect("closed screen");
    assert_eq!(closed.milestones.trigger_received, Some(stamp));
    assert_eq!(closed.milestones.count_received, Some(stamp));
}

#[test]
fn closed_diagnostic_is_cleared_on_capture_downgrade() {
    let reader = Scripted::new(vec![blank()]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A]));
    session.log(RewardEvent::Opened);
    session.log(RewardEvent::Closed);
    assert!(session.reward().last_closed.is_some());
    assert_eq!(
        session.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Done
    );
    assert_eq!(*session.reward(), RewardSlice::default());
}

#[test]
fn closing_ends_the_screen_and_the_squad() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(RewardEvent::Opened);
    session.wait_for_phase(RewardPhase::Resolved);
    session.log(RewardEvent::Closed);
    let mut idle = (*session.reward()).clone();
    let closed = idle.last_closed.take().expect("closed diagnostic");
    assert_eq!(idle, RewardSlice::default());
    assert!(closed.milestones.trigger_received.is_some());
    let health = session.health();
    assert_eq!(health.state, HealthState::Idle);
    assert_eq!(health.message, "Waiting for a reward screen");
    assert!(health.last_success.is_some(), "the last read is remembered");

    // The next screen is a new one, read against its own squad.
    session.log(relics_loaded(&[RELIC_B]));
    session.log(RewardEvent::Opened);
    session.wait_for_phase(RewardPhase::Resolved);
    assert_eq!(session.reward().session, Some(2));
    let requests = lock(&reader.requests).clone();
    assert_eq!(
        requests.last().map(|r| (r.1, r.2)),
        Some((PoolBasis::Squad, 2))
    );
}

#[test]
fn a_result_of_an_older_screen_is_dropped() {
    // The first read sees the first screen's cards, every later one the second's.
    let reader = Scripted::new(vec![
        read_of(&["Braton Prime Blueprint", "Burston Prime Stock"]),
        read_of(&["Trumna Prime Blueprint", "Paris Prime String"]),
    ]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    reader.hold_next_read();
    session.log(RewardEvent::Opened);
    wait_until("the first read to start", || {
        !lock(&reader.requests).is_empty()
    });
    session.log(RewardEvent::Closed);
    session.log(relics_loaded(&[RELIC_B]));
    session.log(RewardEvent::Opened);
    reader.release_gate();
    session.wait_for_phase(RewardPhase::Resolved);
    thread::sleep(Duration::from_millis(50));
    session.settle();
    let slice = session.reward();
    assert_eq!(slice.session, Some(2));
    assert_eq!(slice.phase, RewardPhase::Resolved);
    assert!(
        slice
            .cards
            .iter()
            .all(|c| c.name != "Braton Prime Blueprint"),
        "{:?}",
        slice.cards
    );
}

#[test]
fn without_the_squads_relics_every_relic_reward_is_a_candidate_and_health_says_so() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(RewardEvent::Opened);
    session.wait_for_phase(RewardPhase::Resolved);
    assert_eq!(session.reward().pool, PoolBasis::Everything);
    let health = session.health();
    assert_eq!(health.state, HealthState::Degraded);
    assert!(
        health.message.contains("every relic reward"),
        "{}",
        health.message
    );
    let requests = lock(&reader.requests).clone();
    assert_eq!(requests[0].1, PoolBasis::Everything);
    assert_eq!(requests[0].2, 0, "no squad pool");

    // Relics whose paths the catalogue does not know say the same when they arm the session.
    session.log(RewardEvent::Closed);
    session.log(relics_loaded(&["/Lotus/Types/Game/Projections/Unknown"]));
    assert_eq!(session.reward().pool, PoolBasis::Everything);
    assert_eq!(session.health().state, HealthState::Degraded);
}

#[test]
fn without_a_relic_catalogue_nothing_is_read_and_health_says_so() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    let mut session = Session::with(fake(AccessMode::Overlay, false), &reader, false);
    session.log(relics_loaded(&[RELIC_A]));
    session.log(RewardEvent::Opened);
    let slice = session.reward();
    assert_eq!(slice.phase, RewardPhase::Unread);
    assert_eq!(slice.pool, PoolBasis::None);
    assert_eq!(session.health().state, HealthState::Degraded);
    assert!(session.health().message.contains("relic catalogue"));
    assert_eq!(reader.opens(), 0);
    let progress = slice.read_progress.as_ref().unwrap().snapshot();
    assert_eq!(progress.stage, PreReadStage::NoCatalogue);
    assert_eq!(progress.first_failure, Some(PreReadStage::NoCatalogue));
}

#[test]
fn closed_screen_retains_the_bounded_missing_model_reason() {
    let reader = Scripted::new(vec![]);
    *lock(&reader.open_error) = Some(ReadError::ModelMissing);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A]));
    session.log(RewardEvent::Opened);
    session.wait_for_phase(RewardPhase::Unread);
    session.log(RewardEvent::Closed);
    let closed = session.reward().last_closed.clone().unwrap();
    let progress = closed.read_progress.snapshot();
    assert_eq!(progress.attempts, 0);
    assert_eq!(progress.stage, PreReadStage::ModelMissing);
    assert_eq!(progress.first_failure, Some(PreReadStage::ModelMissing));
}

#[test]
fn count_queued_before_the_worker_starts_recovers_from_first_open_failure() {
    let reader = Scripted::new(vec![read_of(&FOUR[..3])]);
    *lock(&reader.open_error_once) = Some(ReadError::ModelMissing);
    *lock(&reader.timing_gate) = Some(false);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(RewardEvent::Opened);
    wait_until("worker startup held", || {
        reader.timing_calls.load(Ordering::SeqCst) == 1
    });
    session.log(choices(3, None));
    assert_eq!(reader.opens(), 0);
    *lock(&reader.timing_gate) = Some(true);
    reader.timing_gate_changed.notify_all();
    session.wait_for_phase(RewardPhase::Resolved);
    assert_eq!(session.names(), FOUR[..3]);
    assert_eq!(reader.opens(), 2);
    assert_eq!(
        session
            .reward()
            .read_progress
            .as_ref()
            .unwrap()
            .snapshot()
            .first_failure,
        Some(PreReadStage::ModelMissing)
    );
}

#[test]
fn count_arriving_during_a_missing_model_failure_retries_for_both_log_sources() {
    for source in [LogSource::EeLog, LogSource::ProtonDebugStr] {
        let reader = Scripted::new(vec![read_of(&FOUR[..3])]);
        *lock(&reader.open_error) = Some(ReadError::ModelMissing);
        *lock(&reader.open_gate) = Some(false);
        let mut session = Session::start(AccessMode::Overlay, &reader);
        session.log(relics_loaded(&[RELIC_A, RELIC_B]));
        let stamp = LogStamp {
            source,
            observed_at: Some(Instant::now()),
            ..LogStamp::default()
        };
        session.log_at(RewardEvent::Opened, stamp);
        wait_until("reader opening", || reader.opens() == 1);
        session.log_at(choices(3, None), stamp);
        assert_eq!(reader.reads(), 0);
        *lock(&reader.open_error) = None;
        *lock(&reader.open_gate) = Some(true);
        reader.open_gate_changed.notify_all();
        session.wait_for_phase(RewardPhase::Resolved);
        assert_eq!(session.names(), FOUR[..3]);
        assert_eq!(session.reward().milestones.trigger_source, Some(source));
        let progress = session.reward().read_progress.as_ref().unwrap().snapshot();
        assert_eq!(progress.first_failure, Some(PreReadStage::ModelMissing));
        assert_eq!(progress.stage, PreReadStage::ReadStarted);
        assert!(reader.opens() >= 2);
    }
}

#[test]
fn a_reader_that_cannot_be_built_fails_the_row_and_the_next_screen_tries_again() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    *lock(&reader.open_error) = Some(ReadError::Unavailable("the OCR model is missing".into()));
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(RewardEvent::Opened);
    session.wait_for_phase(RewardPhase::Unread);
    wait_until("the failed row", || {
        session.health().state == HealthState::Failed
    });
    assert!(session.health().message.contains("model is missing"));

    *lock(&reader.open_error) = None;
    session.log(RewardEvent::Closed);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(RewardEvent::Opened);
    session.wait_for_phase(RewardPhase::Resolved);
    wait_until("the ready row", || {
        session.health().state == HealthState::Ready
    });
}

#[test]
fn a_downgrade_to_companion_clears_the_view_and_leaves_the_row_off() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    let mut session = Session::start(AccessMode::Full, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(RewardEvent::Opened);
    session.wait_for_phase(RewardPhase::Resolved);

    // Full to Overlay still captures: the screen stays.
    assert_eq!(
        session.run(AccessIntent::SetAccessMode(AccessMode::Overlay)),
        Outcome::Done
    );
    assert_eq!(session.reward().phase, RewardPhase::Resolved);

    assert_eq!(
        session.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Done
    );
    session.settle();
    assert_eq!(*session.reward(), RewardSlice::default());
    let health = session.health();
    assert_eq!(health.state, HealthState::Off);
    assert_eq!(health.message, "prohibited by the access mode");

    // Back up: the row is released and a new screen is read.
    let retired_sinks = session.fake.monitor_sinks().len();
    assert_eq!(
        session.run(AccessIntent::SetAccessMode(AccessMode::Overlay)),
        Outcome::Done
    );
    wait_until("the replacement monitor sink", || {
        session.fake.monitor_sinks().len() > retired_sinks
    });
    assert_eq!(session.health().state, HealthState::Idle);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(RewardEvent::Opened);
    session.wait_for_phase(RewardPhase::Resolved);
}

#[test]
fn a_downgrade_joins_a_burst_that_is_reading() {
    let reader = Scripted::new(vec![blank()]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(RewardEvent::Opened);
    wait_until("a read", || reader.reads() >= 1);
    assert_eq!(
        session.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Done
    );
    session.settle();
    assert_eq!(*session.reward(), RewardSlice::default());
    assert_eq!(session.health().state, HealthState::Off);
    assert_eq!(reader.releases(), reader.opens(), "no session left open");
}

#[test]
fn player_keys_never_reach_the_slice_or_the_health_row() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(complete(4, Some(FORMA_PATH)));
    session.wait_for_phase(RewardPhase::Resolved);
    let shown = format!("{:?} {:?}", session.reward(), session.health());
    assert!(!shown.contains("de1e7ed0"), "{shown}");
}

#[test]
fn the_reward_view_is_ephemeral() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    let shared = fake(AccessMode::Overlay, true);
    {
        let mut session = Session::with(Arc::clone(&shared), &reader, true);
        session.log(relics_loaded(&[RELIC_A, RELIC_B]));
        session.log(RewardEvent::Opened);
        session.wait_for_phase(RewardPhase::Resolved);
    }
    let again = Session::with(shared, &reader, true);
    let slice = again.reward();
    assert!(slice.cards.is_empty());
    assert_eq!(slice.session, None);
    assert_eq!(*slice, RewardSlice::default());
}

#[test]
fn the_unavailable_backend_changes_nothing() {
    let fake = fake(AccessMode::Overlay, true);
    let runtime = Runtime::start(fake.backends()).expect("core thread");
    wait_until("the first publish", || {
        SliceId::ALL
            .into_iter()
            .all(|id| runtime.snapshot().epoch(id).get() > 0)
    });
    let epoch = runtime.snapshot().epoch(SliceId::Reward);
    wait_until("the monitor sink", || !fake.monitor_sinks().is_empty());
    let sink = fake.monitor_sinks().pop().expect("monitor");
    for event in [
        relics_loaded(&[RELIC_A]),
        RewardEvent::Opened,
        RewardEvent::Closed,
    ] {
        assert!(sink.send(Observation::RewardScreen {
            event,
            at: LogStamp::default()
        }));
    }
    runtime.flush().unwrap();
    assert_eq!(runtime.snapshot().epoch(SliceId::Reward), epoch);
    assert_eq!(
        runtime.snapshot().slices.health.rewards.state,
        HealthState::Idle
    );
}

#[test]
fn candidates_are_plain_data() {
    let candidates = Candidates::default();
    assert_eq!(candidates.basis, PoolBasis::None);
    assert!(candidates.pool.is_empty() && candidates.catalogue.is_empty());
}

// ---- the log changes what a read is judged against --------------------------------------------

const TRUMNA_PATH: &str = "/Lotus/StoreItems/Types/Recipes/Weapons/TrumnaPrimeBlueprint";
#[test]
fn the_rendered_count_outranks_the_roster_size() {
    let reader = Scripted::new(vec![read_of(&FOUR), read_of(&FOUR[..2])]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    reader.hold_next_read();
    session.log(complete(4, None));
    wait_until("the first read to start", || {
        !lock(&reader.requests).is_empty()
    });
    session.log(choices(2, None));
    reader.release_gate();
    session.wait_for_phase(RewardPhase::Resolved);
    let slice = session.reward();
    assert_eq!(slice.expected_cards, Some(2));
    assert_eq!(
        session.names(),
        FOUR[..2],
        "the roster's size must not outrank Choices"
    );
    assert_eq!(reader.reads(), 2);
}

#[test]
fn a_read_the_log_contradicted_while_it_ran_is_withheld_and_read_again() {
    let reader = Scripted::new(vec![read_of(&FOUR), read_of(&FOUR[..3])]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    reader.hold_next_read();
    session.log(RewardEvent::Opened);
    wait_until("the first read to start", || {
        !lock(&reader.requests).is_empty()
    });
    session.log(choices(3, None));
    reader.release_gate();
    session.wait_for_phase(RewardPhase::Resolved);
    assert_eq!(session.names(), FOUR[..3]);
    assert_eq!(reader.opens(), 2, "a second burst re-read it");
}

#[test]
fn events_during_a_burst_never_start_a_second_one() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    reader.hold_next_read();
    session.log(RewardEvent::Opened);
    wait_until("the read to start", || !lock(&reader.requests).is_empty());
    session.log(complete(4, None));
    session.log(choices(4, None));
    session.log(RewardEvent::Opened);
    assert_eq!(reader.opens(), 1);
    reader.release_gate();
    session.wait_for_phase(RewardPhase::Resolved);
    assert_eq!(reader.opens(), 1);
}

/// Drives `first_read_published_after_the_logged_reward`: the first read (held) is blank, the
/// second lacks the logged reward, the third shows it. Only the third publishes.
fn published_after_the_logged_reward(
    relics: &[&str],
    local_path: &str,
    missing: &[&str],
    showing: &[&str],
) -> Vec<String> {
    let reader = Scripted::new(vec![blank(), read_of(missing), read_of(showing)]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(relics));
    reader.hold_next_read();
    session.log(RewardEvent::Opened);
    wait_until("the first read to start", || {
        !lock(&reader.requests).is_empty()
    });
    session.log(choices(2, Some(local_path)));
    reader.release_gate();
    session.wait_for_phase(RewardPhase::Resolved);
    assert_eq!(
        reader.reads(),
        3,
        "the read without the logged reward was withheld"
    );
    session.names()
}

#[test]
fn first_read_published_after_the_logged_reward() {
    let published = published_after_the_logged_reward(
        &[RELIC_A, RELIC_B],
        BRATON_PATH,
        &["Burston Prime Stock", "Paris Prime String"],
        &["Braton Prime Blueprint", "Burston Prime Stock"],
    );
    assert_eq!(published, ["Braton Prime Blueprint", "Burston Prime Stock"]);
}

#[test]
fn a_read_missing_the_logged_reward_is_withheld_when_no_relic_resolved() {
    let published = published_after_the_logged_reward(
        &["/Lotus/Types/Game/Projections/Unknown"],
        TRUMNA_PATH,
        &["Burston Prime Stock", "Paris Prime String"],
        &["Trumna Prime Blueprint", "Burston Prime Stock"],
    );
    assert_eq!(published, ["Trumna Prime Blueprint", "Burston Prime Stock"]);
}

#[test]
fn a_read_missing_a_logged_blueprint_is_withheld() {
    for path in [
        TRUMNA_PATH,
        "/Lotus/StoreItems/Types/Recipes/Weapons/TrumnaPrime",
    ] {
        let published = published_after_the_logged_reward(
            &[RELIC_A, RELIC_B],
            path,
            &["Burston Prime Stock", "Paris Prime String"],
            &["Trumna Prime Blueprint", "Burston Prime Stock"],
        );
        assert_eq!(
            published,
            ["Trumna Prime Blueprint", "Burston Prime Stock"],
            "{path}"
        );
    }
}

#[test]
fn close_is_prompt_while_a_capture_is_still_in_flight() {
    let reader = Scripted::new(vec![read_of(&FOUR[..2])]);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    reader.hold_next_read();
    session.log(RewardEvent::Opened);
    wait_until("the read to start", || !lock(&reader.requests).is_empty());
    let started = Instant::now();
    session.log(RewardEvent::Closed);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "Closed waited for the read"
    );
    reader.release_gate();
    wait_until("the release", || reader.releases() == 1);
    session.settle();
    let mut idle = (*session.reward()).clone();
    let closed = idle.last_closed.take().expect("closed diagnostic");
    assert_eq!(idle, RewardSlice::default());
    assert!(closed.milestones.trigger_received.is_some());
}

#[test]
fn a_panicking_reward_worker_reports_failure_and_allows_a_later_read() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    reader.panic_read.store(true, Ordering::SeqCst);
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(complete(4, Some(BRATON_PATH)));
    wait_until("the failed reward worker", || {
        session.health().state == HealthState::Failed
    });
    assert_eq!(session.reward().phase, RewardPhase::Unread);
    assert_eq!(reader.releases(), 1);
    reader.panic_read.store(false, Ordering::SeqCst);
    session.log(choices(4, Some(BRATON_PATH)));
    session.wait_for_phase(RewardPhase::Resolved);
}

#[test]
fn newer_evidence_gets_a_new_burst_after_a_held_panic() {
    let reader = Scripted::new(vec![read_of(&FOUR)]);
    reader.panic_read.store(true, Ordering::SeqCst);
    reader.hold_next_read();
    let mut session = Session::start(AccessMode::Overlay, &reader);
    session.log(relics_loaded(&[RELIC_A, RELIC_B]));
    session.log(RewardEvent::Opened);
    wait_until("the first read to block", || {
        !lock(&reader.requests).is_empty()
    });
    session.log(choices(4, None));
    reader.release_gate();
    session.wait_for_phase(RewardPhase::Resolved);
    assert_eq!(reader.opens(), 2);
    assert_eq!(reader.releases(), 2);
}
