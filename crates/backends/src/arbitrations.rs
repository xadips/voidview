//! Bounded public Arbitration sources and retained validated generations.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use atomicwrites::{AtomicFile, OverwriteBehavior};
use runtime::arbitrations::{self, ArbitrationBackend, ArbitrationSlice, Schedule, Tiers};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const PRIMARY: &str = "https://browse.wf/arbys.txt";
const FALLBACK: &str = "https://raw.githubusercontent.com/calamity-inc/browse.wf/senpai/arbys.txt";
const TIERS: &str = "https://raw.githubusercontent.com/calamity-inc/browse.wf/senpai/supplemental-data/arbyTiers.js";
const SCHEDULE_LIMIT: usize = 4 * 1024 * 1024;
const TIERS_LIMIT: usize = 64 * 1024;

#[derive(Serialize, Deserialize)]
struct Generation {
    order: u64,
    source: String,
    body: String,
}

pub struct LiveArbitrations {
    client: Option<reqwest::blocking::Client>,
    cache: PathBuf,
    primary: String,
    fallback: String,
    tiers: String,
}

impl LiveArbitrations {
    pub fn new(cache: impl Into<PathBuf>, offline: bool) -> Self {
        let client = if offline {
            None
        } else {
            net::client_builder()
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(30))
                .gzip(true)
                .build()
                .ok()
        };
        Self {
            client,
            cache: cache.into(),
            primary: PRIMARY.into(),
            fallback: FALLBACK.into(),
            tiers: TIERS.into(),
        }
    }

    fn get(&self, url: &str, limit: usize) -> Result<Vec<u8>, String> {
        let client = self.client.as_ref().ok_or("network unavailable")?;
        let response = client.get(url).send().map_err(|_| "request failed")?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(format!("HTTP {}", response.status().as_u16()));
        }
        let mut body = Vec::new();
        response
            .take(limit as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|_| "response read failed")?;
        if body.len() > limit {
            return Err("response exceeds size limit".into());
        }
        Ok(body)
    }

    fn write(&self, file: &str, generation: &Generation, limit: usize) -> Result<(), String> {
        if generation.body.len() > limit {
            return Err("cache body exceeds size limit".into());
        }
        let bytes = serde_json::to_vec(generation).map_err(|_| "cache encoding failed")?;
        if bytes.len() > encoded_limit(limit) {
            return Err("encoded cache exceeds size limit".into());
        }
        AtomicFile::new(self.cache.join(file), OverwriteBehavior::AllowOverwrite)
            .write(|out| out.write_all(&bytes).and_then(|()| out.sync_all()))
            .map_err(|_| "cache write failed".into())
    }

    fn schedule_generation(&self) -> Option<Generation> {
        read_generation(
            &self.cache,
            "schedule.json",
            SCHEDULE_LIMIT,
            &[&self.primary, &self.fallback],
        )
    }

    fn tier_generation(&self) -> Option<Generation> {
        read_generation(&self.cache, "tiers.json", TIERS_LIMIT, &[&self.tiers])
    }

    fn saved_schedule(&self) -> Option<Schedule> {
        let generation = self.schedule_generation()?;
        arbitrations::parse_schedule(generation.body.as_bytes(), &generation.source).ok()
    }

    fn fetch_schedule_at(&self, now: i64) -> Result<(Vec<u8>, String), String> {
        let saved = self.saved_schedule();
        let mut historical: Option<(Vec<u8>, String, i64, i64)> = None;
        for url in [&self.primary, &self.fallback] {
            if let Ok(body) = self.get(url, SCHEDULE_LIMIT)
                && let Ok(candidate) = arbitrations::parse_schedule(&body, url)
                && saved.as_ref().is_none_or(|previous| {
                    candidate.start() <= previous.start() && candidate.end() >= previous.end()
                })
            {
                if candidate.current(now).is_some() {
                    return Ok((body, url.clone()));
                }
                if historical.as_ref().is_none_or(|(_, _, start, end)| {
                    candidate.start() <= *start
                        && candidate.end() >= *end
                        && (candidate.start() < *start || candidate.end() > *end)
                }) {
                    historical = Some((body, url.clone(), candidate.start(), candidate.end()));
                }
            }
        }
        historical
            .map(|(body, source, _, _)| (body, source))
            .ok_or_else(|| "Schedule sources failed or returned insufficient coverage".into())
    }
}

// JSON escaping can expand each byte to six characters, with bounded metadata allowance.
fn encoded_limit(limit: usize) -> usize {
    limit * 6 + 4096
}

fn read_generation(
    directory: &Path,
    name: &str,
    limit: usize,
    sources: &[&str],
) -> Option<Generation> {
    let file = crate::regular_file::open(&directory.join(name))?;
    if file.metadata().ok()?.len() > encoded_limit(limit) as u64 {
        return None;
    }
    let generation: Generation =
        serde_json::from_reader(file.take(encoded_limit(limit) as u64)).ok()?;
    if generation.body.len() > limit || !sources.contains(&generation.source.as_str()) {
        return None;
    }
    Some(generation)
}

impl ArbitrationBackend for LiveArbitrations {
    fn available(&self) -> bool {
        self.client.is_some()
    }
    fn has_cache(&self) -> bool {
        true
    }
    fn cached(&self) -> ArbitrationSlice {
        let schedule = self.saved_schedule().map(Arc::new);
        let tiers = self
            .tier_generation()
            .and_then(|g| arbitrations::parse_tiers(g.body.as_bytes()).ok())
            .map(Arc::new);
        ArbitrationSlice {
            cached: schedule.is_some(),
            tiers_cached: tiers.is_some(),
            schedule,
            tiers,
            ..ArbitrationSlice::default()
        }
    }
    fn fetch_schedule(&self) -> Result<(Vec<u8>, String), String> {
        let now = platform::unix_now()
            .and_then(|now| i64::try_from(now).ok())
            .unwrap_or(0);
        self.fetch_schedule_at(now)
    }
    fn fetch_tiers(&self) -> Result<Vec<u8>, String> {
        let body = self.get(&self.tiers, TIERS_LIMIT)?;
        arbitrations::parse_tiers(&body)?;
        Ok(body)
    }
    fn commit_schedule(
        &self,
        body: Vec<u8>,
        source: String,
        order: u64,
    ) -> Result<Schedule, String> {
        if body.len() > SCHEDULE_LIMIT || ![&self.primary, &self.fallback].contains(&&source) {
            return Err("invalid schedule source or size".into());
        }
        let candidate = arbitrations::parse_schedule(&body, &source)?;
        let _lock = crate::worldstate::cache_lock(&self.cache).ok_or("cache lock unavailable")?;
        if let Some(previous) = self.schedule_generation()
            && let Ok(saved) =
                arbitrations::parse_schedule(previous.body.as_bytes(), &previous.source)
        {
            if previous.order >= order {
                return Err("A newer schedule is already saved".into());
            }
            if candidate.start() > saved.start() || candidate.end() < saved.end() {
                return Err("Schedule coverage shrank, retaining saved schedule".into());
            }
        }
        let body = String::from_utf8(body).map_err(|_| "invalid schedule encoding")?;
        self.write(
            "schedule.json",
            &Generation {
                order,
                source,
                body,
            },
            SCHEDULE_LIMIT,
        )?;
        Ok(candidate)
    }
    fn commit_tiers(&self, body: Vec<u8>, order: u64) -> Result<Tiers, String> {
        if body.len() > TIERS_LIMIT {
            return Err("invalid tier size".into());
        }
        let candidate = arbitrations::parse_tiers(&body)?;
        let _lock = crate::worldstate::cache_lock(&self.cache).ok_or("cache lock unavailable")?;
        if let Some(previous) = self.tier_generation()
            && previous.order >= order
            && arbitrations::parse_tiers(previous.body.as_bytes()).is_ok()
        {
            return Err("Newer tiers are already saved".into());
        }
        let body = String::from_utf8(body).map_err(|_| "invalid tier encoding")?;
        self.write(
            "tiers.json",
            &Generation {
                order,
                source: self.tiers.clone(),
                body,
            },
            TIERS_LIMIT,
        )?;
        Ok(candidate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::arbitrations::{HOUR, VERIFIED_END, VERIFIED_START};

    fn schedule(start: i64, end: i64, node: &str) -> String {
        (start..end)
            .step_by(HOUR as usize)
            .map(|at| format!("{at},{node}\n"))
            .collect()
    }
    const TIER_BODY: &str = "window.arbyTiers = {SolNode1: \"S\",};";

    #[test]
    fn invalid_primary_falls_back_and_tiers_are_independent() {
        let mut server = mockito::Server::new();
        let invalid = server
            .mock("GET", "/primary")
            .with_status(200)
            .with_body("invalid")
            .create();
        let fixture = schedule(VERIFIED_START, VERIFIED_END, "SolNode1");
        let fallback = server
            .mock("GET", "/fallback")
            .with_status(200)
            .with_body(fixture.clone())
            .create();
        let tiers = server.mock("GET", "/tiers").with_status(503).create();
        let dir = tempfile::tempdir().unwrap();
        let mut backend = LiveArbitrations::new(dir.path(), false);
        backend.primary = format!("{}/primary", server.url());
        backend.fallback = format!("{}/fallback", server.url());
        backend.tiers = format!("{}/tiers", server.url());
        let (body, source) = backend.fetch_schedule().unwrap();
        assert_eq!(source, backend.fallback);
        backend.commit_schedule(body, source, 1).unwrap();
        assert!(backend.fetch_tiers().is_err());
        let cached = backend.cached();
        assert!(cached.schedule.is_some());
        assert!(cached.tiers.is_none());
        invalid.assert();
        fallback.assert();
        tiers.assert();
    }

    #[test]
    fn retained_cache_rejects_shrink_and_older_writers() {
        let dir = tempfile::tempdir().unwrap();
        let backend = LiveArbitrations::new(dir.path(), true);
        let extended = schedule(VERIFIED_START - HOUR, VERIFIED_END + HOUR, "SolNode1");
        backend
            .commit_schedule(extended.into_bytes(), PRIMARY.into(), 20)
            .unwrap();
        backend
            .commit_tiers(TIER_BODY.as_bytes().to_vec(), 20)
            .unwrap();
        let shorter = schedule(VERIFIED_START, VERIFIED_END, "SolNode2");
        assert!(
            backend
                .commit_schedule(shorter.as_bytes().to_vec(), FALLBACK.into(), 21)
                .is_err()
        );
        assert!(
            backend
                .commit_schedule(shorter.into_bytes(), FALLBACK.into(), 10)
                .is_err()
        );
        assert!(
            backend
                .commit_tiers(b"window.arbyTiers = {SolNode1: \"D\"};".to_vec(), 10)
                .is_err()
        );
        assert!(backend.commit_tiers(b"invalid".to_vec(), 30).is_err());
        let restored = LiveArbitrations::new(dir.path(), true).cached();
        let saved = restored.schedule.unwrap();
        assert_eq!(
            (saved.start(), saved.end()),
            (VERIFIED_START - HOUR, VERIFIED_END + HOUR)
        );
        assert_eq!(restored.tiers.unwrap().nodes["SolNode1"], "S");
        assert!(restored.cached);
    }

    #[test]
    fn restart_retains_both_generations_after_network_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut server = mockito::Server::new();
        let primary = server
            .mock("GET", "/primary")
            .with_status(503)
            .expect(1)
            .create();
        let fallback = server
            .mock("GET", "/fallback")
            .with_status(503)
            .expect(1)
            .create();
        let tiers = server
            .mock("GET", "/tiers")
            .with_status(503)
            .expect(1)
            .create();
        let mut live = LiveArbitrations::new(dir.path(), false);
        live.primary = format!("{}/primary", server.url());
        live.fallback = format!("{}/fallback", server.url());
        live.tiers = format!("{}/tiers", server.url());
        let fixture = schedule(VERIFIED_START, VERIFIED_END, "SolNode1");
        live.commit_schedule(fixture.into_bytes(), live.primary.clone(), 1)
            .unwrap();
        live.commit_tiers(TIER_BODY.as_bytes().to_vec(), 1).unwrap();

        assert!(live.fetch_schedule().is_err());
        assert!(live.fetch_tiers().is_err());

        let mut restarted = LiveArbitrations::new(dir.path(), true);
        restarted.primary = live.primary;
        restarted.fallback = live.fallback;
        restarted.tiers = live.tiers;
        let saved = restarted.cached();
        assert!(saved.cached && saved.tiers_cached);
        let schedule = saved.schedule.unwrap();
        assert_eq!(schedule.source, restarted.primary);
        assert_eq!(
            (schedule.start(), schedule.end()),
            (VERIFIED_START, VERIFIED_END)
        );
        assert_eq!(saved.tiers.unwrap().nodes["SolNode1"], "S");
        primary.assert();
        fallback.assert();
        tiers.assert();
    }

    #[test]
    fn covering_fallback_replaces_a_primary_shorter_than_the_saved_extension() {
        let mut server = mockito::Server::new();
        let baseline = schedule(VERIFIED_START, VERIFIED_END, "SolNode1");
        let extended = schedule(VERIFIED_START - HOUR, VERIFIED_END + HOUR, "SolNode2");
        let primary = server
            .mock("GET", "/primary")
            .with_status(200)
            .with_body(baseline)
            .expect(1)
            .create();
        let fallback = server
            .mock("GET", "/fallback")
            .with_status(200)
            .with_body(extended.clone())
            .expect(1)
            .create();
        let dir = tempfile::tempdir().unwrap();
        let mut backend = LiveArbitrations::new(dir.path(), false);
        backend.primary = format!("{}/primary", server.url());
        backend.fallback = format!("{}/fallback", server.url());
        backend
            .commit_schedule(extended.into_bytes(), backend.primary.clone(), 10)
            .unwrap();
        let (body, source) = backend.fetch_schedule().unwrap();
        assert_eq!(source, backend.fallback);
        let accepted = backend.commit_schedule(body, source, 11).unwrap();
        assert_eq!(
            (accepted.start(), accepted.end()),
            (VERIFIED_START - HOUR, VERIFIED_END + HOUR)
        );
        primary.assert();
        fallback.assert();
    }

    #[test]
    fn schedule_selection_prefers_current_then_strictly_greater_history() {
        for case in ["current", "unavailable", "longer", "tie", "incomparable"] {
            let mut server = mockito::Server::new();
            let primary_start = if case == "incomparable" {
                VERIFIED_START - HOUR
            } else {
                VERIFIED_START
            };
            let primary = server
                .mock("GET", "/primary")
                .with_status(200)
                .with_body(schedule(primary_start, VERIFIED_END, "SolNode1"))
                .expect(1)
                .create();
            let fallback = if case == "unavailable" {
                server
                    .mock("GET", "/fallback")
                    .with_status(503)
                    .expect(1)
                    .create()
            } else {
                let end = if case == "tie" {
                    VERIFIED_END
                } else {
                    VERIFIED_END + 2 * HOUR
                };
                server
                    .mock("GET", "/fallback")
                    .with_status(200)
                    .with_body(schedule(VERIFIED_START, end, "SolNode2"))
                    .expect(1)
                    .create()
            };
            let dir = tempfile::tempdir().unwrap();
            let mut backend = LiveArbitrations::new(dir.path(), false);
            backend.primary = format!("{}/primary", server.url());
            backend.fallback = format!("{}/fallback", server.url());
            let now = if case == "current" {
                VERIFIED_END + HOUR / 2
            } else {
                VERIFIED_END + 4 * HOUR
            };
            let (body, source) = backend.fetch_schedule_at(now).unwrap();
            let parsed = arbitrations::parse_schedule(&body, &source).unwrap();
            if matches!(case, "current" | "longer") {
                assert_eq!(source, backend.fallback, "{case}");
            } else {
                assert_eq!(source, backend.primary, "{case}");
            }
            assert_eq!(parsed.current(now).is_some(), case == "current", "{case}");
            primary.assert();
            fallback.assert();
        }
    }

    #[test]
    fn cache_validates_sources_and_decoded_size_and_allows_escaped_tiers() {
        let dir = tempfile::tempdir().unwrap();
        let backend = LiveArbitrations::new(dir.path(), true);
        let fixture = schedule(VERIFIED_START, VERIFIED_END, "SolNode1");
        let forged = Generation {
            order: 99,
            source: "https://untrusted.invalid/data".into(),
            body: fixture.clone(),
        };
        std::fs::write(
            dir.path().join("schedule.json"),
            serde_json::to_vec(&forged).unwrap(),
        )
        .unwrap();
        assert!(backend.cached().schedule.is_none());
        assert!(
            backend
                .commit_schedule(fixture.as_bytes().to_vec(), forged.source, 100)
                .is_err()
        );
        backend
            .commit_schedule(fixture.into_bytes(), PRIMARY.into(), 1)
            .unwrap();
        assert_eq!(backend.cached().schedule.unwrap().source, PRIMARY);

        let comment = "\u{1}".repeat(TIERS_LIMIT - TIER_BODY.len() - 4);
        let body = format!("//{comment}\n{TIER_BODY}");
        assert!(body.len() <= TIERS_LIMIT);
        backend.commit_tiers(body.as_bytes().to_vec(), 1).unwrap();
        let metadata = std::fs::metadata(dir.path().join("tiers.json")).unwrap();
        assert!(metadata.len() > (TIERS_LIMIT * 2) as u64);
        assert_eq!(backend.cached().tiers.unwrap().nodes["SolNode1"], "S");
        let forged = Generation {
            order: 99,
            source: "https://untrusted.invalid/tiers".into(),
            body: TIER_BODY.into(),
        };
        std::fs::write(
            dir.path().join("tiers.json"),
            serde_json::to_vec(&forged).unwrap(),
        )
        .unwrap();
        assert!(backend.cached().tiers.is_none());
        let oversized = Generation {
            order: 100,
            source: TIERS.into(),
            body: format!("//{}\n{TIER_BODY}", "x".repeat(TIERS_LIMIT)),
        };
        std::fs::write(
            dir.path().join("tiers.json"),
            serde_json::to_vec(&oversized).unwrap(),
        )
        .unwrap();
        assert!(backend.cached().tiers.is_none());
        assert!(
            backend
                .commit_tiers(oversized.body.into_bytes(), 101)
                .is_err()
        );
    }

    #[test]
    fn concurrent_extension_is_published_after_a_shorter_attempt_loses() {
        use runtime::Runtime;
        use runtime::fake::FakeBackend;
        use std::sync::{Mutex, mpsc};
        use std::time::Instant;

        struct Paused {
            live: Arc<LiveArbitrations>,
            body: Vec<u8>,
            entered: mpsc::Sender<()>,
            release: Mutex<mpsc::Receiver<()>>,
        }
        impl ArbitrationBackend for Paused {
            fn available(&self) -> bool {
                true
            }
            fn cached(&self) -> ArbitrationSlice {
                self.live.cached()
            }
            fn fetch_schedule(&self) -> Result<(Vec<u8>, String), String> {
                self.entered.send(()).unwrap();
                self.release.lock().unwrap().recv().unwrap();
                Ok((self.body.clone(), self.live.primary.clone()))
            }
            fn fetch_tiers(&self) -> Result<Vec<u8>, String> {
                Err("fixture unavailable".into())
            }
            fn commit_schedule(
                &self,
                body: Vec<u8>,
                source: String,
                order: u64,
            ) -> Result<Schedule, String> {
                self.live.commit_schedule(body, source, order)
            }
            fn commit_tiers(&self, body: Vec<u8>, order: u64) -> Result<Tiers, String> {
                self.live.commit_tiers(body, order)
            }
        }
        for startup_saved in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let live = Arc::new(LiveArbitrations::new(dir.path(), true));
            let baseline = schedule(VERIFIED_START, VERIFIED_END, "SolNode1");
            if startup_saved {
                live.commit_schedule(baseline.as_bytes().to_vec(), PRIMARY.into(), 1)
                    .unwrap();
            }
            let (entered, waiting) = mpsc::channel();
            let (release, blocked) = mpsc::channel();
            let mut backends = Arc::new(FakeBackend::new()).backends();
            backends.arbitrations = Arc::new(Paused {
                live: live.clone(),
                body: baseline.into_bytes(),
                entered,
                release: Mutex::new(blocked),
            });
            let runtime = Runtime::start(backends).unwrap();
            waiting.recv_timeout(Duration::from_secs(3)).unwrap();
            let extended = schedule(VERIFIED_START - HOUR, VERIFIED_END + HOUR, "SolNode2");
            live.commit_schedule(extended.into_bytes(), FALLBACK.into(), 2)
                .unwrap();
            release.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let slice = runtime.snapshot().slices.arbitrations;
                if slice.schedule_error.is_some() {
                    let saved = slice
                        .schedule
                        .as_ref()
                        .expect("concurrent generation published");
                    assert_eq!(
                        (saved.start(), saved.end()),
                        (VERIFIED_START - HOUR, VERIFIED_END + HOUR)
                    );
                    assert_eq!(saved.source, FALLBACK);
                    assert!(slice.cached);
                    break;
                }
                assert!(Instant::now() < deadline, "failure was not published");
                std::thread::sleep(Duration::from_millis(10));
            }
            runtime.shutdown();
        }
    }

    #[test]
    fn oversized_response_is_rejected() {
        let mut server = mockito::Server::new();
        let large = server
            .mock("GET", "/large")
            .with_status(200)
            .with_body(vec![b'x'; TIERS_LIMIT + 1])
            .create();
        let dir = tempfile::tempdir().unwrap();
        let backend = LiveArbitrations::new(dir.path(), false);
        assert!(
            backend
                .get(&format!("{}/large", server.url()), TIERS_LIMIT)
                .is_err()
        );
        large.assert();
    }
}
