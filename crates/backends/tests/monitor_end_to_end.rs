//! The monitor under a real runtime: a fake home with an `EE.log`, a fake procfs root and a
//! fake inventory, in Full mode. No live session, no real `/proc`, no running game.

#[path = "../../runtime/tests/common/wait.rs"]
mod wait;

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use monitor::discovery::Env;
use monitor::{Config, LogMonitor, Procfs};
use runtime::access::{AccessIntent, AccessMode, PersistedSetup, Preferences};
use runtime::collection::{InventoryBackend, InventoryRead};
use runtime::fake::FakeBackend;
use runtime::{
    BackendError, Backends, CancelToken, HealthState, Intent, IntentId, Outcome, Runtime,
    Subscription,
};
use tempfile::TempDir;
use wait::{WAIT, wait_until};

/// The fake inventory, counting every read the core starts.
struct Counting {
    fake: Arc<FakeBackend>,
    reads: AtomicUsize,
}

impl InventoryBackend for Counting {
    fn load_saved(&self) -> Result<InventoryRead, BackendError> {
        self.fake.load_saved()
    }

    fn acquire_inventory(&self, cancel: &CancelToken) -> Result<InventoryRead, BackendError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.fake.acquire_inventory(cancel)
    }
}

struct Machine {
    _dir: TempDir,
    proc_root: PathBuf,
    log: PathBuf,
    fake: Arc<FakeBackend>,
    counting: Arc<Counting>,
    runtime: Runtime,
    subscription: Subscription,
}

fn fake_game(proc_root: &std::path::Path, pid: u32) {
    let dir = proc_root.join(pid.to_string());
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("comm"), "Warframe.x64.ex\n").unwrap();
    fs::write(dir.join("cmdline"), "Z:\\steam\\Warframe.x64.exe\0").unwrap();
    fs::write(
        dir.join("stat"),
        format!("{pid} (Warframe.x64.ex) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 4242 0 0\n"),
    )
    .unwrap();
}

impl Machine {
    /// A runtime in `mode` whose monitor watches a fake home with the game already running.
    fn start(mode: AccessMode) -> Self {
        Self::start_holding(mode, false)
    }

    /// As [`Self::start`], with inventory reads held open from the first.
    fn start_holding(mode: AccessMode, hold: bool) -> Self {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        let proc_root = dir.path().join("proc");
        fs::create_dir_all(&proc_root).unwrap();
        let log = home.join(".local/share/Steam/steamapps/compatdata/230410/pfx/drive_c/users/steamuser/AppData/Local/Warframe/EE.log");
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&log, "0.001 Sys [Info]: boot\n").unwrap();
        fake_game(&proc_root, 7);

        let mut config = Config::new(&home, Env::new());
        config.poll_interval = Duration::from_millis(10);
        config.process_interval = Duration::from_millis(10);
        config.resolve_interval = Duration::from_millis(50);
        config.sync_cooldown = Duration::from_millis(150);
        let monitor = LogMonitor::new(config).with_probe(Procfs::new(&proc_root));

        let fake = Arc::new(FakeBackend::new().with_setup(PersistedSetup {
            mode,
            preferences: Preferences::default(),
        }));
        fake.hold_inventory(hold);
        let counting = Arc::new(Counting {
            fake: Arc::clone(&fake),
            reads: AtomicUsize::new(0),
        });
        let backends = Backends {
            inventory: Arc::clone(&counting) as _,
            monitor: Arc::new(monitor),
            ..fake.backends()
        };
        let runtime = Runtime::start(backends).expect("core thread");
        let subscription = runtime.subscribe(|| {});
        Self {
            _dir: dir,
            proc_root,
            log,
            fake,
            counting,
            runtime,
            subscription,
        }
    }

    fn reads(&self) -> usize {
        self.counting.reads.load(Ordering::SeqCst)
    }

    fn append(&self, line: &str) {
        fs::OpenOptions::new()
            .append(true)
            .open(&self.log)
            .unwrap()
            .write_all(line.as_bytes())
            .unwrap();
    }

    fn health(&self) -> Arc<runtime::HealthSlice> {
        self.runtime.snapshot().slices.health
    }

    fn finish(&mut self, id: IntentId) -> Outcome {
        let deadline = Instant::now() + WAIT;
        loop {
            let changes = self.subscription.changes();
            if let Some((_, outcome)) = changes
                .outcomes
                .iter()
                .find(|(i, o)| *i == id && o.is_final())
            {
                return outcome.clone();
            }
            assert!(Instant::now() < deadline, "no outcome");
            thread::sleep(Duration::from_millis(2));
        }
    }
}

#[test]
fn a_logged_inventory_sync_reads_the_inventory_once_in_full_mode() {
    let machine = Machine::start(AccessMode::Full);

    wait_until("the game to be seen", || machine.health().game_running);
    wait_until("the log to be followed", || {
        machine.health().log_monitor.state == HealthState::Ready
    });
    wait_until("the read for the attach", || machine.reads() == 1);

    // Past the cooldown, so only the logged line decides.
    thread::sleep(Duration::from_millis(300));
    assert_eq!(machine.reads(), 1, "nothing is logged, nothing is read");
    machine.append("2.000 Sys [Info]: Hub.lua: Inventory sync done\n");
    wait_until("the read for the sync", || machine.reads() == 2);

    thread::sleep(Duration::from_millis(400));
    assert_eq!(machine.reads(), 2, "one line, one read");
}

#[test]
fn a_burst_of_sync_lines_is_one_read() {
    let machine = Machine::start(AccessMode::Full);
    wait_until("the read for the attach", || machine.reads() == 1);
    thread::sleep(Duration::from_millis(300));

    machine.append(
        "2.000 Sys [Info]: Hub.lua: Inventory sync done\n\
         2.100 Sys [Info]: Hub.lua: Inventory sync done\n\
         2.200 Sys [Info]: Hub.lua: Inventory sync done\n",
    );
    wait_until("the read for the burst", || machine.reads() == 2);
    thread::sleep(Duration::from_millis(400));
    assert_eq!(machine.reads(), 2);
}

#[test]
fn outside_full_mode_the_log_reads_nothing_but_presence_and_health_still_flow() {
    let machine = Machine::start(AccessMode::Overlay);
    wait_until("the game to be seen", || machine.health().game_running);
    wait_until("the log to be followed", || {
        machine.health().log_monitor.state == HealthState::Ready
    });
    machine.append("2.000 Sys [Info]: Hub.lua: Inventory sync done\n");
    thread::sleep(Duration::from_millis(500));
    assert_eq!(machine.reads(), 0);
    assert_eq!(
        machine.health().game_reader.state,
        HealthState::Off,
        "the log monitor never touches the memory row"
    );
}

#[test]
fn companion_mode_starts_no_monitor_at_all() {
    let machine = Machine::start(AccessMode::Companion);
    thread::sleep(Duration::from_millis(300));
    assert!(!machine.health().game_running);
    assert_eq!(machine.health().log_monitor.state, HealthState::Off);
    assert_eq!(machine.reads(), 0);
}

/// The monitor only
/// reports; the core runs the read on its own worker. With a read held open, the game exiting is
/// still seen.
#[test]
fn a_running_inventory_read_never_blocks_the_monitor() {
    let machine = Machine::start_holding(AccessMode::Full, true);
    wait_until("a held read", || machine.fake.inventory_running() == 1);

    fs::remove_dir_all(machine.proc_root.join("7")).unwrap();
    wait_until("the exit to be seen while the read is held", || {
        !machine.health().game_running
    });
    assert_eq!(
        machine.fake.inventory_running(),
        1,
        "the read is still running"
    );
    machine.fake.hold_inventory(false);
}

#[test]
fn the_monitor_is_gone_within_300_ms_of_a_downgrade() {
    let mut machine = Machine::start(AccessMode::Full);
    wait_until("the monitor to run", || machine.health().game_running);
    thread::sleep(Duration::from_millis(100));

    let started = Instant::now();
    let id = machine
        .runtime
        .dispatch(Intent::Access(AccessIntent::SetAccessMode(
            AccessMode::Companion,
        )));
    assert!(matches!(machine.finish(id), Outcome::Done));
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(300),
        "the downgrade joined the monitor in {elapsed:?}"
    );
    assert!(!machine.health().game_running);
    assert_eq!(machine.health().log_monitor.state, HealthState::Off);

    machine.append("3.000 Sys [Info]: Hub.lua: Inventory sync done\n");
    thread::sleep(Duration::from_millis(400));
    assert!(machine.reads() <= 1, "a retired monitor reads nothing");
}
