//! Kiosk events and reads through the runtime with scripted backends.
use crate::lock::lock;
use crate::wait::{WAIT, wait_until};

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use capture::{
    BufferSize, FrameGeometry, LogicalRect, OutputInfo, Scale120, SourceKind, Transform,
};
use runtime::access::{AccessIntent, AccessMode, PersistedSetup, Preferences};
use runtime::collection::{CollectionIntent, CollectionRow, InventoryRead};
use runtime::fake::FakeBackend;
use runtime::kiosk_poller::{
    ChipRect, KIOSK_CLOSE_GRACE, KioskBackend, KioskBasketRow, KioskCancel, KioskCell, KioskPoll,
    KioskRead, KioskState, LookFailure, LookReport, StartError,
};
use runtime::{
    HealthState, Intent, IntentId, KioskEvent, KioskSlice, LogStamp, Observation, Outcome, Runtime,
    SliceId, Subscription,
};

const GRACE: Duration = Duration::from_millis(150);

#[test]
fn default_grace_allows_the_recorded_sale_rebuild() {
    assert_eq!(KIOSK_CLOSE_GRACE, Duration::from_secs(2));
}

/// What the scripted poll did, shared with the test.
#[derive(Debug, Default)]
struct Counters {
    starts: AtomicU64,
    looks: AtomicU64,
    resets: AtomicU64,
    releases: AtomicU64,
    hold_start: AtomicBool,
    hold_release: AtomicBool,
    panic_release: AtomicBool,
    /// While set, a look waits (until cancelled) before it answers.
    hold: AtomicBool,
    panic_next: AtomicBool,
    block_after_cancel: AtomicBool,
    /// The most polls that were ever inside `look` at once.
    most_inside: AtomicU64,
    inside: AtomicU64,
}

#[derive(Debug)]
struct ScriptedLook {
    result: Result<LookReport, LookFailure>,
    /// Hold the following look until the test observes this result.
    hold_after: bool,
}

struct Scripted {
    counters: Arc<Counters>,
    script: Arc<Mutex<VecDeque<ScriptedLook>>>,
    needs_catalogue: bool,
    fail_start: Mutex<Option<StartError>>,
}

#[derive(Debug)]
struct Poll {
    counters: Arc<Counters>,
    script: Arc<Mutex<VecDeque<ScriptedLook>>>,
}

fn still() -> LookReport {
    LookReport {
        geometry: None,
        scroll: Some(0),
        read: None,
        revalidated: false,
        grid_absent: false,
        latency: Duration::from_millis(100),
        engine: "fake/rten".into(),
        interface: "full".into(),
    }
}

fn cell(col: u32, row: u32, name: &str) -> KioskCell {
    KioskCell {
        col,
        row,
        name: name.into(),
        score: 1.0,
        rect: ChipRect {
            x: 10 + col * 200,
            y: 300 + row * 220,
            width: 190,
            height: 60,
        },
    }
}

fn reading(names: &[&str], scroll_dy: i32) -> LookReport {
    LookReport {
        read: Some(KioskRead {
            grid: None,
            cells: names
                .iter()
                .enumerate()
                .map(|(i, name)| cell(i as u32, 0, name))
                .collect(),
            basket: Vec::new(),
            scroll_dy,
        }),
        ..still()
    }
}

impl KioskPoll for Poll {
    fn look(&mut self, cancel: &KioskCancel<'_>) -> Result<LookReport, LookFailure> {
        let inside = self.counters.inside.fetch_add(1, Ordering::SeqCst) + 1;
        self.counters
            .most_inside
            .fetch_max(inside, Ordering::SeqCst);
        while self.counters.hold.load(Ordering::SeqCst) && !cancel.is_cancelled() {
            thread::sleep(Duration::from_millis(1));
        }
        while self.counters.block_after_cancel.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        thread::sleep(Duration::from_millis(3));
        self.counters.looks.fetch_add(1, Ordering::SeqCst);
        if self.counters.panic_next.swap(false, Ordering::SeqCst) {
            self.counters.hold.store(true, Ordering::SeqCst);
            self.counters.inside.fetch_sub(1, Ordering::SeqCst);
            panic!("scripted kiosk look panic");
        }
        let look = lock(&self.script)
            .pop_front()
            .unwrap_or_else(|| ScriptedLook {
                result: Ok(still()),
                hold_after: false,
            });
        if look.hold_after {
            self.counters.hold.store(true, Ordering::SeqCst);
        }
        self.counters.inside.fetch_sub(1, Ordering::SeqCst);
        look.result
    }

    fn reset(&mut self) {
        self.counters.resets.fetch_add(1, Ordering::SeqCst);
    }
}

impl KioskBackend for Scripted {
    fn needs_catalogue(&self) -> bool {
        self.needs_catalogue
    }

    fn start(&self) -> Result<Box<dyn KioskPoll>, StartError> {
        self.counters.starts.fetch_add(1, Ordering::SeqCst);
        while self.counters.hold_start.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        if let Some(error) = lock(&self.fail_start).clone() {
            return Err(error);
        }
        Ok(Box::new(Poll {
            counters: Arc::clone(&self.counters),
            script: Arc::clone(&self.script),
        }))
    }

    fn release(&self) {
        self.counters.releases.fetch_add(1, Ordering::SeqCst);
        while self.counters.hold_release.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(
            !self.counters.panic_release.load(Ordering::SeqCst),
            "scripted release panic"
        );
    }

    fn close_grace(&self) -> Duration {
        GRACE
    }
}

struct Rig {
    runtime: Runtime,
    fake: Arc<FakeBackend>,
    counters: Arc<Counters>,
    script: Arc<Mutex<VecDeque<ScriptedLook>>>,
    subscription: Subscription,
    wakes: mpsc::Receiver<()>,
    outcomes: Vec<(IntentId, Outcome)>,
}

impl Rig {
    fn start(mode: AccessMode) -> Self {
        Self::with_start_error(mode, None)
    }

    fn with_start_error(mode: AccessMode, error: Option<StartError>) -> Self {
        Self::configured(mode, error, false)
    }

    fn configured(mode: AccessMode, error: Option<StartError>, delayed_catalogue: bool) -> Self {
        let fake = FakeBackend::new().with_setup(PersistedSetup {
            mode,
            preferences: Preferences::default(),
        });
        let fake = if delayed_catalogue {
            fake.with_item_data()
        } else {
            fake
        };
        let fake = Arc::new(fake);
        if delayed_catalogue {
            let index = warframe_acquisition::RelicRewardIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionAxiA1Bronze","rewards":[{"item":{"name":"Lex Prime Barrel"}}]}]"#).unwrap();
            fake.script_relic_catalog(Ok(runtime::collection::RelicCatalogRead {
                index: Arc::new(index),
                source: warframe_acquisition::CatalogLoadSource::Network,
                fetched_unix: 1,
                snapshot_date: None,
                requires_refresh: false,
            }));
            fake.hold_fetches(true);
        }
        let counters = Arc::new(Counters::default());
        let script = Arc::new(Mutex::new(VecDeque::new()));
        let mut backends = fake.backends();
        backends.kiosk_poller = Arc::new(Scripted {
            counters: Arc::clone(&counters),
            script: Arc::clone(&script),
            needs_catalogue: delayed_catalogue,
            fail_start: Mutex::new(error),
        });
        let runtime = Runtime::start(backends).expect("core thread");
        let (wake, wakes) = mpsc::channel();
        let subscription = runtime.subscribe(move || {
            let _ = wake.send(());
        });
        let rig = Self {
            runtime,
            fake,
            counters,
            script,
            subscription,
            wakes,
            outcomes: Vec::new(),
        };
        wait_until("the first publish", || {
            let snapshot = rig.runtime.snapshot();
            SliceId::ALL
                .into_iter()
                .all(|id| snapshot.epoch(id).get() > 0)
        });
        rig
    }

    fn finish(&mut self, id: IntentId) -> Outcome {
        loop {
            if let Some((_, outcome)) = self.outcomes.iter().find(|(i, o)| *i == id && o.is_final())
            {
                return outcome.clone();
            }
            self.wakes.recv_timeout(WAIT).expect("no wake-up");
            self.outcomes.extend(self.subscription.changes().outcomes);
        }
    }

    fn settle(&mut self) {
        self.runtime.flush().unwrap();
    }

    fn run(&mut self, intent: impl Into<Intent>) -> Outcome {
        let id = self.runtime.dispatch(intent);
        let outcome = self.finish(id);
        self.settle();
        outcome
    }

    fn observe(&mut self, event: KioskEvent) {
        wait_until("the monitor sink", || !self.fake.monitor_sinks().is_empty());
        let sink = self.fake.monitor_sinks().pop().expect("a monitor ran");
        assert!(sink.send(Observation::Kiosk {
            event,
            at: LogStamp::default(),
        }));
        self.settle();
    }

    fn slice(&self) -> Arc<KioskSlice> {
        self.runtime.snapshot().slices.kiosk
    }

    fn health(&self) -> runtime::BackendHealth {
        self.runtime.snapshot().slices.health.kiosk.clone()
    }

    fn capture_workers(&mut self) -> usize {
        // `Ctx::running` is the core's; the fake's inventory count is not. The scripted poll
        // counts its own concurrency instead.
        usize::try_from(self.counters.most_inside.load(Ordering::SeqCst)).unwrap()
    }

    fn script(&self, result: Result<LookReport, LookFailure>) {
        lock(&self.script).push_back(ScriptedLook {
            result,
            hold_after: false,
        });
    }

    fn script_and_hold(&self, result: Result<LookReport, LookFailure>) {
        lock(&self.script).push_back(ScriptedLook {
            result,
            hold_after: true,
        });
    }

    fn looks(&self) -> u64 {
        self.counters.looks.load(Ordering::SeqCst)
    }
}

#[test]
fn opened_starts_one_poll_and_a_repeat_does_not_start_another() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.observe(KioskEvent::Opened);
    rig.observe(KioskEvent::Opened);
    rig.observe(KioskEvent::Opened);
    wait_until("looks", || rig.looks() >= 5);
    assert_eq!(rig.counters.starts.load(Ordering::SeqCst), 1);
    assert_eq!(rig.capture_workers(), 1, "never two looks at once");
    let slice = rig.slice();
    assert_eq!(slice.session, Some(1));
    assert_eq!(slice.state, KioskState::Open);
    assert_eq!(rig.health().state, HealthState::Idle);
}

#[test]
fn a_read_publishes_chips_and_the_health_row_names_engine_and_latency() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(
        &["Ash Prime Systems", "Atlas Prime Neuroptics"],
        12,
    )));
    rig.observe(KioskEvent::Opened);
    wait_until("the read", || !rig.slice().cells.is_empty());
    let slice = rig.slice();
    assert_eq!(slice.cells.len(), 2);
    assert_eq!(slice.cells[1].name, "Atlas Prime Neuroptics");
    assert_eq!(slice.scroll_dy, Some(12));
    wait_until("ready", || rig.health().state == HealthState::Ready);
    let health = rig.health();
    assert!(health.message.contains("fake/rten"), "{health:?}");
    assert!(health.message.contains("100 ms"), "{health:?}");
    assert!(health.last_success.is_some());
}

#[test]
fn same_hash_confirmation_stamps_latest_look_without_republishing_idle_frames() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(&["Ash Prime Systems"], 0)));
    rig.observe(KioskEvent::Opened);
    wait_until("the read", || rig.slice().settled_look.is_some());
    let original = rig.slice().settled_look;

    rig.script_and_hold(Ok(moving(30)));
    wait_until("movement", || rig.slice().scroll.dy == Some(30));
    assert_eq!(rig.slice().settled_look, original);
    assert_ne!(rig.slice().settled_look, Some(rig.slice().scroll.look));

    let confirmed = LookReport {
        revalidated: true,
        ..still()
    };
    rig.script_and_hold(Ok(confirmed.clone()));
    rig.counters.hold.store(false, Ordering::SeqCst);
    wait_until("confirmed frame", || {
        let slice = rig.slice();
        slice.settled_look == Some(slice.scroll.look) && slice.settled_look != original
    });
    let epoch = rig.runtime.snapshot().epoch(SliceId::Kiosk);
    let looks = rig.looks();
    rig.script_and_hold(Ok(confirmed));
    rig.counters.hold.store(false, Ordering::SeqCst);
    wait_until("repeated confirmation", || rig.looks() > looks);
    rig.settle();
    assert_eq!(rig.runtime.snapshot().epoch(SliceId::Kiosk), epoch);
}

fn window_geometry(hwnd: u64, pid: u32) -> FrameGeometry {
    let rect = LogicalRect::new(0, 0, 1920, 1080);
    FrameGeometry::new(
        BufferSize::new(1920, 1080),
        rect,
        OutputInfo {
            name: "display".into(),
            logical_rect: rect,
            scale: Scale120::ONE,
        },
        Scale120::ONE,
        Transform::Normal,
        SourceKind::Window,
    )
    .unwrap()
    .with_win32_window(hwnd, pid)
}

#[test]
fn revalidation_cannot_transfer_a_read_to_another_window() {
    let mut rig = Rig::start(AccessMode::Overlay);
    let a = window_geometry(1, 10);
    let b = window_geometry(2, 20);
    let mut read = reading(&["Ash Prime Systems"], 0);
    read.geometry = Some(a.clone());
    rig.script(Ok(read));
    rig.observe(KioskEvent::Opened);
    wait_until("first window read", || {
        rig.slice().settled_geometry == Some(a.clone())
    });

    rig.script_and_hold(Ok(moving(30)));
    wait_until("movement", || rig.slice().scroll.dy == Some(30));
    let mut foreign = still();
    foreign.geometry = Some(b.clone());
    foreign.revalidated = true;
    rig.script_and_hold(Ok(foreign));
    rig.counters.hold.store(false, Ordering::SeqCst);
    wait_until("foreign geometry", || {
        rig.slice().geometry == Some(b.clone())
    });
    assert_eq!(rig.slice().settled_geometry, Some(a.clone()));
    assert_ne!(rig.slice().settled_look, Some(rig.slice().scroll.look));

    let mut own = still();
    own.geometry = Some(a.clone());
    own.revalidated = true;
    rig.script_and_hold(Ok(own));
    rig.counters.hold.store(false, Ordering::SeqCst);
    wait_until("matching revalidation", || {
        rig.slice().settled_look == Some(rig.slice().scroll.look)
    });
    assert_eq!(rig.slice().settled_geometry, Some(a));

    let mut fresh = reading(&["Atlas Prime Neuroptics"], 0);
    fresh.geometry = Some(b.clone());
    rig.script_and_hold(Ok(fresh));
    rig.counters.hold.store(false, Ordering::SeqCst);
    wait_until("foreign fresh read", || {
        rig.slice().settled_geometry == Some(b.clone())
    });
    assert_eq!(rig.slice().cells[0].name, "Atlas Prime Neuroptics");
}

#[test]
fn scroll_deltas_arrive_per_look_and_an_unreadable_look_is_none_and_keeps_the_view() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(&["Ash Prime Systems"], 0)));
    rig.observe(KioskEvent::Opened);
    wait_until("the read", || !rig.slice().cells.is_empty());

    let mut moving = still();
    moving.scroll = Some(-37);
    rig.script_and_hold(Ok(moving));
    wait_until("the delta", || rig.slice().scroll.dy == Some(-37));

    let mut blind = still();
    blind.scroll = None;
    rig.script_and_hold(Ok(blind));
    rig.counters.hold.store(false, Ordering::SeqCst);
    wait_until("the unreadable look", || rig.slice().scroll.dy.is_none());
    assert_eq!(rig.slice().cells.len(), 1, "the last good view stays");
    rig.counters.hold.store(false, Ordering::SeqCst);
    wait_until("still again", || rig.slice().scroll.dy == Some(0));
    assert!(rig.slice().scroll.look >= 3);
    assert_eq!(
        rig.health().state,
        HealthState::Ready,
        "blind is not a failure"
    );
}

#[test]
fn still_looks_do_not_republish() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(&["Ash Prime Systems"], 0)));
    rig.observe(KioskEvent::Opened);
    wait_until("the read", || !rig.slice().cells.is_empty());
    wait_until("a few looks", || rig.looks() >= 3);
    let epoch = rig.runtime.snapshot().epoch(SliceId::Kiosk);
    let looks = rig.looks();
    wait_until("more looks", || rig.looks() >= looks + 5);
    assert_eq!(rig.runtime.snapshot().epoch(SliceId::Kiosk), epoch);
}

#[test]
fn failed_looks_degrade_then_fail_and_a_good_look_recovers() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(&["Ash Prime Systems"], 0)));
    rig.observe(KioskEvent::Opened);
    wait_until("ready", || rig.health().state == HealthState::Ready);
    let stamp = rig.health().last_success;

    rig.script_and_hold(Err(LookFailure::new("the compositor refused the capture")));
    wait_until("degraded", || rig.health().state == HealthState::Degraded);
    assert!(rig.health().message.contains("refused"));
    assert_eq!(
        rig.health().last_success,
        stamp,
        "a failure keeps the stamp"
    );

    for _ in 0..3 {
        rig.script(Err(LookFailure::new("the compositor refused the capture")));
    }
    rig.script_and_hold(Err(LookFailure::new("the compositor refused the capture")));
    rig.counters.hold.store(false, Ordering::SeqCst);
    wait_until("failed", || {
        rig.health().state == HealthState::Failed && rig.counters.hold.load(Ordering::SeqCst)
    });
    assert_eq!(rig.slice().cells.len(), 1, "the last good view stays");

    rig.counters.hold.store(false, Ordering::SeqCst);
    wait_until("recovered", || rig.health().state == HealthState::Ready);
}

#[test]
fn overlay_source_refusal_clears_read_and_readiness_until_a_new_read() {
    let mut rig = Rig::start(AccessMode::Overlay);
    let mut report = reading(&["Ash Prime Systems"], 5);
    report.read.as_mut().unwrap().basket.push(KioskBasketRow {
        index: 0,
        name: "Ash Prime Systems".into(),
        quantity: 2,
        score: 1.0,
        rect: cell(0, 0, "Ash Prime Systems").rect,
    });
    rig.script(Ok(report));
    rig.observe(KioskEvent::Opened);
    wait_until("ready", || rig.health().state == HealthState::Ready);
    assert_eq!(rig.slice().basket.len(), 1);
    // Hold the next look so the refusal slice cannot be replaced before it is asserted.
    rig.script_and_hold(Err(LookFailure::overlay_possible()));
    wait_until("refusal", || rig.health().state == HealthState::Degraded);
    let slice = rig.slice();
    assert!(slice.cells.is_empty() && slice.basket.is_empty());
    assert_eq!(slice.scroll_dy, None);
    assert_eq!(slice.scroll.dy, None);
    assert_eq!(slice.read_latency, None);
    assert_eq!(rig.health().last_success, None);
    rig.counters.hold.store(false, Ordering::SeqCst);
    let looks = rig.looks();
    wait_until("still looks", || rig.looks() >= looks + 3);
    assert_eq!(rig.health().state, HealthState::Degraded);
    rig.script(Ok(reading(&["Ash Prime Systems"], 5)));
    wait_until("new read", || {
        rig.health().state == HealthState::Ready && !rig.slice().cells.is_empty()
    });
}

#[test]
fn refusal_from_a_cancelled_look_does_not_change_the_closing_visit() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(&["Ash Prime Systems"], 5)));
    rig.observe(KioskEvent::Opened);
    wait_until("ready", || rig.health().state == HealthState::Ready);
    rig.counters.hold.store(true, Ordering::SeqCst);
    thread::sleep(Duration::from_millis(15));
    wait_until("look in flight", || {
        rig.counters.inside.load(Ordering::SeqCst) == 1
    });
    rig.script(Err(LookFailure::overlay_possible()));
    rig.observe(KioskEvent::Closed);
    wait_until("cancelled look returned", || {
        rig.counters.inside.load(Ordering::SeqCst) == 0
    });
    assert_eq!(rig.slice().state, KioskState::Closing);
    assert_eq!(rig.slice().cells.len(), 1);
    assert_eq!(rig.health().state, HealthState::Ready);
}

#[test]
fn a_panicking_look_reports_failure_and_later_looks_recover() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.counters.panic_next.store(true, Ordering::SeqCst);
    rig.observe(KioskEvent::Opened);
    wait_until("kiosk look failure", || {
        rig.health().state == HealthState::Degraded
    });
    assert!(rig.health().message.contains("panicked"));
    rig.script(Ok(reading(&["Ash Prime Systems"], 0)));
    rig.counters.hold.store(false, Ordering::SeqCst);
    wait_until("kiosk recovery", || {
        rig.health().state == HealthState::Ready && !rig.slice().cells.is_empty()
    });
}

#[test]
fn a_grid_rebuild_resets_the_poll_and_clears_the_chips() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(&["Ash Prime Systems"], 0)));
    rig.observe(KioskEvent::Opened);
    wait_until("the read", || !rig.slice().cells.is_empty());
    rig.observe(KioskEvent::GridPopulated);
    assert!(rig.slice().cells.is_empty());
    assert_eq!(rig.slice().scroll_dy, None);
    wait_until("the reset", || {
        rig.counters.resets.load(Ordering::SeqCst) == 1
    });
    assert_eq!(rig.slice().session, Some(1), "same visit");
}

#[test]
fn a_read_that_finished_across_a_rebuild_is_dropped() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.counters.hold.store(true, Ordering::SeqCst);
    rig.observe(KioskEvent::Opened);
    wait_until("a look in flight", || {
        rig.counters.inside.load(Ordering::SeqCst) == 1
    });
    rig.script(Ok(reading(&["Old Screen Prime Part"], 0)));
    rig.observe(KioskEvent::GridPopulated);
    rig.counters.hold.store(false, Ordering::SeqCst);
    wait_until("the reset", || {
        rig.counters.resets.load(Ordering::SeqCst) == 1
    });
    wait_until("more looks", || rig.looks() >= 3);
    assert!(rig.slice().cells.is_empty(), "{:?}", rig.slice());
}

#[test]
fn a_close_is_a_maybe_and_the_poll_stops_only_after_the_grace_window() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(&["Ash Prime Systems"], 0)));
    rig.observe(KioskEvent::Opened);
    wait_until("the read", || !rig.slice().cells.is_empty());

    rig.observe(KioskEvent::Closed);
    assert_eq!(rig.slice().state, KioskState::Closing);
    assert_eq!(rig.slice().cells.len(), 1, "still shown while closing");
    assert_eq!(rig.counters.releases.load(Ordering::SeqCst), 0);

    // The release runs inside the stop; the cleared slice is published after it.
    wait_until("the stop", || {
        rig.counters.releases.load(Ordering::SeqCst) == 1 && *rig.slice() == KioskSlice::default()
    });
    assert_eq!(*rig.slice(), KioskSlice::default());
    assert_eq!(rig.health().state, HealthState::Idle);
    let looks = rig.looks();
    thread::sleep(Duration::from_millis(40));
    assert_eq!(rig.looks(), looks, "no look after the stop");
    assert_eq!(rig.counters.releases.load(Ordering::SeqCst), 1);
}

#[test]
fn close_pauses_looks_preserves_read_and_reopen_resumes() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(&["Ash Prime Systems"], 0)));
    rig.observe(KioskEvent::Opened);
    wait_until("read", || !rig.slice().cells.is_empty());
    rig.counters.hold.store(true, Ordering::SeqCst);
    wait_until("in-flight look", || {
        rig.counters.inside.load(Ordering::SeqCst) == 1
    });
    rig.observe(KioskEvent::Closed);
    wait_until("look cancelled", || {
        rig.counters.inside.load(Ordering::SeqCst) == 0
    });
    let looks = rig.looks();
    let saved = rig.slice();
    thread::sleep(Duration::from_millis(35));
    assert_eq!(rig.looks(), looks);
    assert_eq!(rig.slice().cells, saved.cells);
    assert_eq!(rig.slice().state, KioskState::Closing);
    rig.counters.hold.store(false, Ordering::SeqCst);
    rig.observe(KioskEvent::Opened);
    wait_until("resumed", || rig.looks() > looks);
    assert_eq!(rig.slice().session, saved.session);
}

#[test]
fn expiry_waits_for_capture_and_a_late_reopen_starts_a_new_visit() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.counters.hold.store(true, Ordering::SeqCst);
    rig.counters
        .block_after_cancel
        .store(true, Ordering::SeqCst);
    rig.observe(KioskEvent::Opened);
    wait_until("in-flight look", || {
        rig.counters.inside.load(Ordering::SeqCst) == 1
    });
    rig.observe(KioskEvent::Closed);
    thread::sleep(GRACE * 2);
    assert_eq!(rig.counters.releases.load(Ordering::SeqCst), 0);
    rig.observe(KioskEvent::Opened);
    rig.counters.hold.store(false, Ordering::SeqCst);
    rig.counters
        .block_after_cancel
        .store(false, Ordering::SeqCst);
    wait_until("new visit", || rig.slice().session == Some(2));
    assert_eq!(rig.counters.releases.load(Ordering::SeqCst), 1);
    assert_eq!(rig.counters.most_inside.load(Ordering::SeqCst), 1);
}

#[test]
fn late_open_waits_for_the_old_capture_release() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.counters.hold.store(true, Ordering::SeqCst);
    rig.observe(KioskEvent::Opened);
    wait_until("in-flight look", || {
        rig.counters.inside.load(Ordering::SeqCst) == 1
    });
    rig.counters.hold_release.store(true, Ordering::SeqCst);
    let gate = Arc::new(AtomicBool::new(false));
    let callback_gate = Arc::clone(&gate);
    let (entered, waiting) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let blocked = Mutex::new(blocked);
    let subscription = rig.runtime.subscribe(move || {
        if callback_gate.swap(false, Ordering::SeqCst) {
            entered.send(()).unwrap();
            lock(&blocked).recv_timeout(WAIT).unwrap();
        }
    });
    subscription.changes();
    gate.store(true, Ordering::SeqCst);
    let sink = rig.fake.monitor_sinks().pop().unwrap();
    assert!(sink.send(Observation::Kiosk {
        event: KioskEvent::Closed,
        at: LogStamp::default()
    }));
    waiting.recv_timeout(WAIT).unwrap();
    wait_until("cancelled look", || {
        rig.counters.inside.load(Ordering::SeqCst) == 0
    });
    assert!(sink.send(Observation::Kiosk {
        event: KioskEvent::Opened,
        at: LogStamp::default()
    }));
    thread::sleep(GRACE * 2);
    release.send(()).unwrap();
    wait_until("blocked release", || {
        rig.counters.releases.load(Ordering::SeqCst) == 1
    });
    rig.runtime.flush().unwrap();
    assert_eq!(rig.counters.starts.load(Ordering::SeqCst), 1);
    rig.counters.hold_release.store(false, Ordering::SeqCst);
    wait_until("new visit", || {
        rig.counters.starts.load(Ordering::SeqCst) == 2
    });
}

#[test]
fn a_reopen_inside_the_grace_window_keeps_the_visit_and_its_one_poll() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(&["Ash Prime Systems"], 0)));
    rig.observe(KioskEvent::Opened);
    wait_until("the read", || !rig.slice().cells.is_empty());

    // A sale confirm: close, then the open markers, then the grid.
    rig.observe(KioskEvent::Closed);
    rig.observe(KioskEvent::Opened);
    rig.observe(KioskEvent::GridPopulated);
    assert_eq!(rig.slice().state, KioskState::Open);
    assert_eq!(rig.slice().session, Some(1));

    thread::sleep(GRACE * 3);
    assert_eq!(rig.counters.releases.load(Ordering::SeqCst), 0);
    assert_eq!(rig.counters.starts.load(Ordering::SeqCst), 1);
    assert_eq!(rig.slice().state, KioskState::Open);
    assert_eq!(rig.capture_workers(), 1);

    // A later visit is a new session.
    rig.observe(KioskEvent::Closed);
    wait_until("the stop", || {
        rig.counters.releases.load(Ordering::SeqCst) == 1
    });
    rig.observe(KioskEvent::Opened);
    wait_until("the new visit", || rig.slice().session == Some(2));
    wait_until("the new poll start", || {
        rig.counters.starts.load(Ordering::SeqCst) == 2
    });
}

#[test]
fn a_close_with_no_visit_does_nothing() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.observe(KioskEvent::Closed);
    rig.observe(KioskEvent::GridPopulated);
    assert_eq!(*rig.slice(), KioskSlice::default());
    assert_eq!(rig.counters.starts.load(Ordering::SeqCst), 0);
}

#[test]
fn a_downgrade_that_prohibits_capture_stops_the_poll_and_clears_the_slice() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(&["Ash Prime Systems"], 0)));
    rig.observe(KioskEvent::Opened);
    wait_until("the read", || !rig.slice().cells.is_empty());

    assert_eq!(
        rig.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Done
    );
    assert_eq!(*rig.slice(), KioskSlice::default());
    assert_eq!(rig.health().state, HealthState::Off);
    assert_eq!(rig.counters.releases.load(Ordering::SeqCst), 1);
    let looks = rig.looks();
    thread::sleep(Duration::from_millis(40));
    assert_eq!(rig.looks(), looks, "the worker was joined");
    assert_eq!(rig.counters.inside.load(Ordering::SeqCst), 0);

    // Companion observes nothing, so no event can start it again; back in Overlay it can.
    let retired_sinks = rig.fake.monitor_sinks().len();
    rig.run(AccessIntent::SetAccessMode(AccessMode::Overlay));
    wait_until("the replacement monitor sink", || {
        rig.fake.monitor_sinks().len() > retired_sinks
    });
    assert_eq!(rig.health().state, HealthState::Idle);
    rig.observe(KioskEvent::Opened);
    wait_until("a new visit", || rig.slice().session == Some(2));
}

#[test]
fn a_backend_that_cannot_start_says_why_and_starts_no_worker() {
    let mut rig = Rig::with_start_error(
        AccessMode::Overlay,
        Some(StartError::Failed("no OCR model is installed".into())),
    );
    rig.observe(KioskEvent::Opened);
    wait_until("failed kiosk start", || {
        rig.health().state == HealthState::Failed
    });
    let health = rig.health();
    assert_eq!(health.state, HealthState::Failed);
    assert!(health.message.contains("OCR model"));
    assert_eq!(*rig.slice(), KioskSlice::default());
    assert_eq!(rig.looks(), 0);

    let mut rig = Rig::with_start_error(AccessMode::Overlay, Some(StartError::Unavailable));
    rig.observe(KioskEvent::Opened);
    wait_until("unavailable kiosk start", || {
        rig.counters.starts.load(Ordering::SeqCst) == 1 && *rig.slice() == KioskSlice::default()
    });
    assert_eq!(rig.health(), runtime::BackendHealth::default());
    assert_eq!(*rig.slice(), KioskSlice::default());
}

#[test]
fn the_kiosk_row_is_written_by_this_module_alone() {
    let mut rig = Rig::start(AccessMode::Overlay);
    let before = (*rig.runtime.snapshot().slices.health).clone();
    rig.script(Ok(reading(&["Ash Prime Systems"], 0)));
    rig.observe(KioskEvent::Opened);
    wait_until("ready", || rig.health().state == HealthState::Ready);
    let after = (*rig.runtime.snapshot().slices.health).clone();
    assert_eq!(
        after,
        runtime::HealthSlice {
            kiosk: after.kiosk.clone(),
            ..before
        }
    );
}

fn moving(dy: i32) -> LookReport {
    LookReport {
        scroll: Some(dy),
        ..still()
    }
}

fn blind() -> LookReport {
    LookReport {
        scroll: None,
        ..still()
    }
}

#[test]
fn an_empty_basket_still_publishes() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(
        &["Ash Prime Systems", "Atlas Prime Neuroptics"],
        5,
    )));
    rig.observe(KioskEvent::Opened);
    wait_until("the read", || !rig.slice().cells.is_empty());
    let slice = rig.slice();
    assert_eq!(slice.cells.len(), 2);
    assert!(slice.basket.is_empty());
    assert_eq!(slice.scroll_dy, Some(5));
}

#[test]
fn an_empty_settle_read_while_the_grid_moves_is_not_the_kiosk_gone() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(&["Ash Prime Systems"], 0)));
    rig.observe(KioskEvent::Opened);
    wait_until("the read", || !rig.slice().cells.is_empty());
    // Scrolling, then looks that find no grid and read nothing.
    rig.script(Ok(moving(-30)));
    for _ in 0..4 {
        rig.script(Ok(blind()));
    }
    let seen = rig.looks();
    wait_until("the blind looks", || rig.looks() >= seen + 6);
    assert_eq!(rig.slice().state, KioskState::Open);
    assert_eq!(rig.slice().session, Some(1));
    assert_eq!(rig.slice().cells.len(), 1, "the last good view stays");
    assert_eq!(rig.counters.releases.load(Ordering::SeqCst), 0);
    assert_ne!(rig.health().state, HealthState::Failed);
}

#[test]
fn sustained_absence_clears_the_read_without_a_close_and_recovery_republishes() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(&["Ash Prime Systems"], 5)));
    rig.observe(KioskEvent::Opened);
    wait_until("the read", || rig.slice().read_latency.is_some());
    rig.script(Ok(LookReport {
        grid_absent: true,
        ..still()
    }));
    wait_until("the absence", || rig.slice().read_latency.is_none());
    let slice = rig.slice();
    assert_eq!(slice.state, KioskState::Open);
    assert_eq!(slice.session, Some(1));
    assert!(slice.cells.is_empty());
    assert!(slice.basket.is_empty());
    assert_eq!(slice.scroll_dy, None);
    assert_eq!(slice.scroll.dy, Some(0));
    rig.script(Ok(reading(&["Ash Prime Systems"], 5)));
    wait_until("the recovered read", || rig.slice().read_latency.is_some());
    assert_eq!(rig.slice().cells, vec![cell(0, 0, "Ash Prime Systems")]);
    assert_eq!(rig.slice().scroll_dy, Some(5));
    assert_eq!(rig.counters.releases.load(Ordering::SeqCst), 0);
}

#[test]
fn a_stopped_scroll_publishes_the_delta_then_the_located_offset() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.counters.hold.store(true, Ordering::SeqCst);
    rig.script(Ok(moving(40)));
    rig.script(Ok(still()));
    rig.script(Ok(reading(&["Ash Prime Systems"], 40)));
    rig.observe(KioskEvent::Opened);
    rig.counters.hold.store(false, Ordering::SeqCst);
    wait_until("the offset", || rig.slice().scroll_dy == Some(40));
    assert_eq!(rig.slice().cells.len(), 1);
    assert_eq!(rig.slice().scroll.dy, Some(0), "stopped: the delta is zero");
}

#[test]
fn a_close_and_reopen_in_one_batch_keep_the_visit_and_its_one_poll() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.counters.hold.store(true, Ordering::SeqCst);
    rig.observe(KioskEvent::Opened);
    wait_until("a look in flight", || {
        rig.counters.inside.load(Ordering::SeqCst) == 1
    });
    wait_until("the monitor sink", || !rig.fake.monitor_sinks().is_empty());
    let sink = rig.fake.monitor_sinks().pop().unwrap();
    for event in [KioskEvent::Closed, KioskEvent::Opened] {
        assert!(sink.send(Observation::Kiosk {
            event,
            at: LogStamp::default(),
        }));
    }
    rig.settle();
    rig.counters.hold.store(false, Ordering::SeqCst);
    thread::sleep(GRACE * 3);
    assert_eq!(rig.slice().session, Some(1));
    assert_eq!(rig.slice().state, KioskState::Open);
    assert_eq!(rig.counters.starts.load(Ordering::SeqCst), 1);
    assert_eq!(rig.counters.releases.load(Ordering::SeqCst), 0);
    assert_eq!(rig.capture_workers(), 1);
}

#[test]
fn a_look_in_flight_when_the_visit_ends_is_dropped_and_chains_nothing() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.counters.hold.store(true, Ordering::SeqCst);
    rig.script(Ok(reading(&["Old Visit Prime Part"], 0)));
    rig.observe(KioskEvent::Opened);
    wait_until("a look in flight", || {
        rig.counters.inside.load(Ordering::SeqCst) == 1
    });
    rig.run(AccessIntent::SetAccessMode(AccessMode::Companion));
    rig.counters.hold.store(false, Ordering::SeqCst);
    thread::sleep(Duration::from_millis(40));
    assert_eq!(rig.counters.inside.load(Ordering::SeqCst), 0);
    assert_eq!(
        *rig.slice(),
        KioskSlice::default(),
        "its read never published"
    );
    let looks = rig.looks();
    thread::sleep(Duration::from_millis(40));
    assert_eq!(rig.looks(), looks, "no worker was chained");
}

#[test]
fn a_duplicate_opened_changes_nothing_while_open() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.script(Ok(reading(&["Ash Prime Systems"], 0)));
    rig.observe(KioskEvent::Opened);
    wait_until("the read", || !rig.slice().cells.is_empty());
    let epoch = rig.runtime.snapshot().epoch(SliceId::Kiosk);
    rig.observe(KioskEvent::Opened);
    rig.observe(KioskEvent::Opened);
    assert_eq!(rig.slice().cells.len(), 1, "the chips stay");
    assert_eq!(rig.runtime.snapshot().epoch(SliceId::Kiosk), epoch);
    thread::sleep(Duration::from_millis(30));
    assert_eq!(rig.counters.resets.load(Ordering::SeqCst), 0);
    assert_eq!(rig.counters.starts.load(Ordering::SeqCst), 1);
}

#[test]
fn a_tail_that_ends_closed_starts_nothing_and_an_early_close_stops_the_visit() {
    let mut rig = Rig::start(AccessMode::Overlay);
    // The monitor reports a close and a grid for a kiosk it never saw open.
    rig.observe(KioskEvent::GridPopulated);
    rig.observe(KioskEvent::Closed);
    thread::sleep(GRACE * 2);
    assert_eq!(rig.counters.starts.load(Ordering::SeqCst), 0);
    assert_eq!(*rig.slice(), KioskSlice::default());

    // A close before the first look returns ends the visit after the grace window.
    rig.observe(KioskEvent::Opened);
    rig.observe(KioskEvent::Closed);
    // The release runs inside the stop; the cleared slice is published after it.
    wait_until("the stop", || {
        rig.counters.releases.load(Ordering::SeqCst) == 1 && *rig.slice() == KioskSlice::default()
    });
    assert_eq!(*rig.slice(), KioskSlice::default());
}

#[test]
fn pending_start_keeps_session_private_and_handles_close_and_reopen() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.counters.hold_start.store(true, Ordering::SeqCst);
    rig.observe(KioskEvent::Opened);
    wait_until("the blocked start", || {
        rig.counters.starts.load(Ordering::SeqCst) == 1
    });
    assert_eq!(*rig.slice(), KioskSlice::default());
    rig.observe(KioskEvent::Closed);
    rig.observe(KioskEvent::Opened);
    rig.observe(KioskEvent::GridPopulated);
    assert_eq!(*rig.slice(), KioskSlice::default());
    assert_eq!(rig.run(AccessIntent::SetMasteryMarks(false)), Outcome::Done);
    rig.counters.hold_start.store(false, Ordering::SeqCst);
    wait_until("the first successful visit", || {
        rig.slice().session == Some(1)
    });
    assert_eq!(rig.counters.starts.load(Ordering::SeqCst), 1);
}

#[test]
fn pending_start_and_release_are_joined_before_downgrade_and_shutdown() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.counters.hold_start.store(true, Ordering::SeqCst);
    rig.counters.hold_release.store(true, Ordering::SeqCst);
    rig.observe(KioskEvent::Opened);
    wait_until("the blocked start", || {
        rig.counters.starts.load(Ordering::SeqCst) == 1
    });
    let down = rig
        .runtime
        .dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    rig.runtime.flush().unwrap();
    assert_eq!(*rig.slice(), KioskSlice::default());
    assert!(!rig.runtime.shutdown_within(Duration::from_millis(30)));
    rig.counters.hold_start.store(false, Ordering::SeqCst);
    wait_until("the blocked release", || {
        rig.counters.releases.load(Ordering::SeqCst) == 1
    });
    assert!(!rig.runtime.shutdown_within(Duration::from_millis(30)));
    rig.counters.hold_release.store(false, Ordering::SeqCst);
    assert!(rig.runtime.shutdown_within(WAIT));
    assert_eq!(
        rig.finish(down),
        Outcome::Failed(runtime::IntentError::Shutdown)
    );
}

#[test]
fn release_panic_fails_downgrade_without_persisting_the_new_mode() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.observe(KioskEvent::Opened);
    wait_until("the visit", || rig.slice().session == Some(1));
    rig.counters.panic_release.store(true, Ordering::SeqCst);
    let outcome = rig.run(AccessIntent::SetAccessMode(AccessMode::Companion));
    assert!(matches!(outcome, Outcome::Failed(_)));
    assert_eq!(
        rig.runtime.snapshot().slices.setup.mode,
        AccessMode::Companion
    );
    assert!(rig.runtime.snapshot().slices.setup.note.is_some());
    assert_eq!(rig.fake.saved_setup().unwrap().mode, AccessMode::Overlay);
    assert!(matches!(
        rig.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Failed(_)
    ));
    assert_eq!(rig.fake.saved_setup().unwrap().mode, AccessMode::Overlay);
    rig.counters.panic_release.store(false, Ordering::SeqCst);
    assert_eq!(
        rig.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Done
    );
    assert_eq!(rig.fake.saved_setup().unwrap().mode, AccessMode::Companion);
}

#[test]
fn downgrade_withdraws_live_data_and_health_while_release_is_blocked_or_panics() {
    let mut rig = Rig::start(AccessMode::Full);
    rig.fake.set_game_read(InventoryRead {
        rows: vec![CollectionRow {
            id: "fixture".into(),
            name: "Fixture".into(),
            quantity: 2,
            ..Default::default()
        }],
        facts: Some(warframe_acquisition::MasteryFacts::from_parts(
            [("fixture".into(), 900_000)].into_iter().collect(),
            Default::default(),
        )),
        rivens: Some(warframe_acquisition::RivenHoldings::new(
            Vec::new(),
            [(
                "/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod".into(),
                1,
            )]
            .into_iter()
            .collect(),
        )),
        ..Default::default()
    });
    wait_until("the monitor sink", || !rig.fake.monitor_sinks().is_empty());
    let sink = rig.fake.monitor_sinks().pop().unwrap();
    assert!(sink.send(Observation::GameProcess { running: true }));
    rig.settle();
    assert_eq!(rig.run(CollectionIntent::RefreshInventory), Outcome::Done);
    assert!(rig.runtime.snapshot().slices.collection.live_read);
    assert!(rig.runtime.snapshot().slices.rivens.inventory);
    assert!(!rig.runtime.snapshot().slices.rivens.veiled.is_empty());
    assert!(rig.runtime.snapshot().slices.health.game_running);
    rig.observe(KioskEvent::Opened);
    wait_until("the visit", || rig.slice().session == Some(1));
    rig.counters.hold_release.store(true, Ordering::SeqCst);
    rig.counters.panic_release.store(true, Ordering::SeqCst);
    let down = rig
        .runtime
        .dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    wait_until("blocked cleanup", || {
        rig.counters.releases.load(Ordering::SeqCst) == 1
    });
    rig.settle();
    let snapshot = rig.runtime.snapshot();
    assert!(!snapshot.slices.health.game_running);
    assert_eq!(snapshot.slices.health.log_monitor.state, HealthState::Off);
    assert!(!snapshot.slices.collection.live_read);
    assert!(!snapshot.slices.collection.ownership_verified);
    assert!(!snapshot.slices.rivens.inventory);
    assert!(snapshot.slices.rivens.veiled.is_empty());
    rig.counters.hold_release.store(false, Ordering::SeqCst);
    assert!(matches!(rig.finish(down), Outcome::Failed(_)));
    rig.settle();
    let snapshot = rig.runtime.snapshot();
    assert_eq!(snapshot.slices.setup.mode, AccessMode::Companion);
    assert!(!snapshot.slices.health.game_running);
    assert!(!snapshot.slices.collection.live_read);
    assert!(!snapshot.slices.rivens.inventory);
    rig.counters.panic_release.store(false, Ordering::SeqCst);
    assert_eq!(
        rig.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Done
    );
}

#[test]
fn blocked_capture_release_keeps_core_responsive_until_downgrade_finishes() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.observe(KioskEvent::Opened);
    wait_until("the visit", || rig.slice().session == Some(1));
    rig.counters.hold_release.store(true, Ordering::SeqCst);
    let down = rig
        .runtime
        .dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    wait_until("the release", || {
        rig.counters.releases.load(Ordering::SeqCst) == 1
    });
    rig.runtime.flush().unwrap();
    assert!(
        !rig.outcomes
            .iter()
            .any(|(id, result)| *id == down && result.is_final())
    );
    rig.counters.hold_release.store(false, Ordering::SeqCst);
    assert_eq!(rig.finish(down), Outcome::Done);
}

#[test]
fn an_upgrade_does_not_forget_a_failed_capture_release() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.observe(KioskEvent::Opened);
    wait_until("the visit", || rig.slice().session == Some(1));
    rig.counters.panic_release.store(true, Ordering::SeqCst);
    rig.observe(KioskEvent::Closed);
    wait_until("the failed release", || {
        rig.health().state == HealthState::Failed
    });
    assert_eq!(
        rig.run(AccessIntent::SetAccessMode(AccessMode::Full)),
        Outcome::Done
    );
    assert!(matches!(
        rig.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Failed(_)
    ));
    assert_eq!(rig.fake.saved_setup().unwrap().mode, AccessMode::Full);
    rig.counters.panic_release.store(false, Ordering::SeqCst);
    assert_eq!(
        rig.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Done
    );
}

#[test]
fn close_cancels_a_reopen_queued_during_release() {
    let mut rig = Rig::start(AccessMode::Overlay);
    rig.observe(KioskEvent::Opened);
    wait_until("the first visit", || rig.slice().session == Some(1));
    rig.counters.hold_release.store(true, Ordering::SeqCst);
    rig.observe(KioskEvent::Closed);
    wait_until("the blocked release", || {
        rig.counters.releases.load(Ordering::SeqCst) == 1
    });
    rig.observe(KioskEvent::Opened);
    rig.observe(KioskEvent::Closed);
    rig.counters.hold_release.store(false, Ordering::SeqCst);
    thread::sleep(Duration::from_millis(100));
    rig.settle();
    assert_eq!(rig.counters.starts.load(Ordering::SeqCst), 1);
    assert_eq!(*rig.slice(), KioskSlice::default());
}

#[test]
fn open_waits_for_the_relic_index_then_starts_once() {
    let mut rig = Rig::configured(AccessMode::Overlay, None, true);
    wait_until("relic fetch", || {
        rig.fake.fetch_count(runtime::collection::ItemKind::Relics) > 0
    });
    rig.observe(KioskEvent::Opened);
    assert_eq!(rig.counters.starts.load(Ordering::SeqCst), 0);
    rig.fake.hold_fetches(false);
    wait_until("kiosk starts when the index arrives", || {
        rig.counters.starts.load(Ordering::SeqCst) == 1
    });
    rig.observe(KioskEvent::Opened);
    assert_eq!(rig.counters.starts.load(Ordering::SeqCst), 1);
}

#[test]
fn closing_before_index_arrival_never_starts_until_reopened() {
    let mut rig = Rig::configured(AccessMode::Overlay, None, true);
    wait_until("relic fetch", || {
        rig.fake.fetch_count(runtime::collection::ItemKind::Relics) > 0
    });
    rig.observe(KioskEvent::Opened);
    rig.observe(KioskEvent::Closed);
    rig.fake.hold_fetches(false);
    wait_until("index arrives", || {
        rig.runtime
            .snapshot()
            .slices
            .collection
            .relic_catalog
            .is_some()
    });
    assert_eq!(rig.counters.starts.load(Ordering::SeqCst), 0);
    rig.observe(KioskEvent::Opened);
    wait_until("reopened kiosk starts", || {
        rig.counters.starts.load(Ordering::SeqCst) == 1
    });
}

#[test]
fn downgrade_before_index_arrival_does_not_restart_the_visit() {
    let mut rig = Rig::configured(AccessMode::Overlay, None, true);
    wait_until("relic fetch", || {
        rig.fake.fetch_count(runtime::collection::ItemKind::Relics) > 0
    });
    rig.observe(KioskEvent::Opened);
    assert_eq!(
        rig.run(AccessIntent::SetAccessMode(AccessMode::Companion)),
        Outcome::Done
    );
    rig.fake.hold_fetches(false);
    wait_until("index arrives", || {
        rig.runtime
            .snapshot()
            .slices
            .collection
            .relic_catalog
            .is_some()
    });
    assert_eq!(rig.counters.starts.load(Ordering::SeqCst), 0);
    assert_eq!(*rig.slice(), KioskSlice::default());
}

#[test]
fn failed_or_panicked_relic_fetch_reports_failure_and_recovers_after_refresh() {
    for panicked in [false, true] {
        let mut rig = Rig::configured(AccessMode::Overlay, None, true);
        rig.fake
            .script_relic_catalog(Err(runtime::BackendError::Unavailable(
                "private backend detail".into(),
            )));
        rig.fake.panic_item_fetches(panicked);
        wait_until("relic fetch", || {
            rig.fake.fetch_count(runtime::collection::ItemKind::Relics) > 0
        });
        rig.observe(KioskEvent::Opened);
        rig.fake.hold_fetches(false);
        wait_until("kiosk catalogue failure", || {
            rig.health().state == HealthState::Failed
        });
        assert!(rig.health().message.contains("refresh item data"));
        assert!(!rig.health().message.contains("private backend detail"));
        assert_eq!(rig.counters.starts.load(Ordering::SeqCst), 0);
        rig.observe(KioskEvent::Closed);
        wait_until("closed visit released", || {
            rig.counters.releases.load(Ordering::SeqCst) > 0
        });
        rig.observe(KioskEvent::Opened);
        wait_until("failure on later open", || {
            rig.health().state == HealthState::Failed
        });
        let index = warframe_acquisition::RelicRewardIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionAxiA1Bronze","rewards":[{"item":{"name":"Lex Prime Barrel"}}]}]"#).unwrap();
        rig.fake.panic_item_fetches(false);
        rig.fake
            .script_relic_catalog(Ok(runtime::collection::RelicCatalogRead {
                index: Arc::new(index),
                source: warframe_acquisition::CatalogLoadSource::Network,
                fetched_unix: 1,
                snapshot_date: None,
                requires_refresh: false,
            }));
        let _ = rig.runtime.dispatch(CollectionIntent::RefreshItemData);
        wait_until("kiosk starts after successful refresh", || {
            rig.counters.starts.load(Ordering::SeqCst) == 1
        });
        wait_until("failure cleared", || {
            rig.health().state == HealthState::Idle
        });
    }
}
