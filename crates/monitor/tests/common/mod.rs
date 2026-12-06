//! Fake home, procfs and clocks for monitor tests.
#![expect(
    dead_code,
    reason = "shared fixture is used by multiple integration test binaries"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use monitor::discovery::Env;
use monitor::{Config, Engine, Procfs, Time};
use runtime_api::{BackendHealth, HealthState, Observation};
use tempfile::TempDir;

/// 2026-08-22 02:01:50 UTC, the moment of the incident the rotation tests replay.
pub const NOW: u64 = 1_787_364_110;

pub const STALE_HEADER: &str = "[UTC: Fri Aug 21 15:01:50 2026]";
pub const NOW_HEADER: &str = "[UTC: Sat Aug 22 02:01:50 2026]";

pub struct World {
    pub dir: TempDir,
    pub home: PathBuf,
    pub proc_root: PathBuf,
    pub engine: Engine,
    pub mono_ms: u64,
    pub unix_secs: u64,
}

impl World {
    pub fn new() -> Self {
        Self::with(|_| {})
    }

    pub fn with(adjust: impl FnOnce(&mut Config)) -> Self {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        let proc_root = dir.path().join("proc");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&proc_root).unwrap();
        let mut config = Config::new(&home, Env::new());
        config.sync_cooldown = Duration::from_secs(15);
        adjust(&mut config);
        let engine = Engine::new(config, Arc::new(Procfs::new(&proc_root)));
        Self {
            dir,
            home,
            proc_root,
            engine,
            mono_ms: 10_000,
            unix_secs: NOW,
        }
    }

    pub fn tick(&mut self) -> Vec<Observation> {
        self.engine.tick(Time {
            mono_ms: self.mono_ms,
            unix_secs: self.unix_secs,
        })
    }

    /// Moves both clocks, then ticks.
    pub fn after(&mut self, secs: u64) -> Vec<Observation> {
        self.advance(secs);
        self.tick()
    }

    pub fn advance(&mut self, secs: u64) {
        self.mono_ms += secs * 1000;
        self.unix_secs += secs;
    }

    /// Where the game's log lives under Steam's prefix.
    pub fn steam_log(&self) -> PathBuf {
        self.home
            .join(".local/share/Steam/steamapps/compatdata/230410/pfx/drive_c/users/steamuser/AppData/Local/Warframe/EE.log")
    }

    pub fn write(&self, path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    pub fn append(&self, path: &Path, bytes: &[u8]) {
        use std::io::Write;
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(bytes).unwrap();
    }

    /// A process the way procfs shows the game under Wine: a 15-character `comm`.
    pub fn start_game(&self, pid: u32, start_ticks: u64) {
        self.fake_process(
            pid,
            "Warframe.x64.ex",
            "Z:\\steam\\Warframe.x64.exe\0-silent\0",
            'S',
            start_ticks,
        );
    }

    pub fn start_launcher(&self, pid: u32) {
        self.fake_process(pid, "Launcher.exe", "Z:\\steam\\Launcher.exe\0", 'S', 7);
    }

    pub fn fake_process(&self, pid: u32, comm: &str, cmdline: &str, state: char, start_ticks: u64) {
        let dir = self.proc_root.join(pid.to_string());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
        fs::write(dir.join("cmdline"), cmdline).unwrap();
        // pid (comm) state ppid pgrp session tty tpgid flags minflt cminflt majflt cmajflt utime
        // stime cutime cstime priority nice threads itrealvalue starttime ...
        fs::write(
            dir.join("stat"),
            format!("{pid} ({comm}) {state} 1 1 1 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 {start_ticks} 0 0\n"),
        )
        .unwrap();
    }

    pub fn stop_process(&self, pid: u32) {
        fs::remove_dir_all(self.proc_root.join(pid.to_string())).unwrap();
    }
}

/// An EE.log shaped like the game writes them: one clock line, then uptime-prefixed lines.
pub fn ee_log(session_utc: &str, lines: &[(f64, &str)]) -> Vec<u8> {
    let mut bytes =
        format!("0.028 Sys [Diag]: Current time: {session_utc} {session_utc}\n").into_bytes();
    for (uptime, line) in lines {
        bytes.extend_from_slice(format!("{uptime:.3} Sys [Info]: {line}\n").as_bytes());
    }
    bytes
}

pub fn health(observations: &[Observation]) -> Option<BackendHealth> {
    observations
        .iter()
        .rev()
        .find_map(|observation| match observation {
            Observation::LogMonitor(health) => Some(health.clone()),
            _ => None,
        })
}

pub fn health_state(observations: &[Observation]) -> Option<HealthState> {
    health(observations).map(|health| health.state)
}

pub fn game_process(observations: &[Observation]) -> Vec<bool> {
    observations
        .iter()
        .filter_map(|observation| match observation {
            Observation::GameProcess { running } => Some(*running),
            _ => None,
        })
        .collect()
}

pub fn syncs(observations: &[Observation]) -> usize {
    observations
        .iter()
        .filter(|observation| matches!(observation, Observation::InventorySynced))
        .count()
}

/// Sets a file's modification time to `secs_after_now` seconds after [`NOW`] (negative: before).
pub fn set_mtime(path: &Path, secs_from_now: i64) {
    let when =
        std::time::UNIX_EPOCH + Duration::from_secs(NOW.checked_add_signed(secs_from_now).unwrap());
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(when)
        .unwrap();
}

impl World {
    /// A second prefix whose log wins discovery once it exists (plain Wine, `~/.wine`).
    pub fn wine_log(&self) -> PathBuf {
        self.home
            .join(".wine/drive_c/users/someone/AppData/Local/Warframe/EE.log")
    }
}
