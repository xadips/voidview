//! Setup persistence, the transition gate and monitor generations, through the public API.
//! Nothing here touches the real config directory, a display or a game process.

#[path = "../../runtime/tests/common/setup.rs"]
pub mod setup;
#[path = "../../runtime/tests/common/wait.rs"]
pub mod wait;
use setup::setup;
use wait::{WAIT, wait_until};

use backends::setup::SetupFile;

use std::fs;
use std::sync::{Arc, mpsc};
use std::thread;

use runtime::access::{AccessBackend, AccessIntent, AccessMode, PersistedSetup, Preferences};
use runtime::fake::FakeBackend;
use runtime::{BackendError, Backends, HealthState, IntentId, Outcome, Runtime, Subscription};
use tempfile::tempdir;
#[cfg(target_os = "linux")]
use warframe_acquisition::MemoryAccess;

struct Probe {
    subscription: Subscription,
    wakes: mpsc::Receiver<()>,
    outcomes: Vec<(IntentId, Outcome)>,
}

impl Probe {
    fn new(runtime: &Runtime) -> Self {
        let (wake, wakes) = mpsc::channel();
        let subscription = runtime.subscribe(move || {
            let _ = wake.send(());
        });
        Self {
            subscription,
            wakes,
            outcomes: Vec::new(),
        }
    }

    fn pull(&mut self) {
        self.wakes.recv_timeout(WAIT).expect("no wake-up");
        let changes = self.subscription.changes();
        self.outcomes.extend(changes.outcomes.iter().cloned());
    }

    fn finish(&mut self, id: IntentId) -> Outcome {
        loop {
            let done = self
                .outcomes
                .iter()
                .find(|(i, o)| *i == id && o.is_final())
                .map(|(_, o)| o.clone());
            if let Some(outcome) = done {
                return outcome;
            }
            self.pull();
        }
    }
}

fn set_mode(runtime: &Runtime, probe: &mut Probe, mode: AccessMode) -> Outcome {
    let id = runtime.dispatch(AccessIntent::SetAccessMode(mode));
    probe.finish(id)
}

/// Returns once the core has handled everything dispatched before it.
fn barrier(runtime: &Runtime, _probe: &mut Probe) {
    runtime.flush().unwrap();
}

fn file_backends(path: &std::path::Path, fake: &Arc<FakeBackend>) -> Backends {
    Backends {
        access: Arc::new(SetupFile::new(path).with_proc_root(path.parent().unwrap())),
        ..fake.backends()
    }
}

#[test]
fn fresh_setup_is_incomplete_and_has_no_effective_access() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("setup.json");
    assert_eq!(SetupFile::new(&path).load_setup(), Ok(None));

    let fake = Arc::new(FakeBackend::new());
    let runtime = Runtime::start(file_backends(&path, &fake)).unwrap();
    let mut probe = Probe::new(&runtime);
    barrier(&runtime, &mut probe);
    let slice = runtime.snapshot().slices.setup;
    assert!(!slice.configured);
    assert_eq!(slice.mode, AccessMode::Companion);
    assert_eq!(slice.note, None);
    assert!(fake.monitor_sinks().is_empty());
    assert!(!path.exists(), "starting must not create the file");
}

#[test]
fn every_access_mode_round_trips_as_the_only_durable_setup_state() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("setup.json");
    let file = SetupFile::new(&path);

    for mode in [AccessMode::Companion, AccessMode::Overlay, AccessMode::Full] {
        file.save_setup(&setup(mode)).unwrap();
        assert_eq!(file.load_setup().unwrap(), Some(setup(mode)));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            format!(
                r#"{{"access_mode":"{}","mastery_marks":true,"riven_overlay":true,"kiosk_overlay":true,"relic_overlay":true}}"#,
                mode.as_str()
            ),
        );
    }
    file.save_setup(&PersistedSetup {
        mode: AccessMode::Full,
        preferences: Preferences {
            mastery_marks: false,
            ..Preferences::default()
        },
    })
    .unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        r#"{"access_mode":"full","mastery_marks":false,"riven_overlay":true,"kiosk_overlay":true,"relic_overlay":true}"#
    );
}

#[test]
fn mastery_marks_default_to_on() {
    let fake = Arc::new(FakeBackend::new());
    let runtime = Runtime::start(fake.backends()).unwrap();
    let mut probe = Probe::new(&runtime);
    barrier(&runtime, &mut probe);
    let slice = runtime.snapshot().slices.setup;
    assert!(!slice.configured);
    assert!(slice.preferences.mastery_marks);

    let directory = tempdir().unwrap();
    let path = directory.path().join("setup.json");
    fs::write(&path, r#"{"access_mode":"overlay"}"#).unwrap();
    let loaded = SetupFile::new(&path).load_setup().unwrap().unwrap();
    assert_eq!(loaded.mode, AccessMode::Overlay);
    assert!(loaded.preferences.mastery_marks);
}

#[test]
fn saving_preserves_unrelated_temporary_file_and_creates_the_directory() {
    let directory = tempdir().unwrap();
    let nested = directory.path().join("config").join("voidview");
    let path = nested.join("setup.json");
    let file = SetupFile::new(&path);
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("setup.json.tmp"), "stale half-written").unwrap();

    file.save_setup(&setup(AccessMode::Overlay)).unwrap();

    let names: Vec<_> = fs::read_dir(&nested)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(names.contains(&std::ffi::OsString::from("setup.json")));
    assert!(names.contains(&std::ffi::OsString::from("setup.json.tmp")));
    assert_eq!(names.len(), 2);
    let deeper = SetupFile::new(directory.path().join("a").join("b").join("setup.json"));
    deeper.save_setup(&setup(AccessMode::Full)).unwrap();
    assert_eq!(deeper.load_setup().unwrap(), Some(setup(AccessMode::Full)));
}

#[test]
fn changing_mode_replaces_an_existing_setup_file() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("setup.json");
    fs::write(&path, r#"{"access_mode":"companion"}"#).unwrap();
    assert_eq!(
        SetupFile::new(&path).load_setup().unwrap(),
        Some(setup(AccessMode::Companion))
    );

    let fake = Arc::new(FakeBackend::new());
    let runtime = Runtime::start(file_backends(&path, &fake)).unwrap();
    let mut probe = Probe::new(&runtime);
    assert_eq!(
        set_mode(&runtime, &mut probe, AccessMode::Overlay),
        Outcome::Done
    );

    assert_eq!(
        SetupFile::new(&path).load_setup().unwrap(),
        Some(setup(AccessMode::Overlay))
    );
    wait_until("the monitor", || fake.monitors_running() == 1);
}

#[test]
fn corrupt_or_unknown_setup_state_fails_closed() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("setup.json");
    let invalid = [
        "not json",
        "",
        r#"{"access_mode":"other"}"#,
        r#"{"access_mode":"FULL"}"#,
        r#"{"mastery_marks":true}"#,
        r#"{"risk_accepted":true}"#,
        r#"{"access_mode":"full","unexpected":1}"#,
    ];
    for text in invalid {
        fs::write(&path, text).unwrap();
        assert!(
            matches!(
                SetupFile::new(&path).load_setup(),
                Err(BackendError::Store(_))
            ),
            "{text:?} must not load"
        );

        let fake = Arc::new(FakeBackend::new());
        let runtime = Runtime::start(file_backends(&path, &fake)).unwrap();
        let mut probe = Probe::new(&runtime);
        barrier(&runtime, &mut probe);
        let snapshot = runtime.snapshot();
        assert!(!snapshot.slices.setup.configured, "{text:?}");
        assert_eq!(snapshot.slices.setup.mode, AccessMode::Companion);
        assert!(snapshot.slices.setup.note.is_some(), "{text:?}");
        assert_eq!(snapshot.slices.health.database.state, HealthState::Degraded);
        assert!(fake.monitor_sinks().is_empty(), "{text:?}");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            text,
            "load must not rewrite"
        );
    }
}

#[test]
fn a_corrupt_file_is_replaced_by_the_next_successful_save() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("setup.json");
    fs::write(&path, "{broken").unwrap();
    let fake = Arc::new(FakeBackend::new());
    let runtime = Runtime::start(file_backends(&path, &fake)).unwrap();
    let mut probe = Probe::new(&runtime);

    assert_eq!(
        set_mode(&runtime, &mut probe, AccessMode::Companion),
        Outcome::Done
    );

    let slice = runtime.snapshot().slices.setup;
    assert!(slice.configured);
    assert_eq!(slice.note, None);
    assert_eq!(
        SetupFile::new(&path).load_setup().unwrap(),
        Some(setup(AccessMode::Companion))
    );
}

#[cfg(target_os = "linux")]
fn health_of(runtime: &Runtime) -> Arc<runtime::HealthSlice> {
    Arc::clone(&runtime.snapshot().slices.health)
}

/// Starts in `mode` with the preflight reporting `access`, once its row has been written.
/// The production setup backend runs the preflight against the proc root it is given, so a test
/// never opens a real game's memory.
#[cfg(target_os = "linux")]
#[test]
fn the_setup_file_backend_runs_its_preflight_against_the_given_proc_root() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("setup.json");
    let root = directory.path().join("proc");
    fs::create_dir_all(&root).unwrap();

    let access = SetupFile::new(&path).with_proc_root(&root);
    assert_eq!(
        access.memory_access(),
        MemoryAccess::Pending { scope: None },
        "nothing is running under the given root"
    );

    let game = root.join("77");
    fs::create_dir_all(&game).unwrap();
    fs::write(game.join("comm"), "Warframe.x64.exe\n").unwrap();
    let mut fields = vec!["0".to_owned(); 18];
    fields.push("5".to_owned());
    fs::write(
        game.join("stat"),
        format!("77 (Warframe.x64.exe) S {}\n", fields.join(" ")),
    )
    .unwrap();
    fs::write(
        game.join("maps"),
        "140000000-140001000 r--p 00000000 08:01 1 /g/Warframe.x64.exe\n",
    )
    .unwrap();
    fs::write(game.join("mem"), "x").unwrap();
    assert_eq!(
        access.memory_access(),
        MemoryAccess::Granted { scope: None }
    );

    // And through a runtime: Full mode shows the row ready.
    access.save_setup(&setup(AccessMode::Full)).unwrap();
    let fake = Arc::new(FakeBackend::new());
    let runtime = Runtime::start(Backends {
        access: Arc::new(SetupFile::new(&path).with_proc_root(&root)),
        ..fake.backends()
    })
    .unwrap();
    wait_until("the memory row", || {
        health_of(&runtime).memory_access.state == HealthState::Ready
    });
}

#[test]
fn concurrent_setup_saves_leave_a_complete_document() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("setup.json");
    let file = SetupFile::new(&path);
    file.save_setup(&setup(AccessMode::Companion)).unwrap();
    let start = Arc::new(std::sync::Barrier::new(5));
    let writers: Vec<_> = [
        AccessMode::Companion,
        AccessMode::Overlay,
        AccessMode::Full,
        AccessMode::Overlay,
    ]
    .into_iter()
    .map(|mode| {
        let path = path.clone();
        let start = Arc::clone(&start);
        thread::spawn(move || {
            let file = SetupFile::new(path);
            start.wait();
            for _ in 0..50 {
                file.save_setup(&setup(mode)).unwrap();
                assert!(file.load_setup().unwrap().is_some());
            }
        })
    })
    .collect();
    start.wait();
    for _ in 0..200 {
        assert!(file.load_setup().unwrap().is_some());
    }
    for writer in writers {
        writer.join().unwrap();
    }
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[test]
fn setup_save_can_retry_after_a_directory_failure() {
    let directory = tempdir().unwrap();
    let parent = directory.path().join("config");
    fs::write(&parent, b"file").unwrap();
    let file = SetupFile::new(parent.join("setup.json"));
    assert!(file.save_setup(&setup(AccessMode::Full)).is_err());
    fs::remove_file(parent).unwrap();
    file.save_setup(&setup(AccessMode::Full)).unwrap();
    assert_eq!(file.load_setup().unwrap(), Some(setup(AccessMode::Full)));
}

#[test]
fn failed_setup_persist_preserves_the_existing_target_and_can_retry() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("setup.json");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("sentinel"), b"unchanged").unwrap();
    let file = SetupFile::new(&target);
    assert!(file.save_setup(&setup(AccessMode::Full)).is_err());
    assert_eq!(
        std::fs::read(target.join("sentinel")).unwrap(),
        b"unchanged"
    );
    std::fs::remove_dir_all(&target).unwrap();
    file.save_setup(&setup(AccessMode::Overlay)).unwrap();
    assert_eq!(file.load_setup().unwrap(), Some(setup(AccessMode::Overlay)));
}

#[test]
fn overlay_preferences_migrate_and_persist_independently() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("setup.json");
    fs::write(&path, r#"{"access_mode":"overlay","mastery_marks":false}"#).unwrap();
    let file = SetupFile::new(&path);
    let mut setup = file.load_setup().unwrap().unwrap();
    assert!(setup.preferences.riven_overlay);
    assert!(setup.preferences.kiosk_overlay);
    assert!(setup.preferences.relic_overlay);
    setup.preferences.riven_overlay = false;
    setup.preferences.relic_overlay = false;
    file.save_setup(&setup).unwrap();
    assert_eq!(file.load_setup().unwrap(), Some(setup));
    setup.mode = AccessMode::Full;
    file.save_setup(&setup).unwrap();
    let loaded = file.load_setup().unwrap().unwrap();
    assert!(!loaded.preferences.riven_overlay);
    assert!(loaded.preferences.kiosk_overlay);
    assert!(!loaded.preferences.relic_overlay);
}
