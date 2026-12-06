//! Background download of a known artwork set into the disk cache. The archive only ever
//! submits background-priority work through a shared [`Loader`], keeps its own window of
//! requests small, and stands aside whenever a foreground request exists or the server asks
//! for slower traffic.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::{Error, Loader, MAX_BACKGROUND_NETWORK, Ticket};

/// Attempts per URL for transient failures (network errors, 5xx) before skipping it this run.
const MAX_ATTEMPTS: u8 = 5;
/// Consecutive successes that end the escalation of the backoff delay.
const RECOVERY_STREAK: u32 = 4;
/// Existence checks between stop-flag polls while scanning the disk cache.
const SCAN_STRIDE: usize = 256;

#[derive(Clone, Debug)]
pub struct ArchiveConfig {
    /// Poll interval of the archive thread.
    pub tick: Duration,
    /// Background requests kept in flight; never above the loader's background limit.
    pub window: usize,
    /// First delay after a throttled or failed request; doubles per consecutive failure.
    pub base_backoff: Duration,
    /// Longest pause, also applied to `Retry-After`.
    pub max_backoff: Duration,
}

impl Default for ArchiveConfig {
    fn default() -> Self {
        Self {
            tick: Duration::from_millis(100),
            window: MAX_BACKGROUND_NETWORK,
            base_backoff: Duration::from_secs(5),
            max_backoff: Duration::from_secs(15 * 60),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchiveStatus {
    /// Checking the disk cache for records that already exist.
    Scanning,
    Downloading,
    /// Every URL is cached or was reported unavailable.
    Complete,
    /// Waiting because a foreground request is queued or in flight.
    PausedForeground,
    /// Backing off after HTTP 429 or 503.
    PausedRateLimited,
    /// Backing off after network or server errors.
    PausedNetwork,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ArchiveProgress {
    pub total: usize,
    /// URLs with a record on disk, found there or downloaded by this archive.
    pub cached: usize,
    /// URLs that cannot be fetched this run: 404 and other permanent failures.
    pub unavailable: usize,
    pub status: ArchiveStatus,
}

/// Dropping the archive stops it; images already written stay cached.
pub struct Archive {
    progress: Arc<Mutex<ArchiveProgress>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Archive {
    /// Start downloading every URL the cache lacks. Duplicates and invalid URLs are dropped.
    pub fn start(loader: &Loader, urls: impl IntoIterator<Item = String>) -> Self {
        Self::start_with(loader, urls, ArchiveConfig::default())
    }

    pub fn start_with(
        loader: &Loader,
        urls: impl IntoIterator<Item = String>,
        config: ArchiveConfig,
    ) -> Self {
        let mut seen = HashSet::new();
        let urls: VecDeque<String> = urls
            .into_iter()
            .filter(|url| crate::validate_url(url).is_ok() && seen.insert(url.clone()))
            .collect();
        let progress = Arc::new(Mutex::new(ArchiveProgress {
            total: urls.len(),
            cached: 0,
            unavailable: 0,
            status: ArchiveStatus::Scanning,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let mut worker = Worker {
            loader: loader.clone(),
            progress: Arc::clone(&progress),
            stop: Arc::clone(&stop),
            config,
            pending: urls,
            inflight: Vec::new(),
            attempts: HashMap::new(),
            failures: 0,
            streak: 0,
            resume_at: None,
        };
        let thread = thread::Builder::new()
            .name("thumbnail-archive".into())
            .spawn(move || worker.run())
            .ok();
        if thread.is_none()
            && let Ok(mut progress) = progress.lock()
        {
            progress.status = ArchiveStatus::PausedNetwork;
        }
        Self {
            progress,
            stop,
            thread,
        }
    }

    pub fn progress(&self) -> ArchiveProgress {
        *self.progress.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for Archive {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

enum Verdict {
    Done,
    Permanent,
    Throttled,
    Transient,
    Retry,
}

fn classify(result: Result<(), Error>) -> Verdict {
    match result {
        Ok(()) => Verdict::Done,
        Err(Error::HttpStatus(429 | 503)) => Verdict::Throttled,
        Err(Error::HttpStatus(500..=599) | Error::Network) => Verdict::Transient,
        Err(Error::HttpStatus(_) | Error::InvalidUrl | Error::TooLarge | Error::InvalidImage) => {
            Verdict::Permanent
        }
        Err(Error::Busy | Error::Stopped) => Verdict::Retry,
    }
}

struct Worker {
    loader: Loader,
    progress: Arc<Mutex<ArchiveProgress>>,
    stop: Arc<AtomicBool>,
    config: ArchiveConfig,
    pending: VecDeque<String>,
    inflight: Vec<(String, Ticket)>,
    attempts: HashMap<String, u8>,
    failures: u32,
    /// Successes since the last throttled or failed request.
    streak: u32,
    resume_at: Option<(Instant, ArchiveStatus)>,
}

impl Worker {
    fn update(&self, change: impl FnOnce(&mut ArchiveProgress)) {
        if let Ok(mut progress) = self.progress.lock() {
            change(&mut progress);
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn run(&mut self) {
        if !self.scan() {
            return;
        }
        while !self.stopped() {
            self.collect();
            if self.pending.is_empty() && self.inflight.is_empty() {
                self.update(|p| p.status = ArchiveStatus::Complete);
                return;
            }
            if !self.submit() {
                return;
            }
            thread::park_timeout(self.config.tick);
        }
    }

    /// Drop everything already on disk from the work list without decoding it.
    fn scan(&mut self) -> bool {
        let mut remaining = VecDeque::new();
        let mut cached = 0;
        for (index, url) in std::mem::take(&mut self.pending).into_iter().enumerate() {
            if index % SCAN_STRIDE == 0 && self.stopped() {
                return false;
            }
            if self.loader.is_cached(&url) {
                cached += 1;
            } else {
                remaining.push_back(url);
            }
        }
        self.pending = remaining;
        self.update(|p| {
            p.cached += cached;
            p.status = ArchiveStatus::Downloading;
        });
        true
    }

    fn collect(&mut self) {
        let mut finished = Vec::new();
        let mut index = 0;
        while index < self.inflight.len() {
            match self.inflight[index].1.try_result() {
                Some(result) => {
                    let (url, _) = self.inflight.swap_remove(index);
                    finished.push((url, result.map(|_| ())));
                }
                None => index += 1,
            }
        }
        let mut successes = 0;
        let mut backoff = None;
        for (url, result) in finished {
            match classify(result) {
                Verdict::Done => {
                    successes += 1;
                    self.update(|p| p.cached += 1);
                }
                Verdict::Permanent => self.update(|p| p.unavailable += 1),
                Verdict::Retry => self.pending.push_front(url),
                Verdict::Throttled => {
                    self.pending.push_front(url);
                    backoff = Some(ArchiveStatus::PausedRateLimited);
                }
                Verdict::Transient => {
                    let attempts = self.attempts.entry(url.clone()).or_default();
                    *attempts += 1;
                    if *attempts >= MAX_ATTEMPTS {
                        self.update(|p| p.unavailable += 1);
                    } else {
                        self.pending.push_front(url);
                    }
                    backoff.get_or_insert(ArchiveStatus::PausedNetwork);
                }
            }
        }
        if let Some(status) = backoff {
            self.streak = 0;
            self.failures = self.failures.saturating_add(1);
            let doubled = self
                .config
                .base_backoff
                .saturating_mul(1u32 << (self.failures - 1).min(20));
            let delay = self
                .loader
                .take_retry_after()
                .unwrap_or(doubled)
                .min(self.config.max_backoff);
            self.resume_at = Some((Instant::now() + delay, status));
        } else {
            // One lucky request between two throttled ones must not undo the escalation.
            self.streak += successes;
            if self.streak >= RECOVERY_STREAK {
                self.failures = 0;
            }
        }
    }

    /// Returns false when the loader has shut down.
    fn submit(&mut self) -> bool {
        if let Some((until, status)) = self.resume_at {
            if Instant::now() < until {
                self.update(|p| p.status = status);
                return true;
            }
            self.resume_at = None;
        }
        if self.loader.foreground_busy() {
            self.update(|p| p.status = ArchiveStatus::PausedForeground);
            return true;
        }
        self.update(|p| p.status = ArchiveStatus::Downloading);
        let window = self.config.window.clamp(1, MAX_BACKGROUND_NETWORK);
        while self.inflight.len() < window {
            let Some(url) = self.pending.pop_front() else {
                break;
            };
            // Foreground requests may have fetched it since the scan.
            if self.loader.is_cached(&url) {
                self.update(|p| p.cached += 1);
                continue;
            }
            match self.loader.prefetch(&url) {
                Ok(ticket) => self.inflight.push((url, ticket)),
                Err(Error::Busy) => {
                    self.pending.push_front(url);
                    break;
                }
                Err(Error::Stopped) => return false,
                Err(_) => self.update(|p| p.unavailable += 1),
            }
        }
        true
    }
}

#[cfg(test)]
#[path = "archive_tests.rs"]
mod tests;
