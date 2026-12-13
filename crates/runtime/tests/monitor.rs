//! Runtime handling of log-monitor observations through the fake backend.
#[path = "common/wait.rs"]
pub mod wait;
use wait::wait_until;
#[path = "common/session.rs"]
pub mod session;
use session::Session;
#[path = "common/setup.rs"]
pub mod setup;
use setup::setup;
#[path = "common/lock.rs"]
pub mod lock;
use lock::lock;
#[path = "common/log.rs"]
pub mod log;
use log::{LOG, capture_logs, logged};

use std::sync::{Arc, Mutex, MutexGuard};

use local_store::{SnapshotInstant, SnapshotMeta};
use runtime::access::{AccessIntent, AccessMode};
use runtime::collection::{CollectionIntent, InventoryRead};
use runtime::fake::FakeBackend;
use runtime::{
    BackendHealth, HealthSlice, HealthState, Intent, KioskEvent, LogStamp, Observation, Outcome,
    PlayerKey, RewardEvent, SliceId,
};
use warframe_acquisition::{AcquisitionHealth, AcquisitionResult};
use warframe_domain::{CatalogItem, Category, InventoryEntry, InventorySnapshot, ItemId};

// ---------------------------------------------------------------------------------------------
// Log capture: the core logs from its own thread, so the subscriber is process-wide, and the
// tests that read it run one at a time.

static SERIAL: Mutex<()> = Mutex::new(());

/// Takes the serial lock, installs the capture once and empties it.
fn serial() -> MutexGuard<'static, ()> {
    let guard = lock(&SERIAL);
    capture_logs();
    lock(&LOG).clear();
    guard
}

fn count(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

// ---------------------------------------------------------------------------------------------

impl Session {
    fn start(mode: AccessMode) -> Self {
        let fake = Arc::new(FakeBackend::new().with_setup(setup(mode)));
        let backends = fake.backends();
        let session = Self::new(fake, backends);
        if mode == AccessMode::Full {
            wait_until("the memory probe", || {
                session.health().memory_access.state == HealthState::Ready
            });
        }
        session
    }

    fn run(&mut self, intent: impl Into<Intent>) -> Outcome {
        let id = self.runtime.dispatch(intent);
        let outcome = self.finish(id);
        self.settle();
        outcome
    }

    /// The newest monitor's sink; waits for it to be published.
    fn sink(&self) -> runtime::ObservationSink {
        wait_until("the monitor sink", || !self.fake.monitor_sinks().is_empty());
        self.fake.monitor_sinks().pop().expect("a monitor ran")
    }

    fn observe(&mut self, observation: Observation) {
        assert!(self.sink().send(observation));
        self.settle();
    }

    fn health(&self) -> Arc<HealthSlice> {
        self.runtime.snapshot().slices.health
    }

    fn epochs(&self) -> Vec<u64> {
        let snapshot = self.runtime.snapshot();
        SliceId::ALL
            .into_iter()
            .map(|id| snapshot.epoch(id).get())
            .collect()
    }
}

fn idle(message: &str) -> BackendHealth {
    BackendHealth::new(HealthState::Idle, message)
}

fn ready(stamp: u64) -> BackendHealth {
    BackendHealth::new(HealthState::Ready, "Reading EE.log").with_last_success(Some(stamp))
}

fn failed(message: &str) -> BackendHealth {
    BackendHealth::new(HealthState::Failed, message)
}

fn live_read(id: &str) -> InventoryRead {
    let snapshot = InventorySnapshot::coherent(vec![InventoryEntry::new(
        CatalogItem::new(ItemId::new(id).expect("id"), id, Category::Weapon).expect("item"),
        1,
    )])
    .expect("snapshot");
    let result = AcquisitionResult::new(snapshot, AcquisitionHealth::successful()).expect("result");
    let meta = SnapshotMeta::new(
        SnapshotInstant::from_unix_seconds(1_000_000_123).expect("instant"),
        "build".into(),
        "warframe-memory".into(),
    )
    .expect("meta");
    InventoryRead::from_acquisition(&result, meta, None)
}

// ---- acquisition_refresh ---------------------------------------------------------------------
#[test]
fn log_monitor_failure_never_overwrites_successful_acquisition_health() {
    let _serial = serial();
    let mut session = Session::start(AccessMode::Full);
    session.fake.set_game_read(live_read("owned"));
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    let before = session.health();
    assert_eq!(before.game_reader.state, HealthState::Ready);
    assert_eq!(before.acquisition_stages.len(), 5);

    session.observe(Observation::LogMonitor(failed("EE.log could not be read")));

    let after = session.health();
    assert_eq!(after.game_reader.state, HealthState::Ready);
    assert_eq!(after.acquisition_stages.len(), 5);
    assert!(
        after
            .acquisition_stages
            .iter()
            .all(|stage| stage.state == HealthState::Ready)
    );
    assert_eq!(after.log_monitor.state, HealthState::Failed);
    assert!(after.log_monitor.message.contains("EE.log"));
    assert_eq!(
        *after,
        HealthSlice {
            log_monitor: after.log_monitor.clone(),
            ..(*before).clone()
        },
        "only the log monitor's row moved"
    );
}

#[test]
fn every_log_monitor_report_leaves_the_other_rows_alone() {
    let _serial = serial();
    let mut session = Session::start(AccessMode::Full);
    for report in [
        idle("Waiting for Warframe"),
        ready(100),
        failed("EE.log could not be read"),
    ] {
        let before = session.health();
        session.observe(Observation::LogMonitor(report.clone()));
        let after = session.health();
        assert_eq!(after.log_monitor.state, report.state);
        assert_eq!(
            *after,
            HealthSlice {
                log_monitor: after.log_monitor.clone(),
                ..(*before).clone()
            }
        );
    }
}

// ---- log_monitor_tone ------------------------------------------------------------------------

#[test]
fn log_monitor_health_logs_only_on_state_transitions() {
    let _serial = serial();
    let mut session = Session::start(AccessMode::Overlay);
    session.settle();
    lock(&LOG).clear();

    // The row starts idle: the monitor re-reporting idle is not a transition.
    for _ in 0..3 {
        session.observe(Observation::LogMonitor(idle("Waiting for Warframe")));
    }
    // The game running: first ready is a transition, the second is a re-report.
    for _ in 0..2 {
        session.observe(Observation::LogMonitor(ready(100)));
    }
    // A read failure is a new state; repeating it is not.
    for _ in 0..2 {
        session.observe(Observation::LogMonitor(failed("EE.log could not be read")));
    }
    // Back to idle: one transition, one line.
    for _ in 0..2 {
        session.observe(Observation::LogMonitor(idle("Waiting for Warframe")));
    }

    let text = logged();
    assert_eq!(count(&text, "log monitor idle"), 1, "{text}");
    assert_eq!(count(&text, "log monitor ready"), 1, "{text}");
    assert_eq!(count(&text, "log monitor failed"), 1, "{text}");
}

#[test]
fn log_monitor_ready_stamps_a_last_success_and_idle_keeps_it() {
    let _serial = serial();
    let mut session = Session::start(AccessMode::Overlay);
    session.observe(Observation::LogMonitor(ready(1000)));
    assert_eq!(session.health().log_monitor.last_success, Some(1000));

    session.observe(Observation::LogMonitor(idle("Waiting for Warframe")));
    let health = session.health();
    assert_eq!(health.log_monitor.state, HealthState::Idle);
    assert_eq!(
        health.log_monitor.last_success,
        Some(1000),
        "going idle after a ready keeps the same success stamp"
    );

    session.observe(Observation::LogMonitor(ready(2000)));
    assert_eq!(session.health().log_monitor.last_success, Some(2000));
}

#[test]
fn log_monitor_boot_idle_stays_stamp_free() {
    let _serial = serial();
    let mut session = Session::start(AccessMode::Overlay);
    session.observe(Observation::LogMonitor(idle("Waiting for Warframe")));
    assert_eq!(
        session.health().log_monitor.last_success,
        None,
        "a boot baseline must not look like a worked-then-broke row"
    );
}

// ---- reward and kiosk ------------------------------------------------------------------------

fn reward_opened() -> Observation {
    Observation::RewardScreen {
        event: RewardEvent::Opened,
        at: LogStamp::default(),
    }
}

fn kiosk_opened() -> Observation {
    Observation::Kiosk {
        event: KioskEvent::Opened,
        at: LogStamp::default(),
    }
}

#[test]
fn reward_and_kiosk_observations_reach_their_modules_and_change_nothing_yet() {
    let _serial = serial();
    let mut session = Session::start(AccessMode::Overlay);
    session.settle();
    let epochs = session.epochs();
    let health = session.health();
    assert_eq!(health.rewards, BackendHealth::default());
    assert_eq!(health.kiosk, BackendHealth::default());
    let seen = |text: &str| {
        (
            count(text, "reward screen event from the log"),
            count(text, "kiosk event from the log"),
        )
    };
    let (rewards_before, kiosk_before) = seen(&logged());

    session.observe(reward_opened());
    session.observe(kiosk_opened());
    session.observe(Observation::Kiosk {
        event: KioskEvent::Closed,
        at: LogStamp::default(),
    });
    session.settle();

    let (rewards, kiosk) = seen(&logged());
    assert_eq!(rewards - rewards_before, 1);
    assert_eq!(kiosk - kiosk_before, 2);
    assert_eq!(session.epochs(), epochs);
    assert_eq!(session.health(), health);
}

#[test]
fn observations_from_a_retired_generation_are_dropped() {
    let _serial = serial();
    let mut session = Session::start(AccessMode::Overlay);
    let old = session.sink();
    session.run(AccessIntent::SetAccessMode(AccessMode::Full));
    wait_until("the replacement monitor sink", || {
        session.fake.monitor_sinks().len() >= 2
    });
    let new = session.sink();
    assert_ne!(old.generation(), new.generation());
    lock(&LOG).clear();

    assert!(!old.send(reward_opened()));
    assert!(!old.send(kiosk_opened()));
    assert!(!old.send(Observation::LogMonitor(failed("from the past"))));
    assert!(!old.send(Observation::InventorySynced));
    session.settle();
    assert_eq!(session.health().log_monitor.state, HealthState::Idle);
    assert_eq!(count(&logged(), "from the log"), 0, "{}", logged());

    assert!(new.send(reward_opened()));
    session.settle();
    assert_eq!(count(&logged(), "reward screen event from the log"), 1);
}

#[test]
fn a_downgrade_to_companion_ends_what_the_log_reported() {
    let _serial = serial();
    let mut session = Session::start(AccessMode::Overlay);
    session.observe(Observation::LogMonitor(ready(5)));
    session.observe(Observation::GameProcess { running: true });
    assert!(session.health().game_running);

    let sink = session.sink();
    session.run(AccessIntent::SetAccessMode(AccessMode::Companion));
    assert!(!sink.send(Observation::LogMonitor(ready(6))));
    let health = session.health();
    assert!(!health.game_running);
    assert_eq!(health.log_monitor.state, HealthState::Off);
}

#[test]
fn player_keys_never_reach_the_logs() {
    let _serial = serial();
    let mut session = Session::start(AccessMode::Overlay);
    let key = PlayerKey::new("de1e7ed00000000000000005");
    session.observe(Observation::RewardScreen {
        event: RewardEvent::ResponsesComplete {
            responders: vec![key.clone()],
            screen_order: vec![key.clone()],
            local_reward_path: Some(
                "/Lotus/StoreItems/Types/Recipes/Components/FormaBlueprint".into(),
            ),
            local_player: Some(key),
        },
        at: LogStamp {
            uptime_ms: Some(1),
            stale_ms: 2,
            ..LogStamp::default()
        },
    });
    let text = logged();
    assert!(
        count(&text, "reward screen event from the log") >= 1,
        "{text}"
    );
    assert!(!text.contains("de1e7ed0"), "{text}");
}

#[test]
fn riven_cues_obey_staleness_and_retire_on_game_transitions() {
    let mut session = Session::start(AccessMode::Overlay);
    let sequence = || session.runtime.snapshot().slices.riven_cycle.sequence;
    let initial = sequence();
    session.observe(Observation::RivenCycle {
        at: LogStamp {
            stale_ms: 5_001,
            ..Default::default()
        },
    });
    assert_eq!(session.snapshot().slices.riven_cycle.sequence, initial);
    session.observe(Observation::RivenCycle {
        at: LogStamp::default(),
    });
    let cue = session.snapshot().slices.riven_cycle;
    assert!(cue.sequence > initial && cue.observed_at.is_some());
    session.observe(Observation::GameReplaced);
    let cue = session.snapshot().slices.riven_cycle;
    assert!(cue.observed_at.is_none());
    session.observe(Observation::RivenCycle {
        at: LogStamp::default(),
    });
    session.observe(Observation::GameProcess { running: false });
    assert!(session.snapshot().slices.riven_cycle.observed_at.is_none());
}

#[test]
fn chat_preview_cues_are_separate_and_retired_on_access_changes() {
    let mut session = Session::start(AccessMode::Overlay);
    let before = session.snapshot().slices.riven_chat.sequence;
    let cycle = session.snapshot().slices.riven_cycle.sequence;
    session.observe(Observation::RivenChatPreview {
        open: true,
        at: LogStamp {
            stale_ms: 2_001,
            ..Default::default()
        },
    });
    assert_eq!(session.snapshot().slices.riven_chat.sequence, before);
    session.observe(Observation::RivenChatPreview {
        open: true,
        at: LogStamp::default(),
    });
    assert!(session.snapshot().slices.riven_chat.observed_at.is_some());
    assert_eq!(session.snapshot().slices.riven_cycle.sequence, cycle);
    session.observe(Observation::RivenChatPreview {
        open: false,
        at: LogStamp::default(),
    });
    assert!(session.snapshot().slices.riven_chat.observed_at.is_none());
    session.observe(Observation::RivenChatPreview {
        open: true,
        at: LogStamp::default(),
    });
    session.run(AccessIntent::SetAccessMode(AccessMode::Companion));
    assert!(session.snapshot().slices.riven_chat.observed_at.is_none());
}

#[test]
fn relic_picker_cues_track_the_source_and_clear_on_access_downgrade() {
    use runtime::{LogSource, RelicPickerEvent};

    let mut session = Session::start(AccessMode::Full);
    let picker = |event, stale_ms| Observation::RelicPicker {
        event,
        at: LogStamp {
            source: LogSource::ProtonDebugStr,
            stale_ms,
            ..LogStamp::default()
        },
    };
    session.observe(picker(
        RelicPickerEvent::RoundOpened(runtime::FissureEra::Lith),
        10_001,
    ));
    assert!(session.snapshot().slices.relic_picker.observed_at.is_none());
    session.observe(picker(
        RelicPickerEvent::RoundOpened(runtime::FissureEra::Lith),
        0,
    ));
    assert_eq!(
        session.snapshot().slices.relic_picker.mission_era,
        Some(runtime::FissureEra::Lith)
    );
    session.observe(picker(RelicPickerEvent::Closed, 0));
    assert_eq!(session.snapshot().slices.relic_picker.mission_era, None);
    session.observe(picker(RelicPickerEvent::Opened, 10_001));
    assert!(session.snapshot().slices.relic_picker.observed_at.is_none());
    session.observe(picker(RelicPickerEvent::Opened, 0));
    let cue = session.snapshot().slices.relic_picker;
    assert!(cue.observed_at.is_some());
    assert_eq!(cue.source, LogSource::ProtonDebugStr);
    session.run(AccessIntent::SetRivenOverlay(false));
    assert_eq!(
        session.snapshot().slices.relic_picker.sequence,
        cue.sequence
    );
    session.observe(picker(RelicPickerEvent::Closed, 10_001));
    assert!(session.snapshot().slices.relic_picker.observed_at.is_none());
    session.observe(picker(RelicPickerEvent::Opened, 0));
    session.run(AccessIntent::SetAccessMode(AccessMode::Overlay));
    assert!(session.snapshot().slices.relic_picker.observed_at.is_none());
    wait_until("the replacement monitor sink", || {
        session.fake.monitor_sinks().len() >= 2
    });
    session.observe(picker(RelicPickerEvent::Opened, 0));
    assert!(session.snapshot().slices.relic_picker.observed_at.is_none());
}
