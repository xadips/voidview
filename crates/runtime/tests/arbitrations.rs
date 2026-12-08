use runtime::Runtime;
use runtime::arbitrations::{ArbitrationBackend, ArbitrationSlice, Schedule, Tiers};
use runtime::fake::FakeBackend;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

struct Blocked {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
    returned: mpsc::Sender<()>,
    commits: Arc<AtomicUsize>,
}
impl ArbitrationBackend for Blocked {
    fn available(&self) -> bool {
        true
    }
    fn cached(&self) -> ArbitrationSlice {
        ArbitrationSlice::default()
    }
    fn fetch_schedule(&self) -> Result<(Vec<u8>, String), String> {
        self.entered.send(()).unwrap();
        let _ = self.release.lock().unwrap().recv();
        let _ = self.returned.send(());
        Ok((Vec::new(), "fixture".into()))
    }
    fn fetch_tiers(&self) -> Result<Vec<u8>, String> {
        unreachable!()
    }
    fn commit_schedule(&self, _: Vec<u8>, _: String, _: u64) -> Result<Schedule, String> {
        self.commits.fetch_add(1, Ordering::SeqCst);
        Err("fixture".into())
    }
    fn commit_tiers(&self, _: Vec<u8>, _: u64) -> Result<Tiers, String> {
        unreachable!()
    }
}

#[test]
fn cancellation_joins_worker_without_allowing_helper_to_commit() {
    let (send, receive) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let (returned, fetch_returned) = mpsc::channel();
    let commits = Arc::new(AtomicUsize::new(0));
    let mut backends = Arc::new(FakeBackend::new()).backends();
    backends.arbitrations = Arc::new(Blocked {
        entered: send,
        release: Mutex::new(released),
        returned,
        commits: commits.clone(),
    });
    let runtime = Runtime::start(backends).unwrap();
    receive.recv_timeout(Duration::from_secs(30)).unwrap();
    // Shutdown deadlocks here if it waits for the held helper.
    runtime.shutdown();
    release.send(()).unwrap();
    fetch_returned
        .recv_timeout(Duration::from_secs(30))
        .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(commits.load(Ordering::SeqCst), 0);
}

struct FailedWrite {
    saved: Schedule,
    tiers: Tiers,
}
impl ArbitrationBackend for FailedWrite {
    fn available(&self) -> bool {
        true
    }
    fn cached(&self) -> ArbitrationSlice {
        ArbitrationSlice {
            schedule: Some(Arc::new(self.saved.clone())),
            tiers: Some(Arc::new(self.tiers.clone())),
            cached: true,
            tiers_cached: true,
            ..ArbitrationSlice::default()
        }
    }
    fn fetch_schedule(&self) -> Result<(Vec<u8>, String), String> {
        Ok((Vec::new(), "fixture".into()))
    }
    fn fetch_tiers(&self) -> Result<Vec<u8>, String> {
        Ok(Vec::new())
    }
    fn commit_schedule(&self, _: Vec<u8>, _: String, _: u64) -> Result<Schedule, String> {
        Err("cache write failed".into())
    }
    fn commit_tiers(&self, _: Vec<u8>, _: u64) -> Result<Tiers, String> {
        Err("cache write failed".into())
    }
}

#[test]
fn failed_cache_writes_keep_last_validated_schedule_and_tiers() {
    use runtime::arbitrations::Rotation;
    use std::collections::BTreeMap;
    let fixture = FailedWrite {
        saved: Schedule {
            rotations: vec![Rotation {
                start: 0,
                node: "Node1".into(),
            }],
            source: "saved".into(),
        },
        tiers: Tiers {
            nodes: BTreeMap::from([("Node1".into(), "S".into())]),
        },
    };
    let mut backends = Arc::new(FakeBackend::new()).backends();
    backends.arbitrations = Arc::new(fixture);
    let runtime = Runtime::start(backends).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let slice = runtime.snapshot().slices.arbitrations;
        if slice.schedule_error.is_some() && slice.tiers_error.is_some() {
            assert_eq!(slice.schedule.as_ref().unwrap().source, "saved");
            assert_eq!(slice.tiers.as_ref().unwrap().nodes["Node1"], "S");
            assert!(slice.cached && slice.tiers_cached);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "cache failures were not published"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    runtime.shutdown();
}
