//! Overlay work is fenced by policy and joined before a downgrade succeeds.
use crate::setup::setup;

use runtime::access::{AccessIntent, AccessMode};
use runtime::fake::FakeBackend;
use runtime::overlay::{OverlayBackend, OverlayFeed};
use runtime::{BackendError, CancelToken, IntentId, Outcome, OverlayIntent, Runtime};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

struct Host {
    started: mpsc::Sender<()>,
    cancelled: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
    previews: AtomicUsize,
}
impl OverlayBackend for Host {
    fn preview_reward(&self) {
        self.previews.fetch_add(1, Ordering::SeqCst);
    }
    fn run(
        &self,
        feed: OverlayFeed,
        cancel: &CancelToken,
        ready: Box<dyn FnOnce(Result<(), BackendError>) + Send>,
    ) -> Result<(), BackendError> {
        let _snapshot = feed.snapshot();
        self.started.send(()).unwrap();
        ready(Ok(()));
        cancel.sleep(Duration::from_secs(30));
        self.cancelled.send(()).unwrap();
        self.release
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(30))
            .unwrap();
        Ok(())
    }
}
fn wait_outcome(sub: &runtime::Subscription, id: IntentId) -> Outcome {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        for (candidate, outcome) in sub.changes().outcomes {
            if candidate == id && outcome.is_final() {
                return outcome;
            }
        }
        assert!(Instant::now() < until, "timed out waiting for outcome");
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn rig(
    mode: AccessMode,
    auto: bool,
) -> (
    Runtime,
    Arc<Host>,
    mpsc::Receiver<()>,
    mpsc::Receiver<()>,
    mpsc::Sender<()>,
) {
    let (started_tx, started) = mpsc::channel();
    let (cancelled_tx, cancelled) = mpsc::channel();
    let (release_tx, release) = mpsc::channel();
    let host = Arc::new(Host {
        started: started_tx,
        cancelled: cancelled_tx,
        release: Mutex::new(release),
        previews: AtomicUsize::new(0),
    });
    let fake = Arc::new(FakeBackend::new().with_setup(setup(mode)));
    let runtime = Runtime::start_with_overlay(fake.backends(), Some(host.clone()), auto).unwrap();
    (runtime, host, started, cancelled, release_tx)
}
#[test]
fn companion_denies_start_and_auto_starts_after_upgrade() {
    let (runtime, _, started, cancelled, release) = rig(AccessMode::Companion, true);
    let sub = runtime.subscribe(|| {});
    assert!(matches!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::Start)),
        Outcome::Failed(_)
    ));
    assert!(started.recv_timeout(Duration::from_millis(100)).is_err());
    assert_eq!(
        wait_outcome(
            &sub,
            runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Overlay))
        ),
        Outcome::Done
    );
    started.recv_timeout(Duration::from_secs(30)).unwrap();
    let shutdown = std::thread::spawn(move || runtime.shutdown());
    cancelled.recv_timeout(Duration::from_secs(30)).unwrap();
    release.send(()).unwrap();
    shutdown.join().unwrap();
}
#[test]
fn preview_reuses_host_and_downgrade_waits_for_join() {
    let (runtime, host, started, cancelled, release) = rig(AccessMode::Overlay, false);
    let sub = runtime.subscribe(|| {});
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::Start)),
        Outcome::Done
    );
    started.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::PreviewReward)),
        Outcome::Done
    );
    assert_eq!(host.previews.load(Ordering::SeqCst), 1);
    assert!(started.try_recv().is_err());
    let id = runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    cancelled.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(
        !sub.changes()
            .outcomes
            .iter()
            .any(|(candidate, outcome)| *candidate == id && outcome.is_final())
    );
    release.send(()).unwrap();
    assert_eq!(wait_outcome(&sub, id), Outcome::Done);
    runtime.shutdown();
}

#[test]
fn full_to_overlay_joins_and_restarts_the_host() {
    let (runtime, _, started, cancelled, release) = rig(AccessMode::Full, false);
    let sub = runtime.subscribe(|| {});
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::Start)),
        Outcome::Done
    );
    started.recv_timeout(Duration::from_secs(30)).unwrap();

    let downgrade = runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Overlay));
    cancelled.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(matches!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::Start)),
        Outcome::Failed(_)
    ));
    assert!(started.try_recv().is_err());
    assert!(
        !sub.changes()
            .outcomes
            .iter()
            .any(|(candidate, outcome)| *candidate == downgrade && outcome.is_final())
    );
    release.send(()).unwrap();
    assert_eq!(wait_outcome(&sub, downgrade), Outcome::Done);
    started.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::Start)),
        Outcome::Done
    );
    assert!(started.try_recv().is_err());

    let shutdown = std::thread::spawn(move || runtime.shutdown());
    cancelled.recv_timeout(Duration::from_secs(30)).unwrap();
    release.send(()).unwrap();
    shutdown.join().unwrap();
}

#[test]
fn overlay_scan_requires_access_and_preference_and_is_invalidated_on_downgrade() {
    let (runtime, _, _, _, _) = rig(AccessMode::Companion, false);
    let sub = runtime.subscribe(|| {});
    assert!(matches!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::ScanScreen)),
        Outcome::Failed(_)
    ));
    runtime.shutdown();

    let (runtime, _, started, cancelled, release) = rig(AccessMode::Overlay, false);
    let sub = runtime.subscribe(|| {});
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::Start)),
        Outcome::Done
    );
    started.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::ScanScreen)),
        Outcome::Done
    );
    let first = runtime.snapshot().slices.overlay_scan.clone();
    assert!(first.requested_at.is_some());
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(AccessIntent::SetRivenOverlay(false))),
        Outcome::Done
    );
    assert!(
        runtime
            .snapshot()
            .slices
            .overlay_scan
            .requested_at
            .is_none()
    );
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::ScanScreen)),
        Outcome::Done,
        "the other enabled readers remain usable"
    );
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(AccessIntent::SetRelicOverlay(false))),
        Outcome::Done
    );
    assert!(
        runtime
            .snapshot()
            .slices
            .overlay_scan
            .requested_at
            .is_none()
    );
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::ScanScreen)),
        Outcome::Done,
        "the kiosk alone can scan"
    );
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(AccessIntent::SetKioskOverlay(false))),
        Outcome::Done
    );
    assert!(
        runtime
            .snapshot()
            .slices
            .overlay_scan
            .requested_at
            .is_none()
    );
    assert!(matches!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::ScanScreen)),
        Outcome::Failed(_)
    ));
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(AccessIntent::SetRelicOverlay(true))),
        Outcome::Done
    );
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::ScanScreen)),
        Outcome::Done,
        "the relic reader alone can scan"
    );
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(AccessIntent::SetRelicOverlay(false))),
        Outcome::Done
    );
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(AccessIntent::SetRivenOverlay(true))),
        Outcome::Done
    );
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::ScanScreen)),
        Outcome::Done
    );
    assert!(runtime.snapshot().slices.overlay_scan.sequence > first.sequence);
    let downgrade = runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    cancelled.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(
        runtime
            .snapshot()
            .slices
            .overlay_scan
            .requested_at
            .is_none()
    );
    release.send(()).unwrap();
    assert_eq!(wait_outcome(&sub, downgrade), Outcome::Done);
    runtime.shutdown();
}

#[test]
fn host_exit_withdraws_scan_and_rejects_late_results() {
    struct ExitingHost {
        feed: mpsc::Sender<OverlayFeed>,
        exit: Mutex<mpsc::Receiver<()>>,
    }
    impl OverlayBackend for ExitingHost {
        fn run(
            &self,
            feed: OverlayFeed,
            _: &CancelToken,
            ready: Box<dyn FnOnce(Result<(), BackendError>) + Send>,
        ) -> Result<(), BackendError> {
            self.feed.send(feed).unwrap();
            ready(Ok(()));
            self.exit
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(30))
                .unwrap();
            Ok(())
        }
    }
    let (feed_tx, feed_rx) = mpsc::channel();
    let (exit_tx, exit_rx) = mpsc::channel();
    let host = Arc::new(ExitingHost {
        feed: feed_tx,
        exit: Mutex::new(exit_rx),
    });
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Overlay)));
    let runtime = Runtime::start_with_overlay(fake.backends(), Some(host), false).unwrap();
    let sub = runtime.subscribe(|| {});
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::Start)),
        Outcome::Done
    );
    let feed = feed_rx.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(
        wait_outcome(&sub, runtime.dispatch(OverlayIntent::ScanScreen)),
        Outcome::Done
    );
    let request = runtime.snapshot().slices.overlay_scan.clone();
    feed.overlay_scan_status(
        request.sequence,
        runtime::overlay::OverlayScanStatus::Current,
    );
    assert_eq!(
        runtime.snapshot().slices.overlay_scan_status.status,
        runtime::overlay::OverlayScanStatus::Current
    );
    exit_tx.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while runtime
        .snapshot()
        .slices
        .overlay_scan
        .requested_at
        .is_some()
    {
        assert!(
            Instant::now() < deadline,
            "host exit must withdraw the request"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    feed.overlay_scan_status(
        request.sequence,
        runtime::overlay::OverlayScanStatus::Comparison,
    );
    let snapshot = runtime.snapshot();
    assert_ne!(snapshot.slices.overlay_scan.sequence, request.sequence);
    assert_eq!(
        snapshot.slices.overlay_scan_status.status,
        runtime::overlay::OverlayScanStatus::Idle
    );
    runtime.shutdown();
}
