//! What a [`crate::LogMonitor`] is built from, and the clock it reads.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::discovery::Env;
use crate::engine::Time;

/// Where and how often the monitor looks.
#[derive(Clone, Debug)]
pub struct Config {
    /// The home directory `EE.log` is looked for under.
    pub home: PathBuf,
    pub env: Env,
    /// How often the `EE.log` tail is polled. The game flushes the file lazily (about 7.5 s
    /// measured), so a shorter interval buys nothing; real-time lines are a different source.
    pub poll_interval: Duration,
    /// How often the process table is read.
    pub process_interval: Duration,
    /// How often the log is looked for again while one is followed.
    pub resolve_interval: Duration,
    /// Inventory-sync reports closer together than this are sent as one.
    pub sync_cooldown: Duration,
    /// How long a running game may lack an `EE.log` before the monitor reports it missing.
    pub log_grace: Duration,
}

impl Config {
    pub fn new(home: impl Into<PathBuf>, env: Env) -> Self {
        Self {
            home: home.into(),
            env,
            poll_interval: Duration::from_millis(250),
            process_interval: Duration::from_secs(1),
            resolve_interval: Duration::from_secs(5),
            sync_cooldown: Duration::from_secs(15),
            log_grace: Duration::from_secs(30),
        }
    }

    /// This user's home and environment.
    pub fn system() -> Self {
        Self::new(
            std::env::home_dir().unwrap_or_default(),
            Env::from_process(),
        )
    }
}

/// Both clocks a tick reads.
pub trait Clock: Send + Sync {
    fn now(&self) -> Time;
}

#[derive(Debug)]
pub struct SystemClock {
    started: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Time {
        Time {
            mono_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            unix_secs: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_secs()),
        }
    }
}
