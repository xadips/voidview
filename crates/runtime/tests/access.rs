//! Setup persistence, the transition gate and monitor generations, through the public API.
//! Nothing here touches the real config directory, a display or a game process.

use crate::probe::Probe;
use crate::setup::setup;
use crate::wait::wait_until;

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use runtime::access::{
    AccessIntent, AccessMode, AccessPolicy, MonitorBackend, MonitorGeneration, ObservationSink,
};
use runtime::collection::CollectionIntent;
use runtime::fake::FakeBackend;
use runtime::{
    BackendError, Backends, CancelToken, HealthSlice, HealthState, IntentError, MemoryFixKind,
    Observation, Outcome, Runtime, SliceId,
};
use warframe_acquisition::MemoryAccess;

/// Starts a runtime in `mode` and waits for the monitor that mode implies.
fn started(mode: AccessMode) -> (Arc<FakeBackend>, Runtime, Probe) {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(mode)));
    let runtime = Runtime::start(fake.backends()).expect("core thread");
    let probe = Probe::new(&runtime);
    if mode.policy().observe_process_presence {
        wait_until("the first monitor", || fake.monitor_sinks().len() == 1);
    }
    (fake, runtime, probe)
}

fn set_mode(runtime: &Runtime, probe: &mut Probe, mode: AccessMode) -> Outcome {
    let id = runtime.dispatch(AccessIntent::SetAccessMode(mode));
    probe.finish(id)
}

/// Returns once the core has handled everything dispatched before it.
fn barrier(runtime: &Runtime, _probe: &mut Probe) {
    runtime.flush().unwrap();
}

fn game_running(runtime: &Runtime) -> bool {
    runtime.snapshot().slices.health.game_running
}

#[test]
fn each_access_mode_has_the_exact_game_observation_boundary() {
    let cases = [
        (
            AccessMode::Companion,
            (false, false, false, false, false, false),
        ),
        (AccessMode::Overlay, (true, true, true, true, false, false)),
        (AccessMode::Full, (true, true, true, true, true, true)),
    ];

    for (mode, expected) in cases {
        let policy: AccessPolicy = mode.policy();
        assert_eq!(
            (
                policy.observe_process_presence,
                policy.observe_ee_log,
                policy.capture_screen,
                policy.show_overlays,
                policy.read_process_memory,
                policy.acquire_inventory,
            ),
            expected,
            "wrong access boundary for {mode:?}",
        );
    }
}

fn spawn_generation_worker(
    generation: MonitorGeneration,
    started: mpsc::Sender<u64>,
    retired: mpsc::Sender<u64>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let _ = started.send(generation.id());
        while generation.is_current() {
            thread::park_timeout(Duration::from_millis(10));
        }
        let _ = retired.send(generation.id());
    })
}

#[test]
fn monitor_generation_stops_synchronously_and_restarts_once_retired() {
    let current = Arc::new(AtomicU64::new(0));
    let (started_tx, started_rx) = mpsc::channel();
    let (retired_tx, retired_rx) = mpsc::channel();

    let first = MonitorGeneration::new(1, Arc::clone(&current));
    let first_handle =
        spawn_generation_worker(first.clone(), started_tx.clone(), retired_tx.clone());
    assert_eq!(started_rx.recv_timeout(Duration::from_secs(30)).unwrap(), 1);

    first.request_stop();
    first_handle.join().unwrap();
    assert_eq!(retired_rx.recv_timeout(Duration::from_secs(30)).unwrap(), 1);

    let second = MonitorGeneration::new(2, current);
    let second_handle = spawn_generation_worker(second.clone(), started_tx, retired_tx);
    assert_eq!(started_rx.recv_timeout(Duration::from_secs(30)).unwrap(), 2);
    second.request_stop();
    second_handle.join().unwrap();
}

#[test]
fn stale_generation_rejects_late_publication() {
    let current = Arc::new(AtomicU64::new(0));
    let old = MonitorGeneration::new(7, Arc::clone(&current));
    let next = MonitorGeneration::new(8, current);
    let mut publications = Vec::new();

    assert!(!old.publish(|| publications.push("old")));
    assert!(next.publish(|| publications.push("next")));
    assert_eq!(publications, ["next"]);
}

#[test]
fn retired_generation_rejects_post_work_publication() {
    let current = Arc::new(AtomicU64::new(0));
    let generation = MonitorGeneration::new(11, current);
    let (work_started_tx, work_started_rx) = mpsc::channel();
    let (finish_work_tx, finish_work_rx) = mpsc::channel();
    let (publication_tx, publication_rx) = mpsc::channel();
    let worker_generation = generation.clone();

    let worker = thread::spawn(move || {
        work_started_tx.send(()).unwrap();
        finish_work_rx.recv().unwrap();
        worker_generation.publish(|| publication_tx.send(()).unwrap());
    });
    work_started_rx
        .recv_timeout(Duration::from_secs(30))
        .unwrap();
    generation.request_stop();
    finish_work_tx.send(()).unwrap();
    worker.join().unwrap();

    assert!(publication_rx.try_recv().is_err());
}

#[test]
fn a_downgrade_to_companion_joins_the_monitor_before_done() {
    let (fake, runtime, mut probe) = started(AccessMode::Overlay);
    let sink = fake.monitor_sinks().remove(0);
    assert!(sink.send(Observation::GameProcess { running: true }));
    wait_until("game_running", || game_running(&runtime));
    assert_eq!(fake.monitors_running(), 1);

    assert_eq!(
        set_mode(&runtime, &mut probe, AccessMode::Companion),
        Outcome::Done
    );

    assert_eq!(fake.monitors_running(), 0, "Done before the monitor exited");
    assert_eq!(
        fake.monitor_sinks().len(),
        1,
        "Companion must not restart it"
    );
    let snapshot = runtime.snapshot();
    assert!(!snapshot.slices.health.game_running);
    for row in [
        &snapshot.slices.health.log_monitor,
        &snapshot.slices.health.capture,
        &snapshot.slices.health.game_reader,
    ] {
        assert_eq!(row.state, HealthState::Off);
    }
    assert_eq!(fake.saved_setup(), Some(setup(AccessMode::Companion)));
}

#[test]
fn a_late_observation_from_the_old_generation_is_dropped() {
    let (fake, runtime, mut probe) = started(AccessMode::Full);
    let old = fake.monitor_sinks().remove(0);
    assert!(old.send(Observation::GameProcess { running: true }));
    wait_until("game_running", || game_running(&runtime));

    assert_eq!(
        set_mode(&runtime, &mut probe, AccessMode::Overlay),
        Outcome::Done
    );

    assert!(
        !game_running(&runtime),
        "a restart forgets what the old monitor saw"
    );
    assert!(!old.send(Observation::GameProcess { running: true }));
    barrier(&runtime, &mut probe);
    assert!(!game_running(&runtime));

    wait_until("the second monitor", || fake.monitor_sinks().len() == 2);
    let new = fake.monitor_sinks().remove(1);
    assert_ne!(new.generation(), old.generation());
    assert!(new.send(Observation::GameProcess { running: true }));
    wait_until("game_running", || game_running(&runtime));
    assert!(!old.send(Observation::GameProcess { running: false }));
    barrier(&runtime, &mut probe);
    assert!(game_running(&runtime));
}

#[test]
fn overlay_to_full_to_overlay_uses_three_generations_and_never_two_monitors() {
    let (fake, runtime, mut probe) = started(AccessMode::Overlay);
    for mode in [AccessMode::Full, AccessMode::Overlay] {
        assert_eq!(set_mode(&runtime, &mut probe, mode), Outcome::Done);
        assert!(fake.monitors_running() <= 1);
    }
    wait_until("the third monitor", || fake.monitor_sinks().len() == 3);

    let ids: Vec<u64> = fake
        .monitor_sinks()
        .iter()
        .map(|s| s.generation())
        .collect();
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 3, "{ids:?}");
    assert_eq!(fake.most_monitors_running(), 1);
    assert_eq!(fake.monitors_running(), 1);
    let sinks = fake.monitor_sinks();
    assert!(!sinks[0].send(Observation::GameProcess { running: true }));
    assert!(!sinks[1].send(Observation::GameProcess { running: true }));
    assert!(sinks[2].send(Observation::GameProcess { running: true }));
}

#[test]
fn an_upgrade_from_companion_starts_the_monitor() {
    let fake = Arc::new(FakeBackend::new());
    let runtime = Runtime::start(fake.backends()).unwrap();
    let mut probe = Probe::new(&runtime);
    assert_eq!(
        set_mode(&runtime, &mut probe, AccessMode::Overlay),
        Outcome::Done
    );
    wait_until("the monitor", || fake.monitors_running() == 1);
    let snapshot = runtime.snapshot();
    assert_eq!(snapshot.slices.health.log_monitor.state, HealthState::Idle);
    assert_eq!(snapshot.slices.health.capture.state, HealthState::Idle);
    assert_eq!(snapshot.slices.health.rewards.state, HealthState::Idle);
    assert_eq!(snapshot.slices.health.kiosk.state, HealthState::Idle);
    assert_eq!(snapshot.slices.health.game_reader.state, HealthState::Off);
}

#[test]
fn a_request_for_the_mode_already_in_force_restarts_nothing() {
    let (fake, runtime, mut probe) = started(AccessMode::Overlay);
    let sink = fake.monitor_sinks().remove(0);
    let epoch = runtime.snapshot().epoch(SliceId::Health);

    assert_eq!(
        set_mode(&runtime, &mut probe, AccessMode::Overlay),
        Outcome::Done
    );

    assert_eq!(fake.monitor_sinks().len(), 1);
    assert!(sink.send(Observation::GameProcess { running: true }));
    wait_until("game_running", || game_running(&runtime));
    assert!(runtime.snapshot().epoch(SliceId::Health) > epoch);
}

#[test]
fn a_downgrade_whose_save_fails_stays_at_the_lower_mode_with_a_note() {
    let (fake, runtime, mut probe) = started(AccessMode::Full);
    fake.fail_saves(true);

    let outcome = set_mode(&runtime, &mut probe, AccessMode::Overlay);

    assert!(
        matches!(
            outcome,
            Outcome::Failed(IntentError::Backend(BackendError::Store(_)))
        ),
        "{outcome:?}"
    );
    let slice = runtime.snapshot().slices.setup;
    assert_eq!(slice.mode, AccessMode::Overlay);
    assert!(
        slice
            .note
            .as_deref()
            .is_some_and(|n| n.contains("not saved"))
    );
    assert_eq!(fake.saved_setup(), Some(setup(AccessMode::Full)));
    let refresh = runtime.dispatch(CollectionIntent::RefreshInventory);
    assert!(matches!(
        probe.finish(refresh),
        Outcome::Failed(IntentError::Denied(_))
    ));
    wait_until("the restarted monitor", || fake.monitor_sinks().len() == 2);
    assert_eq!(fake.monitors_running(), 1);

    // Asking again for the mode in force retries the save instead of reporting Done.
    let retry = set_mode(&runtime, &mut probe, AccessMode::Overlay);
    assert!(matches!(retry, Outcome::Failed(_)), "{retry:?}");
    fake.fail_saves(false);
    assert_eq!(
        set_mode(&runtime, &mut probe, AccessMode::Overlay),
        Outcome::Done
    );
    assert_eq!(runtime.snapshot().slices.setup.note, None);
    assert_eq!(fake.saved_setup(), Some(setup(AccessMode::Overlay)));
    assert_eq!(
        fake.monitor_sinks().len(),
        2,
        "a retried save restarts nothing"
    );
}

#[test]
fn a_downgrade_to_companion_whose_save_fails_still_stops_everything() {
    let (fake, runtime, mut probe) = started(AccessMode::Full);
    fake.fail_saves(true);

    let outcome = set_mode(&runtime, &mut probe, AccessMode::Companion);

    assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
    assert_eq!(runtime.snapshot().slices.setup.mode, AccessMode::Companion);
    assert_eq!(fake.monitors_running(), 0);
    assert_eq!(fake.monitor_sinks().len(), 1);
}

#[test]
fn an_upgrade_whose_save_fails_stays_put() {
    let (fake, runtime, mut probe) = started(AccessMode::Overlay);
    let sink = fake.monitor_sinks().remove(0);
    fake.fail_saves(true);

    let outcome = set_mode(&runtime, &mut probe, AccessMode::Full);

    assert!(
        matches!(
            outcome,
            Outcome::Failed(IntentError::Backend(BackendError::Store(_)))
        ),
        "{outcome:?}"
    );
    let slice = runtime.snapshot().slices.setup;
    assert_eq!(slice.mode, AccessMode::Overlay);
    assert_eq!(slice.note, None);
    assert_eq!(fake.saved_setup(), Some(setup(AccessMode::Overlay)));
    assert_eq!(fake.monitor_sinks().len(), 1, "nothing restarted");
    assert!(sink.send(Observation::GameProcess { running: true }));
    let refresh = runtime.dispatch(CollectionIntent::RefreshInventory);
    assert!(matches!(
        probe.finish(refresh),
        Outcome::Failed(IntentError::Denied(_))
    ));
}

/// A monitor that returns at once, or panics, without being asked to.
struct Quitter {
    panic: bool,
}

impl MonitorBackend for Quitter {
    fn run(&self, _sink: ObservationSink, _cancel: &CancelToken) {
        assert!(!self.panic, "scripted monitor crash");
    }
}

#[test]
fn a_monitor_that_stops_by_itself_is_reported_not_restarted() {
    for panic in [false, true] {
        let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Overlay)));
        let backends = Backends {
            monitor: Arc::new(Quitter { panic }),
            ..fake.backends()
        };
        let runtime = Runtime::start(backends).unwrap();
        let mut probe = Probe::new(&runtime);
        wait_until("the failure row", || {
            runtime.snapshot().slices.health.log_monitor.state == HealthState::Failed
        });
        assert!(!game_running(&runtime));

        // A later transition still works and joins nothing stale.
        assert_eq!(
            set_mode(&runtime, &mut probe, AccessMode::Companion),
            Outcome::Done
        );
    }
}

fn health_of(runtime: &Runtime) -> Arc<HealthSlice> {
    Arc::clone(&runtime.snapshot().slices.health)
}

/// Starts in `mode` with the preflight reporting `access`, once its row has been written.
fn started_with_memory(
    mode: AccessMode,
    access: MemoryAccess,
) -> (Arc<FakeBackend>, Runtime, Probe) {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(mode)));
    fake.set_memory_access(access);
    let runtime = Runtime::start(fake.backends()).expect("core thread");
    let probe = Probe::new(&runtime);
    // The startup publish writes a message on every row it owns, whatever the state.
    wait_until("the memory row", || {
        !health_of(&runtime).memory_access.message.is_empty()
    });
    if mode.policy().observe_process_presence {
        // The monitor starts after the first publish; a test that sends through its sink needs it.
        wait_until("the first monitor", || fake.monitor_sinks().len() == 1);
    }
    (fake, runtime, probe)
}

fn fix_kinds(runtime: &Runtime) -> Vec<MemoryFixKind> {
    health_of(runtime)
        .memory_fix
        .as_ref()
        .map(|fix| fix.options.iter().map(|option| option.kind).collect())
        .unwrap_or_default()
}

fn denied(scope: Option<u8>) -> MemoryAccess {
    MemoryAccess::Denied { scope }
}

#[test]
fn full_mode_reports_ready_memory_access_when_the_open_works() {
    for access in [
        MemoryAccess::Unrestricted,
        MemoryAccess::Granted { scope: Some(1) },
        MemoryAccess::Granted { scope: Some(0) },
        MemoryAccess::Granted { scope: None },
    ] {
        let (_fake, runtime, _probe) = started_with_memory(AccessMode::Full, access);

        let health = health_of(&runtime);
        assert_eq!(health.memory_access.state, HealthState::Ready, "{access:?}");
        assert_eq!(health.memory_fix, None, "{access:?}");
    }
}

#[test]
fn a_game_that_is_not_running_is_pending_not_failed() {
    for scope in [Some(0), Some(1), Some(3), None] {
        let (_fake, runtime, _probe) =
            started_with_memory(AccessMode::Full, MemoryAccess::Pending { scope });

        let health = health_of(&runtime);
        assert_eq!(health.memory_access.state, HealthState::Idle, "{scope:?}");
        assert!(
            health.memory_access.message.contains("when Warframe runs"),
            "{}",
            health.memory_access.message
        );
        assert_eq!(health.memory_fix, None, "{scope:?}");
    }
}

#[test]
fn an_undetermined_state_is_degraded_without_a_fix() {
    let (_fake, runtime, _probe) =
        started_with_memory(AccessMode::Full, MemoryAccess::Unknown { scope: Some(1) });

    let health = health_of(&runtime);
    assert_eq!(health.memory_access.state, HealthState::Degraded);
    assert_eq!(health.memory_fix, None);
}

#[test]
fn a_refused_open_fails_with_exactly_the_steam_and_drop_in_fixes() {
    let (_fake, runtime, _probe) = started_with_memory(AccessMode::Full, denied(Some(1)));

    let health = health_of(&runtime);
    assert_eq!(health.memory_access.state, HealthState::Failed);
    assert_eq!(
        health.memory_access.message,
        "The kernel refused access to Warframe's memory (kernel.yama.ptrace_scope=1)"
    );
    let fix = health.memory_fix.as_ref().expect("fix text");
    assert_eq!(fix.scope, Some(1));
    assert_eq!(
        fix_kinds(&runtime),
        [
            MemoryFixKind::LaunchThroughSteam,
            MemoryFixKind::SysctlDropIn
        ]
    );
    assert!(fix.options[0].summary.contains("Steam"));
    assert!(fix.options[0].summary.contains("container"));
    assert!(fix.options[0].commands.is_empty());
    assert_eq!(
        fix.options[1].commands,
        [
            "echo 'kernel.yama.ptrace_scope = 0' | sudo tee /etc/sysctl.d/99-voidview-ptrace.conf",
            "sudo sysctl --system"
        ]
    );
    assert!(fix.trade_off.contains("every other process you own"));
    // The reader row belongs to the collection worker, not to the preflight.
    assert_eq!(health.game_reader.state, HealthState::Idle);
}

#[test]
fn fix_texts_never_suggest_wrappers_root_or_capabilities() {
    for scope in [Some(0), Some(1), Some(2), Some(3), None] {
        let (_fake, runtime, _probe) = started_with_memory(AccessMode::Full, denied(scope));
        let fix = health_of(&runtime).memory_fix.clone().unwrap();
        for option in &fix.options {
            let text = format!("{} {}", option.summary, option.commands.join(" ")).to_lowercase();
            for banned in [
                "voidview-launch",
                "setuid",
                "setcap",
                "capabilit",
                "run voidview as root",
                "sudo voidview",
            ] {
                assert!(!text.contains(banned), "{scope:?}: {banned} in {text}");
            }
        }
    }
}

#[test]
fn an_unreadable_scope_still_offers_both_fixes() {
    let (_fake, runtime, _probe) = started_with_memory(AccessMode::Full, denied(None));

    let health = health_of(&runtime);
    assert_eq!(health.memory_access.state, HealthState::Failed);
    assert_eq!(
        health.memory_access.message,
        "The kernel refused access to Warframe's memory"
    );
    assert_eq!(health.memory_fix.as_ref().unwrap().scope, None);
    assert_eq!(fix_kinds(&runtime).len(), 2);
}

#[test]
fn scope_two_offers_both_and_scope_three_only_the_drop_in_with_a_reboot() {
    let (_fake, runtime, _probe) = started_with_memory(AccessMode::Full, denied(Some(2)));
    assert_eq!(
        fix_kinds(&runtime),
        [
            MemoryFixKind::LaunchThroughSteam,
            MemoryFixKind::SysctlDropIn
        ]
    );

    let (_fake, runtime, _probe) = started_with_memory(AccessMode::Full, denied(Some(3)));
    assert_eq!(fix_kinds(&runtime), [MemoryFixKind::SysctlDropIn]);
    let fix = health_of(&runtime).memory_fix.clone().unwrap();
    assert!(fix.options[0].summary.contains("reboot"));
}

#[test]
fn modes_without_memory_leave_the_row_off_whatever_the_kernel_says() {
    for mode in [AccessMode::Companion, AccessMode::Overlay] {
        let (_fake, runtime, _probe) = started_with_memory(mode, denied(Some(1)));

        let health = health_of(&runtime);
        assert_eq!(health.memory_access.state, HealthState::Off, "{mode:?}");
        assert_eq!(health.memory_fix, None, "{mode:?}");
    }
}

#[test]
fn preflight_only_runs_after_full_mode_is_effective() {
    let fake = Arc::new(FakeBackend::new());
    let runtime = Runtime::start(fake.backends()).unwrap();
    runtime.flush().unwrap();
    assert_eq!(fake.memory_access_calls(), 0, "unconfigured startup");
    drop(runtime);

    let (fake, runtime, mut probe) = started(AccessMode::Full);
    barrier(&runtime, &mut probe);
    assert_eq!(fake.memory_access_calls(), 1, "Full startup");
    let recheck = runtime.dispatch(AccessIntent::RecheckMemoryAccess);
    assert_eq!(probe.finish(recheck), Outcome::Done);
    assert_eq!(fake.memory_access_calls(), 2, "Full recheck");
    drop(runtime);

    for mode in [AccessMode::Companion, AccessMode::Overlay] {
        let (fake, runtime, mut probe) = started(mode);
        barrier(&runtime, &mut probe);
        assert_eq!(fake.memory_access_calls(), 0, "{mode:?} startup");

        let recheck = runtime.dispatch(AccessIntent::RecheckMemoryAccess);
        assert_eq!(probe.finish(recheck), Outcome::Done);
        assert_eq!(fake.memory_access_calls(), 0, "{mode:?} recheck");

        fake.fail_saves(true);
        assert!(matches!(
            set_mode(&runtime, &mut probe, AccessMode::Full),
            Outcome::Failed(_)
        ));
        assert_eq!(fake.memory_access_calls(), 0, "{mode:?} failed upgrade");

        fake.fail_saves(false);
        assert_eq!(
            set_mode(&runtime, &mut probe, AccessMode::Full),
            Outcome::Done
        );
        assert_eq!(fake.memory_access_calls(), 1, "{mode:?} successful upgrade");
        assert_eq!(set_mode(&runtime, &mut probe, mode), Outcome::Done);
        let recheck = runtime.dispatch(AccessIntent::RecheckMemoryAccess);
        assert_eq!(probe.finish(recheck), Outcome::Done);
        assert_eq!(
            fake.memory_access_calls(),
            1,
            "{mode:?} downgrade and recheck"
        );
    }
}

#[test]
fn raising_the_mode_runs_the_preflight_again() {
    let (fake, runtime, mut probe) = started_with_memory(AccessMode::Overlay, denied(Some(1)));
    fake.set_memory_access(MemoryAccess::Granted { scope: Some(0) });
    // Nothing re-reads the preflight between mode changes.
    barrier(&runtime, &mut probe);
    assert_eq!(health_of(&runtime).memory_access.state, HealthState::Off);

    assert_eq!(
        set_mode(&runtime, &mut probe, AccessMode::Full),
        Outcome::Done
    );

    let health = health_of(&runtime);
    assert_eq!(health.memory_access.state, HealthState::Ready);
    assert_eq!(health.memory_fix, None);
}

#[test]
fn lowering_the_mode_turns_the_row_off_and_drops_the_fix() {
    let (_fake, runtime, mut probe) = started_with_memory(AccessMode::Full, denied(Some(1)));
    assert!(health_of(&runtime).memory_fix.is_some());

    assert_eq!(
        set_mode(&runtime, &mut probe, AccessMode::Overlay),
        Outcome::Done
    );

    let health = health_of(&runtime);
    assert_eq!(health.memory_access.state, HealthState::Off);
    assert_eq!(health.memory_fix, None);
}

#[test]
fn rechecking_picks_up_a_changed_kernel_setting() {
    let (fake, runtime, mut probe) = started_with_memory(AccessMode::Full, denied(Some(1)));
    assert_eq!(health_of(&runtime).memory_access.state, HealthState::Failed);

    fake.set_memory_access(MemoryAccess::Granted { scope: Some(0) });
    let id = runtime.dispatch(AccessIntent::RecheckMemoryAccess);

    assert_eq!(probe.finish(id), Outcome::Done);
    let health = health_of(&runtime);
    assert_eq!(health.memory_access.state, HealthState::Ready);
    assert_eq!(health.memory_fix, None);

    fake.set_memory_access(denied(Some(2)));
    let id = runtime.dispatch(AccessIntent::RecheckMemoryAccess);
    assert_eq!(probe.finish(id), Outcome::Done);
    assert_eq!(health_of(&runtime).memory_access.state, HealthState::Failed);
}

#[test]
fn rechecking_without_memory_access_stays_off() {
    let (fake, runtime, mut probe) = started_with_memory(AccessMode::Overlay, denied(Some(1)));
    fake.set_memory_access(MemoryAccess::Unrestricted);

    let id = runtime.dispatch(AccessIntent::RecheckMemoryAccess);

    assert_eq!(probe.finish(id), Outcome::Done);
    assert_eq!(health_of(&runtime).memory_access.state, HealthState::Off);
}

#[test]
fn a_game_appearing_turns_pending_into_ready_or_failed_and_leaving_returns_to_pending() {
    for (found, expected, fix) in [
        (
            MemoryAccess::Granted { scope: Some(1) },
            HealthState::Ready,
            false,
        ),
        (denied(Some(1)), HealthState::Failed, true),
        (
            MemoryAccess::Unknown { scope: Some(1) },
            HealthState::Degraded,
            false,
        ),
    ] {
        let (fake, runtime, mut probe) =
            started_with_memory(AccessMode::Full, MemoryAccess::Pending { scope: Some(1) });
        let sink = fake.monitor_sinks().remove(0);
        assert_eq!(health_of(&runtime).memory_access.state, HealthState::Idle);

        // The preflight runs when the observation arrives, not before.
        fake.set_memory_access(found);
        barrier(&runtime, &mut probe);
        assert_eq!(health_of(&runtime).memory_access.state, HealthState::Idle);
        assert!(sink.send(Observation::GameProcess { running: true }));
        wait_until("the preflight after the game appeared", || {
            health_of(&runtime).memory_access.state == expected
        });
        assert_eq!(health_of(&runtime).memory_fix.is_some(), fix, "{found:?}");
        if fix {
            assert_eq!(fix_kinds(&runtime).len(), 2);
        }

        assert!(sink.send(Observation::GameProcess { running: false }));
        wait_until("pending after the game left", || {
            health_of(&runtime).memory_access.state == HealthState::Idle
        });
        let health = health_of(&runtime);
        assert_eq!(health.memory_fix, None);
        assert!(health.memory_access.message.contains("when Warframe runs"));
    }
}

#[test]
fn a_game_appearing_does_not_touch_the_row_without_memory_access() {
    let (fake, runtime, mut probe) = started_with_memory(AccessMode::Overlay, denied(Some(1)));
    fake.set_memory_access(MemoryAccess::Granted { scope: Some(1) });
    let sink = fake.monitor_sinks().remove(0);

    assert!(sink.send(Observation::GameProcess { running: true }));
    wait_until("game_running", || game_running(&runtime));
    barrier(&runtime, &mut probe);

    let health = health_of(&runtime);
    assert_eq!(health.memory_access.state, HealthState::Off);
    assert_eq!(health.memory_fix, None);
}

#[test]
fn a_game_leaving_keeps_an_unrestricted_row_ready() {
    let (fake, runtime, _probe) = started_with_memory(AccessMode::Full, MemoryAccess::Unrestricted);
    let sink = fake.monitor_sinks().remove(0);

    assert!(sink.send(Observation::GameProcess { running: true }));
    wait_until("game_running", || game_running(&runtime));
    assert!(sink.send(Observation::GameProcess { running: false }));
    wait_until("game stopped", || !game_running(&runtime));

    assert_eq!(health_of(&runtime).memory_access.state, HealthState::Ready);
}

#[test]
fn a_game_appearing_with_denied_memory_access_does_not_promote_game_reader_to_ready() {
    let (fake, runtime, mut probe) =
        started_with_memory(AccessMode::Full, MemoryAccess::Pending { scope: Some(1) });
    let sink = fake.monitor_sinks().remove(0);

    fake.set_memory_access(denied(Some(1)));
    assert!(sink.send(Observation::GameProcess { running: true }));
    wait_until("memory_access failed after game appeared", || {
        health_of(&runtime).memory_access.state == HealthState::Failed
    });
    barrier(&runtime, &mut probe);

    let health = health_of(&runtime);
    assert!(health.game_running);
    assert_eq!(health.memory_access.state, HealthState::Failed);
    assert_ne!(health.game_reader.state, HealthState::Ready);
    assert_eq!(health.game_reader.state, HealthState::Idle);
}

#[test]
fn overlay_preferences_serialize_bursts_and_failed_save_keeps_confirmed_values() {
    let (fake, runtime, mut probe) = started(AccessMode::Overlay);
    let ids = [
        runtime.dispatch(AccessIntent::SetRivenOverlay(false)),
        runtime.dispatch(AccessIntent::SetKioskOverlay(false)),
        runtime.dispatch(AccessIntent::SetRelicOverlay(false)),
        runtime.dispatch(AccessIntent::SetKioskOverlay(true)),
    ];
    for id in ids {
        assert_eq!(probe.finish(id), Outcome::Done);
    }
    let preferences = runtime.snapshot().slices.setup.preferences;
    assert!(!preferences.riven_overlay);
    assert!(preferences.kiosk_overlay);
    assert!(!preferences.relic_overlay);
    fake.fail_saves(true);
    let failed = runtime.dispatch(AccessIntent::SetRivenOverlay(true));
    assert!(matches!(probe.finish(failed), Outcome::Failed(_)));
    assert_eq!(runtime.snapshot().slices.setup.preferences, preferences);
    fake.fail_saves(false);
    let retry = runtime.dispatch(AccessIntent::SetRivenOverlay(true));
    assert_eq!(probe.finish(retry), Outcome::Done);
    assert!(runtime.snapshot().slices.setup.preferences.riven_overlay);
    assert_eq!(
        set_mode(&runtime, &mut probe, AccessMode::Companion),
        Outcome::Done
    );
    let saved = runtime.snapshot().slices.setup.preferences;
    assert!(saved.riven_overlay);
    assert!(saved.kiosk_overlay);
    assert!(!saved.relic_overlay);
}

#[test]
fn whisper_cues_require_opt_in_live_monitor_and_fresh_observations() {
    let (fake, runtime, mut probe) = started(AccessMode::Overlay);
    let sink = fake.monitor_sinks().remove(0);
    let cue = || Observation::WhisperTab {
        at: Default::default(),
    };
    assert!(sink.send(cue()));
    runtime.flush().unwrap();
    assert_eq!(runtime.snapshot().slices.whisper.sequence, 0);

    let id = runtime.dispatch(AccessIntent::SetWhisperNotifications(true));
    assert_eq!(probe.finish(id), Outcome::Done);
    assert!(
        fake.saved_setup()
            .unwrap()
            .preferences
            .whisper_notifications
    );
    assert!(sink.send(Observation::WhisperTab {
        at: runtime_api::LogStamp {
            stale_ms: 1_000,
            ..Default::default()
        },
    }));
    runtime.flush().unwrap();
    assert_eq!(runtime.snapshot().slices.whisper.sequence, 0);
    assert!(sink.send(cue()));
    runtime.flush().unwrap();
    assert_eq!(runtime.snapshot().slices.whisper.sequence, 1);
    assert!(sink.send(Observation::WhisperTab {
        at: runtime_api::LogStamp {
            stale_ms: 60_001,
            ..Default::default()
        },
    }));
    runtime.flush().unwrap();
    assert_eq!(runtime.snapshot().slices.whisper.sequence, 1);
    let id = runtime.dispatch(AccessIntent::SetWhisperNotifications(false));
    assert_eq!(probe.finish(id), Outcome::Done);
    assert!(sink.send(cue()));
    runtime.flush().unwrap();
    assert_eq!(runtime.snapshot().slices.whisper.sequence, 1);

    assert_eq!(
        set_mode(&runtime, &mut probe, AccessMode::Companion),
        Outcome::Done
    );
    assert!(!sink.send(cue()));
    runtime.flush().unwrap();
    assert_eq!(runtime.snapshot().slices.whisper.sequence, 1);
}

#[test]
fn trade_sale_cues_are_fresh_scoped_and_do_not_include_partners() {
    struct CountMarket(Arc<std::sync::atomic::AtomicUsize>);
    impl warframe_market::MarketTransport for CountMarket {
        fn send(
            &self,
            _: warframe_market::MarketRequest,
        ) -> Result<warframe_market::MarketResponse, warframe_market::MarketError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(warframe_market::MarketError::Unreachable)
        }
    }
    let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_market_transport(CountMarket(requests.clone())),
    );
    let runtime = Runtime::start(fake.backends()).unwrap();
    let mut probe = Probe::new(&runtime);
    wait_until("monitor", || !fake.monitor_sinks().is_empty());
    let sink = fake.monitor_sinks().pop().unwrap();
    let now = 1 + std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let event = |at, uptime_ms, offered: Vec<(&str, u32)>, received: Vec<(&str, u32)>| {
        Observation::TradeCompleted(runtime_api::CompletedTrade {
            at,
            uptime_ms,
            partner: "private-partner".into(),
            offered: offered.into_iter().map(|(n, q)| (n.into(), q)).collect(),
            received: received.into_iter().map(|(n, q)| (n.into(), q)).collect(),
        })
    };
    assert!(sink.send(event(
        now.saturating_sub(100),
        1,
        vec![("Cinta String Blueprint", 1)],
        vec![("PLATINUM", 45)]
    )));
    assert!(sink.send(event(
        now,
        2,
        vec![("PLATINUM", 45)],
        vec![("Cinta String Blueprint", 1)]
    )));
    assert!(sink.send(event(
        now,
        3,
        vec![("Cinta String Blueprint", 1), ("Goopolla (S)", 1)],
        vec![("PLATINUM", 45)]
    )));
    assert!(sink.send(event(
        now,
        3,
        vec![("Cinta String Blueprint", 1)],
        vec![("PLATINUM", 45)]
    )));
    assert!(sink.send(event(
        now,
        5,
        vec![("Cinta String Blueprint", 1)],
        vec![("PLATINUM", 45), ("Fixture Prime Barrel", 1)]
    )));
    assert!(sink.send(event(
        now,
        6,
        vec![("Cinta String Blueprint", 1)],
        vec![("PLATINUM", 45), ("Goopolla (S)", 1)]
    )));
    barrier(&runtime, &mut probe);
    let snapshot = runtime.snapshot();
    let cues = &snapshot.slices.trade_sales.events;
    assert_eq!(cues.len(), 2);
    assert_eq!(cues[0].at, now);
    assert!(cues[0].known_order_ids.is_none());
    assert_eq!(cues[0].platinum, 45);
    assert_eq!(cues[0].offered.len(), 2);
    assert!(!format!("{:?}", snapshot.slices.trade_sales).contains("private-partner"));
    let id = runtime.dispatch(AccessIntent::SetTradeSalePrompts(false));
    assert_eq!(probe.finish(id), Outcome::Done);
    assert!(runtime.snapshot().slices.trade_sales.events.is_empty());
    assert!(sink.send(event(
        now,
        4,
        vec![("Cinta String Blueprint", 1)],
        vec![("PLATINUM", 45)]
    )));
    barrier(&runtime, &mut probe);
    assert!(runtime.snapshot().slices.trade_sales.events.is_empty());
    let id = runtime.dispatch(AccessIntent::SetTradeSalePrompts(true));
    assert_eq!(probe.finish(id), Outcome::Done);
    for uptime in [3, 4] {
        assert!(sink.send(event(
            now,
            uptime,
            vec![("Cinta String Blueprint", 1)],
            vec![("PLATINUM", 45)]
        )));
    }
    barrier(&runtime, &mut probe);
    assert!(runtime.snapshot().slices.trade_sales.events.is_empty());
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}
