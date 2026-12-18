use crate::GameProcess;
#[cfg(windows)]
use crate::{Engine, Time};
use std::sync::mpsc::TryRecvError;

pub(super) trait Reader {
    fn receive(&self) -> Result<String, TryRecvError>;
}

#[cfg(windows)]
impl Reader for dbwin::Listener {
    fn receive(&self) -> Result<String, TryRecvError> {
        self.try_recv()
    }
}

type Factory = fn(GameProcess) -> std::io::Result<Box<dyn Reader>>;

#[cfg(windows)]
pub(super) fn system_factory(process: GameProcess) -> std::io::Result<Box<dyn Reader>> {
    dbwin::Listener::start(
        process.pid,
        process.started,
        crate::engine::engine_reward::relevant_reward,
    )
    .map(|listener| Box::new(listener) as Box<dyn Reader>)
}

pub(super) struct Source {
    enabled: bool,
    process: Option<GameProcess>,
    listener: Option<Box<dyn Reader>>,
    retry_at: u64,
    confirmed: bool,
    factory: Factory,
}

impl Source {
    pub(super) fn new(enabled: bool, factory: Factory) -> Self {
        Self {
            enabled,
            process: None,
            listener: None,
            retry_at: 0,
            confirmed: false,
            factory,
        }
    }

    fn collect(&mut self, process: Option<GameProcess>, now: u64) -> Vec<String> {
        let process = self.enabled.then_some(process).flatten();
        if process != self.process {
            self.listener = None;
            self.process = process;
            self.retry_at = 0;
            self.confirmed = false;
        }
        let Some(process) = process else {
            return Vec::new();
        };
        if self.listener.is_none() && now >= self.retry_at {
            self.retry_at = now.saturating_add(5_000);
            self.listener = (self.factory)(process).ok();
        }
        let mut lines = Vec::new();
        if let Some(listener) = &self.listener {
            for _ in 0..512 {
                match listener.receive() {
                    Ok(line) => {
                        self.confirmed = true;
                        lines.push(line);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.listener = None;
                        self.confirmed = false;
                        self.retry_at = now.saturating_add(5_000);
                        break;
                    }
                }
            }
        }
        lines
    }

    #[cfg(windows)]
    pub(super) fn poll(&mut self, engine: &mut Engine, now: Time) -> Vec<runtime_api::Observation> {
        let lines = self.collect(engine.game_process(), now.mono_ms);
        engine.set_dbwin_status(self.listener.is_some(), self.confirmed);
        lines
            .iter()
            .flat_map(|line| engine.reward_debug_line(line, now))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    static EVENTS: Mutex<VecDeque<Result<String, TryRecvError>>> = Mutex::new(VecDeque::new());

    struct FakeReader;
    impl Reader for FakeReader {
        fn receive(&self) -> Result<String, TryRecvError> {
            EVENTS
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Err(TryRecvError::Empty))
        }
    }
    impl Drop for FakeReader {
        fn drop(&mut self) {
            DROPS.fetch_add(1, Ordering::SeqCst);
        }
    }
    fn factory(_: GameProcess) -> std::io::Result<Box<dyn Reader>> {
        if ATTEMPTS.fetch_add(1, Ordering::SeqCst) == 0 {
            Err(std::io::Error::other("occupied"))
        } else {
            Ok(Box::new(FakeReader))
        }
    }

    #[test]
    fn dbwin_lifecycle_retries_and_joins_on_replacement_or_cancel() {
        ATTEMPTS.store(0, Ordering::SeqCst);
        DROPS.store(0, Ordering::SeqCst);
        EVENTS.lock().unwrap().clear();
        let process = Some(GameProcess { pid: 1, started: 7 });
        let mut source = Source::new(true, factory);
        assert!(source.collect(process, 0).is_empty());
        assert!(source.collect(process, 4999).is_empty());
        assert_eq!(ATTEMPTS.load(Ordering::SeqCst), 1);
        assert!(source.collect(process, 5000).is_empty());
        assert!(source.listener.is_some());
        assert!(!source.confirmed);
        EVENTS.lock().unwrap().push_back(Ok("reward".into()));
        assert_eq!(source.collect(process, 5001), ["reward"]);
        assert!(source.confirmed);
        EVENTS
            .lock()
            .unwrap()
            .push_back(Err(TryRecvError::Disconnected));
        assert!(source.collect(process, 5002).is_empty());
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        assert!(source.collect(process, 10001).is_empty());
        assert_eq!(ATTEMPTS.load(Ordering::SeqCst), 2);
        source.collect(process, 10002);
        let replaced = Some(GameProcess { pid: 1, started: 8 });
        source.collect(replaced, 10003);
        assert_eq!(DROPS.load(Ordering::SeqCst), 2);
        source.collect(None, 10004);
        assert_eq!(DROPS.load(Ordering::SeqCst), 3);
    }
}
