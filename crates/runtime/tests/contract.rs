//! The runtime contract, exercised through the public API with the fake backend.

use crate::probe::Probe;
use crate::setup::setup;
use crate::wait::{WAIT, wait_until};

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use runtime::access::{AccessBackend, AccessIntent, AccessMode, AccessPolicy, PersistedSetup};
use runtime::collection::{
    CollectionIntent, CollectionRow, InventoryBackend, InventoryRead, RefreshState,
};
use runtime::fake::FakeBackend;
use runtime::market::MarketIntent;
use runtime::{
    BackendError, Backends, CancelToken, Capability, Epoch, FallbackSecrets, Intent, IntentError,
    IntentId, Observation, Outcome, OverlayIntent, Runtime, Secret, SecretBacking, SecretError,
    SecretStore, SliceId, StoreCallError, StoreThread,
};

fn start(fake: &Arc<FakeBackend>) -> Runtime {
    Runtime::start(fake.backends()).expect("core thread")
}

fn row(id: &str) -> CollectionRow {
    CollectionRow {
        id: id.into(),
        name: id.to_uppercase(),
        quantity: 1,
        ..CollectionRow::default()
    }
}

#[test]
fn startup_publishes_every_slice_from_persisted_state() {
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Overlay))
            .with_saved_rows(vec![row("a"), row("b")]),
    );
    let runtime = start(&fake);
    let mut probe = Probe::new(&runtime);
    probe.initial();

    let snapshot = runtime.snapshot();
    for id in SliceId::ALL {
        assert!(snapshot.epoch(id) > Epoch::NEVER, "{id:?} never published");
    }
    assert!(snapshot.slices.setup.configured);
    assert_eq!(snapshot.slices.setup.mode, AccessMode::Overlay);
    assert_eq!(snapshot.slices.collection.total_entries, 2);
    assert_eq!(snapshot.slices.market.backing, Some(SecretBacking::Session));
    assert!(snapshot.slices.market.backing_note.is_some());
}

#[test]
fn unconfigured_setup_starts_in_companion() {
    let runtime = start(&Arc::new(FakeBackend::new()));
    let mut probe = Probe::new(&runtime);
    probe.initial();
    let setup = runtime.snapshot().slices.setup;
    assert!(!setup.configured);
    assert_eq!(setup.mode, AccessMode::Companion);
}

#[test]
fn changes_carry_only_what_changed() {
    let fake = Arc::new(FakeBackend::new());
    let runtime = start(&fake);
    let mut probe = Probe::new(&runtime);
    probe.initial();
    let before = runtime.snapshot();

    let id = runtime.dispatch(AccessIntent::SetMasteryMarks(true));
    assert_eq!(probe.finish(id), Outcome::Done);
    assert_eq!(
        probe.outcomes_of(id),
        vec![Outcome::Accepted, Outcome::Done]
    );

    let after = runtime.snapshot();
    for id in SliceId::ALL {
        let bumped = after.epoch(id) > before.epoch(id);
        assert_eq!(bumped, id == SliceId::Setup, "{id:?}");
    }
    assert!(after.slices.setup.preferences.mastery_marks);
    assert_eq!(
        fake.saved_setup().map(|s| s.preferences.mastery_marks),
        Some(true)
    );
    assert!(probe.subscription.changes().is_empty());
}

#[test]
fn wake_ups_coalesce_until_the_consumer_pulls() {
    let fake = Arc::new(FakeBackend::new());
    let runtime = start(&fake);
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&wakes);
    let subscription = runtime.subscribe(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    wait_until("initial slices", || {
        SliceId::ALL
            .iter()
            .all(|&id| runtime.snapshot().epoch(id) > Epoch::NEVER)
    });
    let mut probe = Probe::new(&runtime);
    let _ = subscription.changes();
    // A wake-up for the startup publish may still be in flight here; it lands in this window or
    // the previous one, and either way the window sees at most one.
    let woken = wakes.load(Ordering::SeqCst);
    let ids: Vec<IntentId> = (0..20)
        .map(|i| runtime.dispatch(AccessIntent::SetMasteryMarks(i % 2 == 0)))
        .collect();
    probe.finish(ids[19]);
    thread::sleep(Duration::from_millis(20));
    let burst = wakes.load(Ordering::SeqCst) - woken;
    assert!(
        burst <= 1,
        "{burst} wake-ups for 20 publishes and 20 outcomes left unread"
    );

    let changes = subscription.changes();
    assert_eq!(changes.changed(), vec![SliceId::Setup]);
    let expected: Vec<(IntentId, Outcome)> = ids.iter().map(|&id| (id, Outcome::Done)).collect();
    let final_outcomes: Vec<_> = changes
        .outcomes
        .into_iter()
        .filter(|(_, outcome)| outcome.is_final())
        .collect();
    assert_eq!(final_outcomes, expected);
    assert!(subscription.changes().is_empty());
}

#[test]
fn outcome_log_reports_what_a_slow_subscriber_missed() {
    let runtime = start(&Arc::new(FakeBackend::new()));
    let slow = runtime.subscribe(|| {});
    let mut probe = Probe::new(&runtime);
    probe.initial();
    let ids: Vec<IntentId> = (0..300)
        .map(|_| runtime.dispatch(Intent::CollectReport))
        .collect();
    probe.finish(*ids.last().unwrap());

    let changes = slow.changes();
    assert_eq!(changes.outcomes.len(), 256);
    assert_eq!(changes.outcomes_missed, 44);
    assert_eq!(
        changes.outcomes.last().map(|(id, _)| *id),
        ids.last().copied()
    );
    let again = slow.changes();
    assert!(again.outcomes.is_empty());
    assert_eq!(again.outcomes_missed, 0);
}

#[test]
fn unimplemented_intents_name_their_chunk() {
    let runtime = start(&Arc::new(FakeBackend::new()));
    let mut probe = Probe::new(&runtime);
    let cases: Vec<Intent> = vec![Intent::CollectReport];
    let error = IntentError::NotImplemented {};
    assert_eq!(error.to_string(), "not implemented yet");
    assert_eq!(format!("{error:?}"), "NotImplemented");
    for intent in cases {
        let id = runtime.dispatch(intent);
        assert_eq!(
            probe.finish(id),
            Outcome::Failed(IntentError::NotImplemented {})
        );
    }
    let id = runtime.dispatch(AccessIntent::AuthorizeScreenCapture);
    assert!(matches!(
        probe.finish(id),
        Outcome::Failed(IntentError::Denied(_))
    ));
    let id = runtime.dispatch(Intent::Overlay(OverlayIntent::PreviewReward));
    assert!(matches!(
        probe.finish(id),
        Outcome::Failed(IntentError::Denied(_))
    ));
}

#[test]
fn credentials_never_reach_debug_output() {
    let intent: Intent = MarketIntent::SignIn {
        email: Secret::new("player@example.invalid"),
        password: Secret::new("hunter2"),
    }
    .into();
    let printed = format!("{intent:?}");
    assert!(!printed.contains("hunter2"), "{printed}");
    assert!(!printed.contains("player@example.invalid"), "{printed}");
}

#[test]
fn failed_save_leaves_setup_unchanged() {
    let fake = Arc::new(FakeBackend::new());
    let runtime = start(&fake);
    let mut probe = Probe::new(&runtime);
    probe.initial();
    fake.fail_saves(true);
    let id = runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Full));
    assert!(matches!(
        probe.finish(id),
        Outcome::Failed(IntentError::Backend(_))
    ));
    assert_eq!(runtime.snapshot().slices.setup.mode, AccessMode::Companion);
    assert_eq!(fake.saved_setup(), None);
}

#[test]
fn inventory_refresh_is_denied_without_full_access() {
    for mode in [AccessMode::Companion, AccessMode::Overlay] {
        let fake = Arc::new(FakeBackend::new().with_setup(setup(mode)));
        let runtime = start(&fake);
        let mut probe = Probe::new(&runtime);
        let id = runtime.dispatch(CollectionIntent::RefreshInventory);
        assert!(matches!(
            probe.finish(id),
            Outcome::Failed(IntentError::Denied(_))
        ));
        assert_eq!(probe.outcomes_of(id).len(), 1, "{mode:?}");
        assert_eq!(fake.inventory_running(), 0);
    }
}

#[test]
fn inventory_refresh_is_accepted_then_done() {
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_game_rows(vec![row("x"), row("y"), row("z")]),
    );
    let runtime = start(&fake);
    let mut probe = Probe::new(&runtime);
    probe.initial();
    let id = runtime.dispatch(CollectionIntent::RefreshInventory);
    assert_eq!(probe.finish(id), Outcome::Done);
    assert_eq!(
        probe.outcomes_of(id),
        vec![Outcome::Accepted, Outcome::Done]
    );
    let collection = runtime.snapshot().slices.collection;
    assert_eq!(collection.total_entries, 3);
    assert_eq!(collection.inventory, RefreshState::Idle);
}

#[test]
fn a_panicking_worker_fails_its_intent_and_the_runtime_survives() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let runtime = start(&fake);
    let mut probe = Probe::new(&runtime);
    fake.panic_inventory(true);
    let id = runtime.dispatch(CollectionIntent::RefreshInventory);
    assert_eq!(
        probe.finish(id),
        Outcome::Failed(IntentError::WorkerPanicked)
    );

    fake.panic_inventory(false);
    let id = runtime.dispatch(CollectionIntent::RefreshInventory);
    assert_eq!(probe.finish(id), Outcome::Done);
}

#[test]
fn downgrade_joins_prohibited_workers_before_reporting_done() {
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_game_rows(vec![row("late")]),
    );
    let runtime = start(&fake);
    let mut probe = Probe::new(&runtime);
    probe.initial();
    fake.hold_inventory(true);
    let refresh = runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("the inventory worker", || fake.inventory_running() == 1);

    let downgrade = runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    assert_eq!(probe.finish(downgrade), Outcome::Done);
    assert_eq!(
        fake.inventory_running(),
        0,
        "worker still running after Done"
    );
    assert_eq!(
        probe.outcomes_of(refresh),
        vec![Outcome::Accepted, Outcome::Failed(IntentError::Cancelled)]
    );

    let positions: Vec<IntentId> = probe.outcomes.iter().map(|(id, _)| *id).collect();
    let cancelled = positions.iter().rposition(|id| *id == refresh).unwrap();
    let done = positions.iter().rposition(|id| *id == downgrade).unwrap();
    assert!(
        cancelled < done,
        "cancellation must be visible before the downgrade's Done"
    );

    let snapshot = runtime.snapshot();
    assert_eq!(snapshot.slices.setup.mode, AccessMode::Companion);
    assert_eq!(snapshot.slices.collection.inventory, RefreshState::Idle);
    assert_eq!(
        snapshot.slices.collection.total_entries, 0,
        "stale result published"
    );
}

#[test]
fn upgrade_keeps_running_workers() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let runtime = start(&fake);
    let mut probe = Probe::new(&runtime);
    fake.hold_inventory(true);
    let refresh = runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("the inventory worker", || fake.inventory_running() == 1);
    let same = runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Full));
    assert_eq!(probe.finish(same), Outcome::Done);
    assert_eq!(fake.inventory_running(), 1);
    fake.hold_inventory(false);
    assert_eq!(probe.finish(refresh), Outcome::Done);
}

#[test]
fn observations_update_health() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Overlay)));
    let runtime = start(&fake);
    let mut probe = Probe::new(&runtime);
    probe.initial();
    wait_until("the monitor sink", || !fake.monitor_sinks().is_empty());
    let sink = fake.monitor_sinks().remove(0);
    assert!(sink.send(Observation::GameProcess { running: true }));
    loop {
        if let Some(health) = probe.pull().health {
            assert!(health.game_running);
            break;
        }
    }
    let epoch = runtime.snapshot().epoch(SliceId::Health);
    assert!(sink.send(Observation::GameProcess { running: true }));
    runtime.flush().unwrap();
    assert_eq!(
        runtime.snapshot().epoch(SliceId::Health),
        epoch,
        "unchanged health republished"
    );
}

#[test]
fn shutdown_stops_workers_and_fails_later_intents() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let runtime = start(&fake);
    let mut probe = Probe::new(&runtime);
    fake.hold_inventory(true);
    let refresh = runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("the inventory worker", || fake.inventory_running() == 1);

    runtime.shutdown();
    assert_eq!(fake.inventory_running(), 0);
    assert_eq!(
        probe.finish(refresh),
        Outcome::Failed(IntentError::Shutdown)
    );

    let late = runtime.dispatch(AccessIntent::SetMasteryMarks(true));
    assert_eq!(probe.finish(late), Outcome::Failed(IntentError::Shutdown));
    runtime.shutdown();
}

#[test]
fn dropping_the_last_handle_shuts_down() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let runtime = start(&fake);
    let mut probe = Probe::new(&runtime);
    fake.hold_inventory(true);
    let refresh = runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("the inventory worker", || fake.inventory_running() == 1);
    let clone = runtime.clone();
    drop(runtime);
    assert_eq!(
        fake.inventory_running(),
        1,
        "a clone keeps the runtime alive"
    );
    drop(clone);
    assert_eq!(fake.inventory_running(), 0);
    assert_eq!(
        probe.finish(refresh),
        Outcome::Failed(IntentError::Shutdown)
    );
}

/// Takes the last runtime handle from `0` and drops it on the worker thread.
struct DropsRuntime(Arc<Mutex<Option<Runtime>>>);

impl InventoryBackend for DropsRuntime {
    fn load_saved(&self) -> Result<InventoryRead, BackendError> {
        Ok(InventoryRead::default())
    }

    fn acquire_inventory(&self, _: &CancelToken) -> Result<InventoryRead, BackendError> {
        let deadline = Instant::now() + WAIT;
        let runtime = loop {
            if let Some(runtime) = self.0.lock().unwrap().take() {
                break runtime;
            }
            assert!(Instant::now() < deadline, "the handle never arrived");
            thread::sleep(Duration::from_millis(1));
        };
        drop(runtime);
        Ok(InventoryRead::default())
    }
}

#[test]
fn a_worker_dropping_the_last_handle_does_not_deadlock() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let slot = Arc::new(Mutex::new(None));
    let backends = Backends {
        inventory: Arc::new(DropsRuntime(Arc::clone(&slot))),
        ..fake.backends()
    };
    let runtime = Runtime::start(backends).expect("core thread");
    let mut probe = Probe::new(&runtime);
    let id = runtime.dispatch(CollectionIntent::RefreshInventory);
    *slot.lock().unwrap() = Some(runtime);
    assert_eq!(probe.finish(id), Outcome::Failed(IntentError::Shutdown));
}

#[test]
fn policies_match_the_access_modes() {
    use Capability::*;
    let all = [
        Network,
        ProcessPresence,
        EeLog,
        Capture,
        Overlay,
        ProcessMemory,
    ];
    let allowed = |policy: AccessPolicy| -> Vec<Capability> {
        all.into_iter().filter(|&c| policy.allows(c)).collect()
    };
    assert_eq!(allowed(AccessMode::Companion.policy()), vec![Network]);
    assert_eq!(
        allowed(AccessMode::Overlay.policy()),
        vec![Network, ProcessPresence, EeLog, Capture, Overlay]
    );
    assert_eq!(allowed(AccessMode::Full.policy()), all.to_vec());
}

#[test]
fn store_thread_runs_jobs_in_order() {
    let store = StoreThread::spawn(Vec::<u32>::new()).unwrap();
    for i in 0..10 {
        store.exec(move |v| v.push(i)).unwrap();
    }
    assert_eq!(
        store.call(|v| v.clone()).unwrap(),
        (0..10).collect::<Vec<_>>()
    );
}

#[test]
fn store_thread_survives_a_panicking_job() {
    let store = StoreThread::spawn(0u32).unwrap();
    assert_eq!(
        store.call(|_| -> u32 { panic!("job failed") }),
        Err(StoreCallError::Panicked)
    );
    assert_eq!(
        StoreCallError::Panicked.to_string(),
        "the store job failed unexpectedly"
    );
    store.exec(|_| panic!("asynchronous job failed")).unwrap();
    assert_eq!(store.call(|n| *n), Ok(0));
}

#[test]
fn store_thread_drop_finishes_queued_jobs() {
    let (done, finished) = mpsc::channel();
    let store = StoreThread::spawn(()).unwrap();
    for i in 0..5 {
        let done = done.clone();
        store
            .exec(move |_| {
                thread::sleep(Duration::from_millis(2));
                done.send(i).unwrap();
            })
            .unwrap();
    }
    drop(store);
    assert_eq!(finished.try_iter().collect::<Vec<_>>(), vec![0, 1, 2, 3, 4]);
}

struct FlakyKeyring {
    fail: std::sync::atomic::AtomicBool,
    value: std::sync::Mutex<Option<Secret>>,
}

impl SecretStore for FlakyKeyring {
    fn load(&self) -> Result<Option<Secret>, SecretError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(SecretError("keyring locked".into()));
        }
        Ok(self.value.lock().unwrap().clone())
    }

    fn store(&self, secret: &Secret) -> Result<(), SecretError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(SecretError("keyring locked".into()));
        }
        *self.value.lock().unwrap() = Some(secret.clone());
        Ok(())
    }

    fn clear(&self) -> Result<(), SecretError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(SecretError("keyring locked".into()));
        }
        self.value.lock().unwrap().take();
        Ok(())
    }

    fn backing(&self) -> SecretBacking {
        SecretBacking::Keyring
    }
}

fn flaky(fail: bool) -> Arc<FlakyKeyring> {
    Arc::new(FlakyKeyring {
        fail: fail.into(),
        value: Default::default(),
    })
}

struct Shared(Arc<FlakyKeyring>);

impl SecretStore for Shared {
    fn load(&self) -> Result<Option<Secret>, SecretError> {
        self.0.load()
    }
    fn store(&self, secret: &Secret) -> Result<(), SecretError> {
        self.0.store(secret)
    }
    fn clear(&self) -> Result<(), SecretError> {
        self.0.clear()
    }
    fn backing(&self) -> SecretBacking {
        self.0.backing()
    }
}

#[test]
fn secrets_use_the_keyring_while_it_works() {
    let keyring = flaky(false);
    let secrets = FallbackSecrets::new(Ok(Box::new(Shared(Arc::clone(&keyring)))));
    secrets.store(&Secret::new("token")).unwrap();
    assert_eq!(secrets.backing(), SecretBacking::Keyring);
    assert_eq!(secrets.fallback_reason(), None);
    assert_eq!(
        keyring
            .value
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.expose().to_owned()),
        Some("token".into())
    );
}

#[test]
fn secrets_fall_back_to_the_session_visibly_and_stay_there() {
    let keyring = flaky(true);
    let secrets = FallbackSecrets::new(Ok(Box::new(Shared(Arc::clone(&keyring)))));
    secrets.store(&Secret::new("token")).unwrap();
    assert_eq!(secrets.backing(), SecretBacking::Session);
    assert_eq!(secrets.fallback_reason().as_deref(), Some("keyring locked"));
    assert_eq!(
        secrets.load().unwrap().map(|s| s.expose().to_owned()),
        Some("token".into())
    );

    keyring.fail.store(false, Ordering::SeqCst);
    assert_eq!(
        secrets.backing(),
        SecretBacking::Session,
        "no silent switch back"
    );
    assert!(
        keyring.value.lock().unwrap().is_none(),
        "token written to the keyring"
    );

    *keyring.value.lock().unwrap() = Some(Secret::new("old"));
    secrets.clear().unwrap();
    assert!(secrets.load().unwrap().is_none());
    assert!(
        keyring.value.lock().unwrap().is_none(),
        "old keyring token survived clear"
    );
}

#[test]
fn a_session_token_supersedes_an_older_keyring_token() {
    let keyring = flaky(false);
    *keyring.value.lock().unwrap() = Some(Secret::new("old"));
    let secrets = FallbackSecrets::new(Ok(Box::new(Shared(Arc::clone(&keyring)))));
    keyring.fail.store(true, Ordering::SeqCst);
    assert!(secrets.load().is_err());
    assert_eq!(secrets.backing(), SecretBacking::Keyring);
    secrets.store(&Secret::new("new")).unwrap();
    assert_eq!(secrets.backing(), SecretBacking::Session);

    keyring.fail.store(false, Ordering::SeqCst);
    secrets.store(&Secret::new("new")).unwrap();
    assert!(
        keyring.value.lock().unwrap().is_none(),
        "the old token would win at the next launch"
    );
    assert_eq!(
        secrets.load().unwrap().map(|s| s.expose().to_owned()),
        Some("new".into())
    );
}

#[test]
fn secrets_without_a_keyring_start_in_session() {
    let secrets = FallbackSecrets::new(Err(SecretError("no secret service".into())));
    assert_eq!(secrets.backing(), SecretBacking::Session);
    assert_eq!(
        secrets.fallback_reason().as_deref(),
        Some("no secret service")
    );
    secrets.clear().unwrap();
}

struct PanicOnAccess(AtomicUsize);

impl AccessBackend for PanicOnAccess {
    fn load_setup(&self) -> Result<Option<PersistedSetup>, BackendError> {
        Ok(Some(setup(AccessMode::Full)))
    }
    fn save_setup(&self, _: &PersistedSetup) -> Result<(), BackendError> {
        Ok(())
    }
    fn memory_access(&self) -> warframe_acquisition::MemoryAccess {
        if self.0.fetch_add(1, Ordering::SeqCst) > 0 {
            panic!("scripted core failure");
        }
        warframe_acquisition::MemoryAccess::Unrestricted
    }
}

#[test]
fn core_command_panic_reports_health_and_rejects_later_intents() {
    let fake = Arc::new(FakeBackend::new());
    let backends = Backends {
        access: Arc::new(PanicOnAccess(AtomicUsize::new(0))),
        ..fake.backends()
    };
    let runtime = Runtime::start(backends).unwrap();
    let mut probe = Probe::new(&runtime);
    runtime.flush().unwrap();
    let id = runtime.dispatch(AccessIntent::RecheckMemoryAccess);
    assert_eq!(probe.finish(id), Outcome::Failed(IntentError::CorePanicked));
    assert_eq!(
        runtime.snapshot().slices.health.runtime.state,
        runtime::HealthState::Failed
    );
    let late = runtime.dispatch(AccessIntent::SetMasteryMarks(true));
    assert_eq!(
        probe.finish(late),
        Outcome::Failed(IntentError::CorePanicked)
    );
    assert_eq!(runtime.flush(), Err(IntentError::CorePanicked));
}

#[test]
fn panicking_subscriber_does_not_stop_notifications_or_the_core() {
    let fake = Arc::new(FakeBackend::new());
    let runtime = start(&fake);
    let panicking = runtime.subscribe(|| panic!("scripted subscriber failure"));
    let mut probe = Probe::new(&runtime);
    runtime.flush().unwrap();
    panicking.changes();
    let id = runtime.dispatch(AccessIntent::SetMasteryMarks(false));
    assert_eq!(probe.finish(id), Outcome::Done);
    panicking.changes();
    let id = runtime.dispatch(AccessIntent::SetMasteryMarks(true));
    assert_eq!(probe.finish(id), Outcome::Done);
}

#[test]
fn shutdown_from_a_subscriber_callback_finishes_intents() {
    let runtime = start(&Arc::new(FakeBackend::new()));
    let mut probe = Probe::new(&runtime);
    runtime.flush().unwrap();
    let armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let callback_armed = Arc::clone(&armed);
    let callback_runtime = runtime.clone();
    let (stopped, stop_requested) = mpsc::channel();
    let callback = runtime.subscribe(move || {
        if callback_armed.swap(false, Ordering::SeqCst) {
            callback_runtime.shutdown();
            stopped.send(()).unwrap();
        }
    });
    callback.changes();
    armed.store(true, Ordering::SeqCst);

    let id = runtime.dispatch(AccessIntent::SetMasteryMarks(true));
    assert!(probe.finish(id).is_final());
    stop_requested
        .recv_timeout(WAIT)
        .expect("callback did not stop runtime");
    assert_eq!(runtime.flush(), Err(IntentError::Shutdown));
    let late = runtime.dispatch(AccessIntent::SetMasteryMarks(false));
    assert_eq!(probe.finish(late), Outcome::Failed(IntentError::Shutdown));
}

#[test]
fn dispatch_accepts_a_reentrant_intent_conversion() {
    struct Reentrant(Runtime);

    impl From<Reentrant> for Intent {
        fn from(reentrant: Reentrant) -> Self {
            reentrant.0.dispatch(AccessIntent::SetMasteryMarks(true));
            AccessIntent::SetMasteryMarks(false).into()
        }
    }

    let runtime = start(&Arc::new(FakeBackend::new()));
    let worker_runtime = runtime.clone();
    let (completed, result) = mpsc::channel();
    let worker = thread::spawn(move || {
        let id = worker_runtime.dispatch(Reentrant(worker_runtime.clone()));
        completed.send(id).unwrap();
    });
    result
        .recv_timeout(WAIT)
        .expect("intent conversion blocked dispatch");
    worker.join().unwrap();
    runtime.flush().unwrap();
}

#[test]
fn shutdown_racing_dispatch_always_produces_a_final_outcome() {
    for _ in 0..10 {
        let runtime = start(&Arc::new(FakeBackend::new()));
        let mut probe = Probe::new(&runtime);
        runtime.flush().unwrap();
        let gate = Arc::new(std::sync::Barrier::new(33));
        let threads: Vec<_> = (0..32)
            .map(|_| {
                let runtime = runtime.clone();
                let gate = Arc::clone(&gate);
                thread::spawn(move || {
                    gate.wait();
                    runtime.dispatch(AccessIntent::SetMasteryMarks(true))
                })
            })
            .collect();
        gate.wait();
        runtime.shutdown();
        for worker in threads {
            let id = worker.join().unwrap();
            assert!(probe.finish(id).is_final());
            assert_eq!(
                probe
                    .outcomes_of(id)
                    .iter()
                    .filter(|outcome| outcome.is_final())
                    .count(),
                1
            );
        }
    }
}

struct PanicOnLoad;

impl AccessBackend for PanicOnLoad {
    fn load_setup(&self) -> Result<Option<PersistedSetup>, BackendError> {
        panic!("scripted startup failure")
    }

    fn save_setup(&self, _: &PersistedSetup) -> Result<(), BackendError> {
        Ok(())
    }
}

#[test]
fn startup_panic_reports_health_and_a_typed_failure() {
    let fake = Arc::new(FakeBackend::new());
    let runtime = Runtime::start(Backends {
        access: Arc::new(PanicOnLoad),
        ..fake.backends()
    })
    .unwrap();
    let mut probe = Probe::new(&runtime);
    let id = runtime.dispatch(AccessIntent::SetMasteryMarks(false));
    assert_eq!(probe.finish(id), Outcome::Failed(IntentError::CorePanicked));
    assert_eq!(
        runtime.snapshot().slices.health.runtime.state,
        runtime::HealthState::Failed
    );
}

struct BlockingLoad {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl AccessBackend for BlockingLoad {
    fn load_setup(&self) -> Result<Option<PersistedSetup>, BackendError> {
        self.entered.send(()).unwrap();
        self.release.lock().unwrap().recv().unwrap();
        Ok(None)
    }

    fn save_setup(&self, _: &PersistedSetup) -> Result<(), BackendError> {
        Ok(())
    }
}

#[test]
fn startup_load_runs_off_the_calling_thread() {
    let fake = Arc::new(FakeBackend::new());
    let (entered, loading) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let backends = Backends {
        access: Arc::new(BlockingLoad {
            entered,
            release: Mutex::new(blocked),
        }),
        ..fake.backends()
    };
    let (started, result) = mpsc::channel();
    let starter = thread::spawn(move || started.send(Runtime::start(backends)).unwrap());
    let started_result = result.recv_timeout(Duration::from_secs(1));
    release.send(()).unwrap();
    starter.join().unwrap();
    let runtime = started_result.expect("startup blocked on loading").unwrap();
    loading.recv_timeout(WAIT).expect("load did not begin");
    runtime.flush().unwrap();
}

#[test]
fn shutdown_timeout_retains_join_for_a_later_caller() {
    struct HungInventory {
        started: mpsc::SyncSender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl InventoryBackend for HungInventory {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            Ok(InventoryRead::default())
        }
        fn acquire_inventory(&self, _: &CancelToken) -> Result<InventoryRead, BackendError> {
            let _ = self.started.send(());
            let _ = self.release.lock().unwrap().recv();
            Err(BackendError::Cancelled)
        }
    }
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let mut backends = fake.backends();
    let (started, waiting) = mpsc::sync_channel(0);
    let (release, blocked) = mpsc::channel();
    backends.inventory = Arc::new(HungInventory {
        started,
        release: Mutex::new(blocked),
    });
    let runtime = Runtime::start(backends).unwrap();
    runtime.dispatch(CollectionIntent::RefreshInventory);
    waiting.recv_timeout(WAIT).unwrap();
    let before = Instant::now();
    assert!(!runtime.shutdown_within(Duration::from_secs(2)));
    assert!(before.elapsed() >= Duration::from_secs(2));
    release.send(()).unwrap();
    assert!(runtime.shutdown_within(WAIT));
    assert!(runtime.shutdown_within(Duration::ZERO));
}

#[test]
fn blocked_setup_save_keeps_core_responsive_and_serializes_later_setup() {
    struct GatedSetup {
        saved: Mutex<PersistedSetup>,
        count: AtomicUsize,
        started: mpsc::SyncSender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl AccessBackend for GatedSetup {
        fn load_setup(&self) -> Result<Option<PersistedSetup>, BackendError> {
            Ok(Some(*self.saved.lock().unwrap()))
        }
        fn save_setup(&self, next: &PersistedSetup) -> Result<(), BackendError> {
            if self.count.fetch_add(1, Ordering::SeqCst) == 0 {
                self.started.send(()).unwrap();
                self.release.lock().unwrap().recv().unwrap();
            }
            *self.saved.lock().unwrap() = *next;
            Ok(())
        }
    }
    let (started, waiting) = mpsc::sync_channel(0);
    let (release, blocked) = mpsc::channel();
    let access = Arc::new(GatedSetup {
        saved: Mutex::new(setup(AccessMode::Full)),
        count: AtomicUsize::new(0),
        started,
        release: Mutex::new(blocked),
    });
    let fake = Arc::new(FakeBackend::new());
    let mut backends = fake.backends();
    backends.access = access.clone();
    let runtime = Runtime::start(backends).unwrap();
    let mut probe = Probe::new(&runtime);
    probe.initial();
    let down = runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    waiting.recv_timeout(WAIT).unwrap();
    let preference = runtime.dispatch(AccessIntent::SetMasteryMarks(false));
    let up = runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Full));
    let forbidden = runtime.dispatch(CollectionIntent::RefreshInventory);
    runtime.flush().unwrap();
    assert!(matches!(
        probe.finish(forbidden),
        Outcome::Failed(IntentError::Denied(_))
    ));
    assert!(!probe.outcomes_of(down).iter().any(Outcome::is_final));
    release.send(()).unwrap();
    assert_eq!(probe.finish(down), Outcome::Done);
    assert_eq!(probe.finish(preference), Outcome::Done);
    assert_eq!(probe.finish(up), Outcome::Done);
    let saved = *access.saved.lock().unwrap();
    assert_eq!(saved.mode, AccessMode::Full);
    assert!(!saved.preferences.mastery_marks);
    let setup = runtime.snapshot().slices.setup;
    assert_eq!(setup.mode, AccessMode::Full);
    assert!(!setup.preferences.mastery_marks);
}

#[test]
fn an_upgrade_keeps_the_old_monitor_during_save_and_shutdown_cannot_deadlock() {
    struct GatedUpgrade {
        entered: mpsc::SyncSender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl AccessBackend for GatedUpgrade {
        fn load_setup(&self) -> Result<Option<PersistedSetup>, BackendError> {
            Ok(Some(setup(AccessMode::Overlay)))
        }
        fn save_setup(&self, _: &PersistedSetup) -> Result<(), BackendError> {
            self.entered.send(()).unwrap();
            self.release.lock().unwrap().recv().unwrap();
            Ok(())
        }
    }
    for shutting_down in [false, true] {
        let fake = Arc::new(FakeBackend::new());
        let (entered, waiting) = mpsc::sync_channel(0);
        let (release, blocked) = mpsc::channel();
        let mut backends = fake.backends();
        backends.access = Arc::new(GatedUpgrade {
            entered,
            release: Mutex::new(blocked),
        });
        let runtime = Runtime::start(backends).unwrap();
        let mut probe = Probe::new(&runtime);
        probe.initial();
        let until = Instant::now() + WAIT;
        while fake.monitor_sinks().is_empty() && Instant::now() < until {
            thread::yield_now();
        }
        let sink = fake.monitor_sinks().remove(0);
        let id = runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Full));
        waiting.recv_timeout(WAIT).unwrap();
        assert!(sink.send(Observation::GameProcess { running: true }));
        runtime.flush().unwrap();
        assert!(runtime.snapshot().slices.health.game_running);
        assert_eq!(runtime.snapshot().slices.setup.mode, AccessMode::Overlay);
        if shutting_down {
            assert!(!runtime.shutdown_within(Duration::from_millis(30)));
        }
        release.send(()).unwrap();
        if shutting_down {
            assert!(runtime.shutdown_within(WAIT));
            assert_eq!(probe.finish(id), Outcome::Failed(IntentError::Shutdown));
        } else {
            assert_eq!(probe.finish(id), Outcome::Done);
            assert_eq!(runtime.snapshot().slices.setup.mode, AccessMode::Full);
            assert!(!sink.send(Observation::GameProcess { running: false }));
        }
    }
}

#[test]
fn portal_authorization_is_explicit_and_downgrade_joins_it() {
    use std::sync::atomic::AtomicBool;
    struct Portal {
        started: AtomicBool,
        exited: AtomicBool,
        stopped: AtomicBool,
    }
    impl AccessBackend for Portal {
        fn load_setup(&self) -> Result<Option<PersistedSetup>, BackendError> {
            Ok(Some(setup(AccessMode::Overlay)))
        }
        fn save_setup(&self, _: &PersistedSetup) -> Result<(), BackendError> {
            Ok(())
        }
        fn portal_capture_status(&self) -> Option<runtime::BackendHealth> {
            Some(runtime::BackendHealth::new(
                runtime::HealthState::Idle,
                "Select a window",
            ))
        }
        fn authorize_screen_capture(&self, cancel: &CancelToken) -> Result<(), BackendError> {
            self.started.store(true, Ordering::SeqCst);
            while !cancel.is_cancelled() {
                thread::yield_now();
            }
            self.exited.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn stop_screen_capture(&self) {
            assert!(self.exited.load(Ordering::SeqCst));
            self.stopped.store(true, Ordering::SeqCst);
        }
    }
    let portal = Arc::new(Portal {
        started: AtomicBool::new(false),
        exited: AtomicBool::new(false),
        stopped: AtomicBool::new(false),
    });
    let fake = Arc::new(FakeBackend::new());
    let mut backends = fake.backends();
    backends.access = portal.clone();
    let runtime = Runtime::start(backends).unwrap();
    let mut probe = Probe::new(&runtime);
    probe.initial();
    assert!(!portal.started.load(Ordering::SeqCst));
    let authorization = runtime.dispatch(AccessIntent::AuthorizeScreenCapture);
    wait_until("portal started", || portal.started.load(Ordering::SeqCst));
    let downgrade = runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    assert_eq!(probe.finish(downgrade), Outcome::Done);
    assert_eq!(
        probe.finish(authorization),
        Outcome::Failed(IntentError::Cancelled)
    );
    assert!(portal.stopped.load(Ordering::SeqCst));
    runtime.shutdown();
}

#[test]
fn portal_generation_not_status_text_invalidates_scans_and_refreshes_when_idle() {
    struct Portal {
        generation: AtomicUsize,
        status: AtomicUsize,
    }
    impl AccessBackend for Portal {
        fn load_setup(&self) -> Result<Option<PersistedSetup>, BackendError> {
            Ok(Some(setup(AccessMode::Overlay)))
        }
        fn save_setup(&self, _: &PersistedSetup) -> Result<(), BackendError> {
            Ok(())
        }
        fn portal_capture_status(&self) -> Option<runtime::BackendHealth> {
            Some(runtime::BackendHealth::new(
                runtime::HealthState::Idle,
                format!("status {}", self.status.load(Ordering::SeqCst)),
            ))
        }
        fn portal_capture_generation(&self) -> Option<u64> {
            Some(self.generation.load(Ordering::SeqCst) as u64)
        }
    }
    let portal = Arc::new(Portal {
        generation: AtomicUsize::new(1),
        status: AtomicUsize::new(1),
    });
    let fake = Arc::new(FakeBackend::new());
    let mut backends = fake.backends();
    backends.access = portal.clone();
    let runtime = Runtime::start(backends).unwrap();
    wait_until("initial portal status", || {
        runtime.snapshot().slices.health.portal_capture.is_some()
    });
    let sequence = runtime.snapshot().slices.overlay_scan.sequence;
    portal.status.store(2, Ordering::SeqCst);
    wait_until("updated portal status", || {
        runtime
            .snapshot()
            .slices
            .health
            .portal_capture
            .as_ref()
            .is_some_and(|s| s.message == "status 2")
    });
    assert_eq!(runtime.snapshot().slices.overlay_scan.sequence, sequence);
    portal.generation.store(2, Ordering::SeqCst);
    wait_until("new portal generation", || {
        runtime.snapshot().slices.overlay_scan.sequence != sequence
    });
    runtime.shutdown();
}

#[test]
fn private_data_is_withdrawn_on_downgrade_and_restored_on_promotion() {
    struct History;
    impl InventoryBackend for History {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            Ok(InventoryRead::default())
        }
        fn acquire_inventory(&self, _: &CancelToken) -> Result<InventoryRead, BackendError> {
            Err(BackendError::Refused("fixture"))
        }
        fn load_data(&self) -> Result<runtime::data::DataSlice, BackendError> {
            Ok(runtime::data::DataSlice {
                balances: vec![runtime::data::BalanceSample {
                    at: 1_700_000_000,
                    credits: Some(5),
                    ..Default::default()
                }],
                ..Default::default()
            })
        }
    }
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let runtime = Runtime::start(Backends {
        inventory: Arc::new(History),
        ..fake.backends()
    })
    .unwrap();
    let mut probe = Probe::new(&runtime);
    wait_until("private data loaded at startup", || {
        runtime.snapshot().slices.data.balances.len() == 1
    });
    let down = runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    assert_eq!(probe.finish(down), Outcome::Done);
    assert!(runtime.snapshot().slices.data.balances.is_empty());
    let denied = runtime.dispatch(runtime::data::DataIntent::Refresh);
    assert!(matches!(
        probe.finish(denied),
        Outcome::Failed(IntentError::Denied(_))
    ));
    let up = runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Full));
    assert_eq!(probe.finish(up), Outcome::Done);
    wait_until("private data restored", || {
        runtime.snapshot().slices.data.balances.len() == 1
    });
}

#[test]
fn automatic_history_failures_are_visible_until_refresh_and_duplicates_are_silent() {
    struct History(AtomicUsize);
    impl InventoryBackend for History {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            Ok(InventoryRead::default())
        }
        fn acquire_inventory(&self, _: &CancelToken) -> Result<InventoryRead, BackendError> {
            Err(BackendError::Refused("fixture"))
        }
        fn record_data_relic(&self, _: runtime::data::RelicOpening) -> Result<bool, BackendError> {
            match self.0.load(Ordering::SeqCst) {
                0 => Err(BackendError::Refused("private fixture detail")),
                1 => Ok(false),
                _ => Ok(true),
            }
        }
    }
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let history = Arc::new(History(AtomicUsize::new(0)));
    let runtime = Runtime::start(Backends {
        inventory: history.clone(),
        ..fake.backends()
    })
    .unwrap();
    let mut probe = Probe::new(&runtime);
    wait_until("monitor", || !fake.monitor_sinks().is_empty());
    let sink = fake.monitor_sinks().pop().unwrap();
    let initial = runtime.dispatch(runtime::data::DataIntent::Refresh);
    assert_eq!(probe.finish(initial), Outcome::Done);
    assert!(sink.send(Observation::RelicOpened {
        at: 1_700_000_000,
        uptime_ms: 100
    }));
    wait_until("history failure", || {
        runtime.snapshot().slices.data.error.is_some()
    });
    let error = runtime.snapshot().slices.data.error.clone().unwrap();
    assert_eq!(error, "Some account history could not be saved.");
    history.0.store(2, Ordering::SeqCst);
    let before = runtime.snapshot().epoch(SliceId::Data).get();
    assert!(sink.send(Observation::RelicOpened {
        at: 1_700_000_001,
        uptime_ms: 200
    }));
    wait_until("successful background reload", || {
        runtime.snapshot().epoch(SliceId::Data).get() >= before + 2
    });
    runtime.flush().unwrap();
    assert_eq!(
        runtime.snapshot().slices.data.error.as_deref(),
        Some(error.as_str())
    );
    let refresh = runtime.dispatch(runtime::data::DataIntent::Refresh);
    assert_eq!(probe.finish(refresh), Outcome::Done);
    assert!(runtime.snapshot().slices.data.error.is_none());
    history.0.store(1, Ordering::SeqCst);
    assert!(sink.send(Observation::RelicOpened {
        at: 1_700_000_002,
        uptime_ms: 300
    }));
    runtime.flush().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert!(runtime.snapshot().slices.data.error.is_none());
    assert!(
        sink.send(Observation::TradeCompleted(runtime_api::CompletedTrade {
            at: 1_700_000_003,
            uptime_ms: 400,
            partner: "private fixture".into(),
            offered: vec![("x".repeat(257), 1)],
            received: vec![("PLATINUM".into(), 1)],
        }))
    );
    wait_until("oversized history warning", || {
        runtime.snapshot().slices.data.error.is_some()
    });
    assert_eq!(
        runtime.snapshot().slices.data.error.as_deref(),
        Some(error.as_str())
    );
}

#[test]
fn superseded_history_refresh_is_cancelled_after_newer_results_publish() {
    struct History {
        block: AtomicUsize,
        started: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl InventoryBackend for History {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            Ok(InventoryRead::default())
        }
        fn acquire_inventory(&self, _: &CancelToken) -> Result<InventoryRead, BackendError> {
            Err(BackendError::Refused("fixture"))
        }
        fn load_data(&self) -> Result<runtime::data::DataSlice, BackendError> {
            if self.block.swap(0, Ordering::SeqCst) != 0 {
                self.started.send(()).unwrap();
                self.release.lock().unwrap().recv().unwrap();
            }
            Ok(runtime::data::DataSlice::default())
        }
    }
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let history = Arc::new(History {
        block: AtomicUsize::new(0),
        started: started_tx,
        release: Mutex::new(release_rx),
    });
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let runtime = Runtime::start(Backends {
        inventory: history.clone(),
        ..fake.backends()
    })
    .unwrap();
    let mut probe = Probe::new(&runtime);
    let first = runtime.dispatch(runtime::data::DataIntent::Refresh);
    assert_eq!(probe.finish(first), Outcome::Done);
    history.block.store(1, Ordering::SeqCst);
    let older = runtime.dispatch(runtime::data::DataIntent::Refresh);
    started_rx.recv_timeout(WAIT).unwrap();
    let newer = runtime.dispatch(runtime::data::DataIntent::Refresh);
    assert_eq!(probe.finish(newer), Outcome::Done);
    release_tx.send(()).unwrap();
    assert_eq!(probe.finish(older), Outcome::Failed(IntentError::Cancelled));
}

#[test]
fn saved_manual_trade_is_reloaded_after_done() {
    struct History(Mutex<Vec<runtime::data::Trade>>);
    impl InventoryBackend for History {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            Ok(InventoryRead::default())
        }
        fn acquire_inventory(&self, _: &CancelToken) -> Result<InventoryRead, BackendError> {
            Err(BackendError::Refused("fixture"))
        }
        fn load_data(&self) -> Result<runtime::data::DataSlice, BackendError> {
            Ok(runtime::data::DataSlice {
                trades: self.0.lock().unwrap().clone(),
                ..Default::default()
            })
        }
        fn record_data_trade(&self, trade: runtime::data::Trade) -> Result<bool, BackendError> {
            self.0.lock().unwrap().push(trade);
            Ok(true)
        }
    }
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let history = Arc::new(History(Mutex::new(Vec::new())));
    let runtime = Runtime::start(Backends {
        inventory: history,
        ..fake.backends()
    })
    .unwrap();
    let mut probe = Probe::new(&runtime);
    let id = runtime.dispatch(runtime::data::DataIntent::Record(runtime::data::Trade {
        id: "chosen by the caller".into(),
        at: 1_700_000_000,
        kind: runtime::data::TradeKind::Sale,
        item: "Example".into(),
        quantity: 1,
        platinum: 10,
        partner: None,
        source: String::new(),
        category: "Item".into(),
    }));
    assert_eq!(probe.finish(id), Outcome::Done);
    wait_until("saved trade reloaded", || {
        runtime.snapshot().slices.data.trades.len() == 1
    });
    assert_eq!(runtime.snapshot().slices.data.trades[0].id, "");
    let automatic = runtime.dispatch(runtime::data::DataIntent::RemoveManual("trade:1:2".into()));
    assert!(matches!(probe.finish(automatic), Outcome::Failed(_)));
}

#[test]
fn an_import_reports_before_it_is_done_even_when_nothing_was_new() {
    use runtime::data::{DataIntent, HistoryFile, ImportReport, LastImport, MergeCounts};
    struct History(Mutex<Vec<Result<ImportReport, BackendError>>>);
    impl InventoryBackend for History {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            Ok(InventoryRead::default())
        }
        fn acquire_inventory(&self, _: &CancelToken) -> Result<InventoryRead, BackendError> {
            Err(BackendError::Refused("fixture"))
        }
        fn import_history(&self, _: runtime::data::History) -> Result<ImportReport, BackendError> {
            self.0.lock().unwrap().pop().unwrap()
        }
    }
    let added = ImportReport {
        trades: MergeCounts {
            added: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let runtime = Runtime::start(Backends {
        inventory: Arc::new(History(Mutex::new(vec![
            Err(BackendError::Refused("fixture")),
            Ok(ImportReport::default()),
            Ok(added),
        ]))),
        ..fake.backends()
    })
    .unwrap();
    let mut probe = Probe::new(&runtime);
    let file = HistoryFile::parse(r#"{"trades":[],"relics":[],"balances":[]}"#).unwrap();
    let last_import = || runtime.snapshot().slices.data.last_import;
    for report in [added, ImportReport::default()] {
        let intent = runtime.dispatch(DataIntent::ImportHistory(file.clone()));
        assert_eq!(probe.finish(intent), Outcome::Done);
        assert_eq!(last_import(), Some(LastImport { intent, report }));
    }
    let kept = last_import();
    let failed = runtime.dispatch(DataIntent::ImportHistory(file.clone()));
    assert!(matches!(probe.finish(failed), Outcome::Failed(_)));
    let reload = runtime.dispatch(DataIntent::Refresh);
    assert_eq!(probe.finish(reload), Outcome::Done);
    assert_eq!(last_import(), kept, "a reload keeps the report");
    let down = runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    assert_eq!(probe.finish(down), Outcome::Done);
    assert_eq!(last_import(), None);
    let denied = runtime.dispatch(DataIntent::ImportHistory(file));
    assert!(matches!(
        probe.finish(denied),
        Outcome::Failed(IntentError::Denied(_))
    ));
}

#[test]
fn history_preview_is_cancelled_superseded_and_withdrawn_before_confirm() {
    use runtime::data::{DataIntent, History, HistoryFile, ImportReport, LastImport, MergeCounts};
    struct HistoryBackend(AtomicUsize);
    impl InventoryBackend for HistoryBackend {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            Ok(InventoryRead::default())
        }
        fn acquire_inventory(&self, _: &CancelToken) -> Result<InventoryRead, BackendError> {
            Err(BackendError::Refused("fixture"))
        }
        fn preview_history(
            &self,
            _: std::path::PathBuf,
        ) -> Result<(HistoryFile, ImportReport), BackendError> {
            Ok((
                HistoryFile::parse(r#"{"trades":[],"relics":[],"balances":[]}"#).unwrap(),
                ImportReport {
                    trades: MergeCounts {
                        added: 1,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ))
        }
        fn import_history(&self, _: History) -> Result<ImportReport, BackendError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(ImportReport::default())
        }
    }
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let backend = Arc::new(HistoryBackend(AtomicUsize::new(0)));
    let runtime = Runtime::start(Backends {
        inventory: backend.clone(),
        ..fake.backends()
    })
    .unwrap();
    let mut probe = Probe::new(&runtime);
    let first = runtime.dispatch(DataIntent::PreviewHistory("first.json".into()));
    assert_eq!(probe.finish(first), Outcome::Done);
    assert_eq!(
        runtime.snapshot().slices.data.preview.unwrap().intent,
        first
    );
    let second = runtime.dispatch(DataIntent::PreviewHistory("second.json".into()));
    assert_eq!(probe.finish(second), Outcome::Done);
    let old = runtime.dispatch(DataIntent::ConfirmHistory(first));
    assert!(matches!(probe.finish(old), Outcome::Failed(_)));
    let cancel = runtime.dispatch(DataIntent::CancelPreview(second));
    assert_eq!(probe.finish(cancel), Outcome::Done);
    assert!(runtime.snapshot().slices.data.preview.is_none());
    let cancelled = runtime.dispatch(DataIntent::ConfirmHistory(second));
    assert!(matches!(probe.finish(cancelled), Outcome::Failed(_)));
    let third = runtime.dispatch(DataIntent::PreviewHistory("third.json".into()));
    assert_eq!(probe.finish(third), Outcome::Done);
    let confirm = runtime.dispatch(DataIntent::ConfirmHistory(third));
    assert_eq!(probe.finish(confirm), Outcome::Done);
    assert_eq!(
        runtime.snapshot().slices.data.last_import,
        Some(LastImport {
            intent: confirm,
            report: ImportReport::default()
        })
    );
    assert_eq!(backend.0.load(Ordering::SeqCst), 1);
    let fourth = runtime.dispatch(DataIntent::PreviewHistory("fourth.json".into()));
    assert_eq!(probe.finish(fourth), Outcome::Done);
    let down = runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    assert_eq!(probe.finish(down), Outcome::Done);
    assert!(runtime.snapshot().slices.data.preview.is_none());
    let denied = runtime.dispatch(DataIntent::ConfirmHistory(fourth));
    assert!(matches!(
        probe.finish(denied),
        Outcome::Failed(IntentError::Denied(_))
    ));
}

#[test]
fn failed_renewal_preserves_saved_token_and_can_retry() {
    let keyring = flaky(false);
    let secrets = FallbackSecrets::new(Ok(Box::new(Shared(Arc::clone(&keyring)))));
    secrets.store(&Secret::new("old")).unwrap();
    keyring.fail.store(true, Ordering::SeqCst);
    assert!(secrets.renew(&Secret::new("new")).is_err());
    assert_eq!(secrets.backing(), SecretBacking::Keyring);
    assert_eq!(
        keyring.value.lock().unwrap().as_ref().map(Secret::expose),
        Some("old")
    );
    keyring.fail.store(false, Ordering::SeqCst);
    assert_eq!(
        secrets.load().unwrap().as_ref().map(Secret::expose),
        Some("old")
    );
    secrets.renew(&Secret::new("new")).unwrap();
    assert_eq!(
        secrets.load().unwrap().as_ref().map(Secret::expose),
        Some("new")
    );
    let restarted = FallbackSecrets::new(Ok(Box::new(Shared(Arc::clone(&keyring)))));
    assert_eq!(
        restarted.load().unwrap().as_ref().map(Secret::expose),
        Some("new")
    );
    secrets.clear().unwrap();
    assert!(secrets.load().unwrap().is_none());
}
