//! The live worldstate source: DE's `worldState.php` over HTTPS.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use atomicwrites::{AtomicFile, OverwriteBehavior};
use runtime::worldstate::{
    CachedWorldstate, PendingWorldstate, Timing, WorldstateAttempt, WorldstateBackend,
};
use serde::{Deserialize, Serialize};
use warframe_worldstate::{Client, FetchError, MAX_BODY_BYTES, Worldstate};

#[derive(Serialize, Deserialize)]
struct Generation {
    fetched_at_ms: i64,
    attempt_ms: i64,
    attempt_order: u64,
    payload: serde_json::Value,
}

#[derive(Serialize, Deserialize)]
struct Failure {
    attempt_ms: i64,
    attempt_order: u64,
}

pub struct LiveWorldstate {
    client: Result<Client, FetchError>,
    timing: Timing,
    cache: Option<PathBuf>,
}

impl LiveWorldstate {
    /// Against `https://api.warframe.com/cdn/worldState.php`. A client that cannot be built
    /// (TLS roots) is reported by every fetch instead of failing construction.
    pub fn new() -> Self {
        Self::with_client(Client::live())
    }

    /// Reads only the saved public generation, without constructing a network client.
    pub fn offline(directory: impl Into<PathBuf>) -> Self {
        Self::with_client(Err(FetchError::Unavailable)).with_cache(directory)
    }

    /// The real transport against another URL (a loopback server in tests).
    pub fn at(url: &str) -> Self {
        Self::with_client(Client::live_at(url))
    }

    fn with_client(client: Result<Client, FetchError>) -> Self {
        Self {
            client,
            timing: Timing::default(),
            cache: None,
        }
    }

    pub fn with_timing(mut self, timing: Timing) -> Self {
        self.timing = timing;
        self
    }

    /// Saves validated public data under this directory for a later start.
    pub fn with_cache(mut self, directory: impl Into<PathBuf>) -> Self {
        self.cache = Some(directory.into());
        self
    }

    fn save(&self, body: &[u8], attempt: WorldstateAttempt, fetched_at_ms: i64) {
        let Some(directory) = &self.cache else { return };
        let Ok(payload) = serde_json::from_slice(body) else {
            return;
        };
        let Ok(bytes) = serde_json::to_vec(&Generation {
            fetched_at_ms,
            attempt_ms: attempt.started_ms,
            attempt_order: attempt.order,
            payload,
        }) else {
            return;
        };
        if bytes.len() > MAX_BODY_BYTES + 1024 {
            return;
        }
        let Some(_lock) = cache_lock(directory) else {
            return;
        };
        if generation_order(directory).is_some_and(|previous| previous >= attempt.order) {
            return;
        }
        let _ = AtomicFile::new(
            directory.join("generation.json"),
            OverwriteBehavior::AllowOverwrite,
        )
        .write(|file| file.write_all(&bytes).and_then(|()| file.sync_all()));
    }

    fn save_failure(&self, attempt: WorldstateAttempt) {
        let Some(directory) = &self.cache else { return };
        let failure = Failure {
            attempt_ms: attempt.started_ms,
            attempt_order: attempt.order,
        };
        let Ok(bytes) = serde_json::to_vec(&failure) else {
            return;
        };
        let Some(_lock) = cache_lock(directory) else {
            return;
        };
        if read_failure(directory).is_some_and(|previous| previous.order >= attempt.order) {
            return;
        }
        let _ = AtomicFile::new(
            directory.join("failure.json"),
            OverwriteBehavior::AllowOverwrite,
        )
        .write(|file| file.write_all(&bytes).and_then(|()| file.sync_all()));
    }
}

/// A stable cross-process lock protects comparison and atomic replacement of either cache file.
/// Never stall a runtime shutdown indefinitely if another process stops while holding it.
pub(crate) fn cache_lock(directory: &Path) -> Option<File> {
    std::fs::create_dir_all(directory).ok()?;
    let path = directory.join("write.lock");
    if std::fs::symlink_metadata(&path).is_ok_and(|meta| !meta.is_file()) {
        return None;
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        match file.try_lock() {
            Ok(()) => return Some(file),
            Err(std::fs::TryLockError::Error(_)) => return None,
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(std::fs::TryLockError::WouldBlock) => return None,
        }
    }
}

#[derive(Deserialize)]
struct GenerationOrder {
    attempt_order: u64,
}

fn generation_order(directory: &Path) -> Option<u64> {
    let file = crate::regular_file::open(&directory.join("generation.json"))?;
    if file.metadata().ok()?.len() > (MAX_BODY_BYTES + 1024) as u64 {
        return None;
    }
    serde_json::from_reader::<_, GenerationOrder>(file.take((MAX_BODY_BYTES + 1024) as u64))
        .ok()
        .map(|generation| generation.attempt_order)
}

fn read_generation(directory: &Path) -> Option<(Worldstate, i64, WorldstateAttempt)> {
    let file = crate::regular_file::open(&directory.join("generation.json"))?;
    if file.metadata().ok()?.len() > (MAX_BODY_BYTES + 1024) as u64 {
        return None;
    }
    let generation: Generation =
        serde_json::from_reader(file.take((MAX_BODY_BYTES + 1024) as u64)).ok()?;
    if generation.fetched_at_ms < 0 {
        return None;
    }
    let body = serde_json::to_vec(&generation.payload).ok()?;
    if body.len() > MAX_BODY_BYTES {
        return None;
    }
    Some((
        warframe_worldstate::parse(&body).ok()?,
        generation.fetched_at_ms,
        WorldstateAttempt {
            started_ms: generation.attempt_ms,
            order: generation.attempt_order,
        },
    ))
}

fn read_failure(directory: &Path) -> Option<WorldstateAttempt> {
    let file = crate::regular_file::open(&directory.join("failure.json"))?;
    if file.metadata().ok()?.len() > 1024 {
        return None;
    }
    let failure: Failure = serde_json::from_reader(file.take(1024)).ok()?;
    Some(WorldstateAttempt {
        started_ms: failure.attempt_ms,
        order: failure.attempt_order,
    })
}

fn read_cached(directory: &Path) -> Option<CachedWorldstate> {
    let generation = read_generation(directory);
    let failure = read_failure(directory);
    if generation.is_none() && failure.is_none() {
        return None;
    }
    let success_attempt = generation.as_ref().map(|(_, _, attempt)| *attempt);
    let latest_failure =
        failure.filter(|failed| success_attempt.is_none_or(|ok| failed.order > ok.order));
    let (state, fetched_at_ms) =
        generation.map_or((None, None), |(state, at, _)| (Some(state), Some(at)));
    Some(CachedWorldstate {
        state,
        fetched_at_ms,
        last_attempt_ms: latest_failure
            .or(success_attempt)
            .map(|attempt| attempt.started_ms),
        failed: latest_failure.is_some(),
    })
}

impl Default for LiveWorldstate {
    fn default() -> Self {
        Self::new()
    }
}

impl WorldstateBackend for LiveWorldstate {
    fn fetch(&self) -> Result<Worldstate, FetchError> {
        let attempt = WorldstateAttempt::new(self.now_ms());
        match self.fetch_pending() {
            Ok(pending) => {
                self.commit_success(&pending, attempt, self.now_ms());
                Ok(pending.state)
            }
            Err(error) => {
                self.commit_failure(attempt);
                Err(error)
            }
        }
    }

    fn fetch_pending(&self) -> Result<PendingWorldstate, FetchError> {
        match &self.client {
            Ok(client) => client
                .fetch_with_body()
                .map(|(state, body)| PendingWorldstate {
                    state,
                    cache_payload: Some(body),
                }),
            Err(error) => Err(error.clone()),
        }
    }

    fn commit_success(
        &self,
        pending: &PendingWorldstate,
        attempt: WorldstateAttempt,
        finished_ms: i64,
    ) {
        if let Some(body) = &pending.cache_payload {
            self.save(body, attempt, finished_ms);
        }
    }

    fn commit_failure(&self, attempt: WorldstateAttempt) {
        self.save_failure(attempt);
    }

    fn cached(&self) -> Option<CachedWorldstate> {
        self.cache.as_deref().and_then(read_cached)
    }

    fn available(&self) -> bool {
        self.client.is_ok()
    }

    fn has_cache(&self) -> bool {
        self.cache.is_some()
    }

    fn timing(&self) -> Timing {
        self.timing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversed_writers_keep_the_newest_generation_and_failure() {
        use std::sync::mpsc;
        let dir = tempfile::tempdir().unwrap();
        let backend = LiveWorldstate::offline(dir.path());
        let fixture = include_bytes!("../../warframe-worldstate/tests/fixtures/worldstate.json");
        let pending = |body: Vec<u8>| PendingWorldstate {
            state: warframe_worldstate::parse(&body).unwrap(),
            cache_payload: Some(body),
        };
        let new = String::from_utf8(fixture.to_vec())
            .unwrap()
            .replace("1794941225", "1794941226");
        backend.commit_success(
            &pending(new.into_bytes()),
            WorldstateAttempt {
                started_ms: 1000,
                order: 20,
            },
            1100,
        );
        backend.commit_failure(WorldstateAttempt {
            started_ms: 1000,
            order: 40,
        });

        // A second writer cannot compare and replace either file while another process has
        // the lock. Once released, its older generation must still be ignored.
        let guard = cache_lock(dir.path()).unwrap();
        let worker = LiveWorldstate::offline(dir.path());
        let (entered, waiting) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            entered.send(()).unwrap();
            worker.commit_success(
                &pending(fixture.to_vec()),
                WorldstateAttempt {
                    started_ms: 1000,
                    order: 10,
                },
                1050,
            );
            worker.commit_failure(WorldstateAttempt {
                started_ms: 1000,
                order: 30,
            });
            done.send(()).unwrap();
        });
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(finished.recv_timeout(Duration::from_millis(40)).is_err());
        drop(guard);
        finished.recv_timeout(Duration::from_secs(2)).unwrap();
        thread.join().unwrap();
        let cached = backend.cached().unwrap();
        assert_eq!(cached.state.unwrap().time_s, 1_794_941_226);
        assert_eq!(cached.fetched_at_ms, Some(1100));
        assert!(cached.failed);
        assert_eq!(read_failure(dir.path()).unwrap().order, 40);
        assert_eq!(generation_order(dir.path()), Some(20));

        // A newer success than the stored generation is retained even if a still later failure
        // exists; it becomes the best usable payload without erasing that failure.
        backend.commit_success(
            &pending(fixture.to_vec()),
            WorldstateAttempt {
                started_ms: 1000,
                order: 25,
            },
            1200,
        );
        let cached = backend.cached().unwrap();
        assert_eq!(cached.state.unwrap().time_s, 1_794_941_225);
        assert_eq!(cached.fetched_at_ms, Some(1200));
        assert!(cached.failed);
        assert_eq!(read_failure(dir.path()).unwrap().order, 40);
    }

    #[test]
    fn newer_success_supersedes_an_older_failure_in_the_same_second() {
        let dir = tempfile::tempdir().unwrap();
        let backend = LiveWorldstate::offline(dir.path());
        let body = include_bytes!("../../warframe-worldstate/tests/fixtures/worldstate.json");
        let pending = PendingWorldstate {
            state: warframe_worldstate::parse(body).unwrap(),
            cache_payload: Some(body.to_vec()),
        };
        backend.commit_failure(WorldstateAttempt {
            started_ms: 1000,
            order: 1,
        });
        backend.commit_success(
            &pending,
            WorldstateAttempt {
                started_ms: 1000,
                order: 2,
            },
            1200,
        );
        let cached = backend.cached().unwrap();
        assert!(!cached.failed);
        assert_eq!(cached.last_attempt_ms, Some(1000));
        assert_eq!(cached.fetched_at_ms, Some(1200));
    }
}
