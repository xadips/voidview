//! Live worldstate adapter against a loopback server.
#[path = "../../runtime/tests/common/wait.rs"]
pub mod wait;
use backends::worldstate::LiveWorldstate;
use runtime::fake::FakeBackend;
use runtime::worldstate::{Timing, WorldstateBackend, WorldstateIntent, WorldstateSlice};
use runtime::{Backends, Changes, IntentId, Outcome, Runtime, SliceId, Subscription};
use std::collections::HashSet;
use std::sync::{Arc, mpsc};
use std::time::Duration;
use wait::{WAIT, wait_until};
const FIXTURE: &[u8] = include_bytes!("../../warframe-worldstate/tests/fixtures/worldstate.json");

struct Probe {
    subscription: Subscription,
    wakes: mpsc::Receiver<()>,
    seen: HashSet<SliceId>,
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
            seen: HashSet::new(),
            outcomes: Vec::new(),
        }
    }

    fn pull(&mut self) -> Changes {
        self.wakes.recv_timeout(WAIT).expect("no wake-up");
        let changes = self.subscription.changes();
        self.seen.extend(changes.changed());
        self.outcomes.extend(changes.outcomes.iter().cloned());
        changes
    }

    fn initial(&mut self) {
        while self.seen.len() < SliceId::ALL.len() {
            self.pull();
        }
    }

    fn outcomes_of(&self, id: IntentId) -> Vec<Outcome> {
        self.outcomes
            .iter()
            .filter(|(i, _)| *i == id)
            .map(|(_, o)| o.clone())
            .collect()
    }

    fn finish(&mut self, id: IntentId) -> Outcome {
        loop {
            if let Some(outcome) = self.outcomes_of(id).into_iter().find(Outcome::is_final) {
                return outcome;
            }
            self.pull();
        }
    }
}

fn slice(runtime: &Runtime) -> Arc<WorldstateSlice> {
    Arc::clone(&runtime.snapshot().slices.worldstate)
}

#[test]
fn the_live_backend_fetches_through_the_runtime() {
    let mut server = mockito::Server::new();
    let unavailable = server
        .mock("GET", "/cdn/worldState.php")
        .with_status(503)
        .with_body("busy")
        .create();
    let url = format!("{}/cdn/worldState.php", server.url());
    let live = LiveWorldstate::at(&url).with_timing(Timing {
        poll: Duration::from_secs(3600),
        backoff_base: Duration::from_secs(3600),
        refusal_base: Duration::from_secs(3600),
        backoff_cap: Duration::from_secs(3600),
    });
    let mut backends: Backends = Arc::new(FakeBackend::new()).backends();
    backends.worldstate = Arc::new(live);
    let runtime = Runtime::start(backends).expect("core thread");
    let mut probe = Probe::new(&runtime);
    probe.initial();

    // The startup fetch gets the 503.
    wait_until("the startup failure", || {
        slice(&runtime).status.consecutive_failures == 1
    });
    assert!(
        slice(&runtime)
            .status
            .last_error
            .as_deref()
            .expect("error")
            .contains("503")
    );

    unavailable.assert();
    unavailable.remove();
    let success = server
        .mock("GET", "/cdn/worldState.php")
        .with_status(200)
        .with_body(FIXTURE)
        .create();

    let id = runtime.dispatch(WorldstateIntent::Refresh);
    assert_eq!(probe.finish(id), Outcome::Done);
    let published = slice(&runtime);
    let state = published.state.as_deref().expect("worldstate");
    assert_eq!(state.time_s, 1_794_941_225);
    assert_eq!(
        state.sortie.as_ref().map(|s| s.boss.as_str()),
        Some("Kela De Thaym")
    );
    assert_eq!(published.status.consecutive_failures, 0);
    runtime.shutdown();
    success.assert();
}

#[test]
fn restart_retains_the_validated_worldstate_when_the_first_request_fails() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = mockito::Server::new();
    let good = server
        .mock("GET", "/worldstate")
        .with_status(200)
        .with_body(FIXTURE)
        .expect(1)
        .create();
    let url = format!("{}/worldstate", server.url());
    let timing = Timing {
        poll: Duration::from_secs(3600),
        backoff_base: Duration::from_secs(3600),
        refusal_base: Duration::from_secs(3600),
        backoff_cap: Duration::from_secs(3600),
    };
    let mut backends = Arc::new(FakeBackend::new()).backends();
    backends.worldstate = Arc::new(
        LiveWorldstate::at(&url)
            .with_cache(dir.path())
            .with_timing(timing),
    );
    let runtime = Runtime::start(backends).unwrap();
    wait_until("the validated worldstate", || {
        slice(&runtime).status.refreshed
    });
    let original = slice(&runtime);
    runtime.shutdown();
    good.assert();
    good.remove();
    let unavailable = server
        .mock("GET", "/worldstate")
        .with_status(503)
        .expect(1)
        .create();

    let live = LiveWorldstate::at(&url)
        .with_cache(dir.path())
        .with_timing(timing);
    let cached = live.cached().expect("saved generation");
    assert!(!cached.failed);
    assert!((original.fetched_at_ms.unwrap() - cached.fetched_at_ms.unwrap()).abs() < 1_000);
    let fetched_at = cached.fetched_at_ms.unwrap();
    let mut backends = Arc::new(FakeBackend::new()).backends();
    backends.worldstate = Arc::new(live);
    let runtime = Runtime::start(backends).unwrap();
    wait_until(
        "a retained worldstate after a failed startup refresh",
        || {
            let current = slice(&runtime);
            current.state.is_some() && current.status.last_error.is_some()
        },
    );
    let retained = slice(&runtime);
    assert_eq!(retained.state.as_deref(), original.state.as_deref());
    assert_eq!(retained.fetched_at_ms, Some(fetched_at));
    assert_eq!(retained.status.last_success_ms, Some(fetched_at));
    assert!(retained.status.last_attempt_ms.is_some());
    assert!(!retained.status.refreshed);
    runtime.shutdown();
    unavailable.assert();
    let cached = LiveWorldstate::at(&url)
        .with_cache(dir.path())
        .cached()
        .unwrap();
    assert!(cached.failed);
    assert_eq!(cached.fetched_at_ms, Some(fetched_at));

    // Cache-only startup must preserve the last real failure without making a new attempt.
    let mut backends = Arc::new(FakeBackend::new()).backends();
    backends.worldstate = Arc::new(LiveWorldstate::offline(dir.path()));
    let runtime = Runtime::start(backends).unwrap();
    wait_until("offline cache", || slice(&runtime).state.is_some());
    let before = slice(&runtime);
    assert_eq!(before.status.last_attempt_ms, cached.last_attempt_ms);
    assert!(before.status.last_error.is_some());
    assert!(!before.status.refreshing);
    let mut probe = Probe::new(&runtime);
    let id = runtime.dispatch(WorldstateIntent::Refresh);
    assert!(matches!(probe.finish(id), Outcome::Failed(_)));
    assert_eq!(slice(&runtime).status, before.status);
    runtime.shutdown();
}

#[test]
fn a_failed_attempt_is_saved_even_without_a_valid_generation() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = mockito::Server::new();
    let failure = server
        .mock("GET", "/worldstate")
        .with_status(503)
        .expect(1)
        .create();
    let live = LiveWorldstate::at(&format!("{}/worldstate", server.url())).with_cache(dir.path());
    assert!(live.fetch().is_err());
    let cached = live.cached().unwrap();
    assert!(cached.state.is_none());
    assert!(cached.fetched_at_ms.is_none());
    assert!(cached.failed);
    assert!(cached.last_attempt_ms.is_some());
    failure.assert();
}

#[test]
fn abandoned_old_response_cannot_replace_the_next_runtime_cache() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    fn read_request(stream: &TcpStream) {
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        loop {
            line.clear();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/worldstate", listener.local_addr().unwrap());
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut old, _) = listener.accept().unwrap();
        read_request(&old);
        entered_tx.send(()).unwrap();
        let old_handler = thread::spawn(move || {
            release_rx.recv().unwrap();
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                FIXTURE.len()
            );
            let _ = old.write_all(header.as_bytes());
            let _ = old.write_all(FIXTURE);
        });
        let (mut new, _) = listener.accept().unwrap();
        read_request(&new);
        let body = String::from_utf8(FIXTURE.to_vec())
            .unwrap()
            .replace("1794941225", "1794941226");
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        new.write_all(header.as_bytes()).unwrap();
        new.write_all(body.as_bytes()).unwrap();
        old_handler.join().unwrap();
    });
    let timing = Timing {
        poll: Duration::from_secs(3600),
        backoff_base: Duration::from_secs(3600),
        refusal_base: Duration::from_secs(3600),
        backoff_cap: Duration::from_secs(3600),
    };
    let old = Arc::new(
        LiveWorldstate::at(&url)
            .with_cache(dir.path())
            .with_timing(timing),
    );
    let old_weak = Arc::downgrade(&old);
    let mut backends = Arc::new(FakeBackend::new()).backends();
    backends.worldstate = old.clone();
    drop(old);
    let runtime = Runtime::start(backends).unwrap();
    entered_rx.recv_timeout(WAIT).unwrap();
    runtime.shutdown();
    drop(runtime);

    let mut backends = Arc::new(FakeBackend::new()).backends();
    backends.worldstate = Arc::new(
        LiveWorldstate::at(&url)
            .with_cache(dir.path())
            .with_timing(timing),
    );
    let runtime = Runtime::start(backends).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while !slice(&runtime)
        .state
        .as_ref()
        .is_some_and(|s| s.time_s == 1_794_941_226)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the newer response did not arrive"
        );
        thread::sleep(Duration::from_millis(5));
    }
    let newer = slice(&runtime).fetched_at_ms;
    runtime.shutdown();
    release_tx.send(()).unwrap();
    server.join().unwrap();
    wait_until("the abandoned helper to exit", || {
        old_weak.upgrade().is_none()
    });
    let cached = LiveWorldstate::offline(dir.path()).cached().unwrap();
    assert_eq!(cached.state.unwrap().time_s, 1_794_941_226);
    assert_eq!(cached.fetched_at_ms, newer);
    assert!(!cached.failed);
}
