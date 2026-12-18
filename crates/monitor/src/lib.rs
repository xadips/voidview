//! Observe process presence and `EE.log` without opening game memory, environment or maps. The
//! monitor polls logs every 250 ms and processes every second, emits process, reward and kiosk
//! observations, and throttles inventory-sync reports to one per 15 seconds. The runtime core does
//! inventory work.

mod config;
pub mod discovery;
#[cfg(feature = "test-support")]
pub mod engine;
#[cfg(not(feature = "test-support"))]
mod engine;
mod engine_trade;
#[cfg(feature = "test-support")]
pub mod kiosk_log;
#[cfg(not(feature = "test-support"))]
mod kiosk_log;
#[cfg(feature = "test-support")]
pub mod lines;
#[cfg(not(feature = "test-support"))]
mod lines;
mod picker_log;
mod picker_spend;
#[cfg(feature = "test-support")]
pub mod process;
#[cfg(not(feature = "test-support"))]
mod process;
#[cfg(feature = "test-support")]
pub mod proton;
#[cfg(not(feature = "test-support"))]
mod proton;
#[cfg(feature = "test-support")]
pub mod reward_log;
#[cfg(not(feature = "test-support"))]
mod reward_log;
mod riven_chat;
#[cfg(feature = "test-support")]
pub mod tail;
#[cfg(not(feature = "test-support"))]
mod tail;

use std::sync::Arc;
use std::time::Instant;

use runtime_api::{CancelToken, MonitorBackend, ObservationSink};

pub use config::{Clock, Config, SystemClock};
pub use engine::Time;
pub use process::{Detection, GameProcess, ProcessProbe, Procfs, system_probe};

#[cfg(feature = "test-support")]
pub use engine::Engine;
#[cfg(not(feature = "test-support"))]
use engine::Engine;

/// Follows the game's process and `EE.log`, reporting through an [`ObservationSink`].
pub struct LogMonitor {
    config: Config,
    probe: Arc<dyn ProcessProbe>,
    clock: Arc<dyn Clock>,
    #[cfg(windows)]
    use_system_probe: bool,
}

impl LogMonitor {
    /// A monitor for this machine: the real process table, home directory and clocks.
    pub fn system() -> Self {
        Self::new(Config::system())
    }

    pub fn new(config: Config) -> Self {
        Self {
            config,
            probe: Arc::from(system_probe()),
            clock: Arc::new(SystemClock::new()),
            #[cfg(windows)]
            use_system_probe: true,
        }
    }

    /// Looks for the game with `probe` instead of the real process table.
    #[must_use]
    pub fn with_probe(mut self, probe: impl ProcessProbe + 'static) -> Self {
        self.probe = Arc::new(probe);
        #[cfg(windows)]
        {
            self.use_system_probe = false;
        }
        self
    }

    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }
}

impl MonitorBackend for LogMonitor {
    fn run(&self, sink: ObservationSink, cancel: &CancelToken) {
        self.run_with_private_history(sink, cancel, false);
    }

    fn run_with_private_history(&self, sink: ObservationSink, cancel: &CancelToken, enabled: bool) {
        let mut engine = Engine::new(self.config.clone(), Arc::clone(&self.probe));
        engine.set_private_history(enabled);
        #[cfg(windows)]
        let mut debug =
            debug_source::Source::new(self.use_system_probe, debug_source::system_factory);
        while !cancel.is_cancelled() {
            for mut observation in engine.tick(self.clock.now()) {
                match &mut observation {
                    runtime_api::Observation::RewardScreen { at, .. }
                    | runtime_api::Observation::RivenCycle { at }
                    | runtime_api::Observation::RivenChatPreview { at, .. }
                    | runtime_api::Observation::WhisperTab { at } => {
                        at.observed_at = Some(Instant::now())
                    }
                    _ => {}
                }
                if !sink.send(observation) {
                    return;
                }
            }
            #[cfg(windows)]
            for mut observation in debug.poll(&mut engine, self.clock.now()) {
                if let runtime_api::Observation::RewardScreen { at, .. } = &mut observation {
                    at.observed_at = Some(Instant::now());
                }
                if !sink.send(observation) {
                    return;
                }
            }
            cancel.sleep(self.config.poll_interval);
        }
    }
}

#[cfg(any(windows, test))]
mod debug_source;
