//! `Changes::epoch`: the epoch of every slice as of the read that produced the changes, taken
//! under the same lock as the slices, so a consumer that shows epochs never shows one from a
//! later publish than the slices it applied.

use crate::wait::wait_until;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use runtime::access::{AccessIntent, AccessMode};
use runtime::fake::FakeBackend;
use runtime::{Epoch, Runtime, SliceId, Subscription};

fn start() -> (Runtime, Subscription) {
    let runtime = Runtime::start(Arc::new(FakeBackend::new()).backends()).expect("core thread");
    let subscription = runtime.subscribe(|| {});
    (runtime, subscription)
}

/// Drains the startup publishes until every slice has been delivered once.
fn first_read(runtime: &Runtime, subscription: &Subscription) -> runtime::Changes {
    wait_until("every slice to publish", || {
        SliceId::ALL
            .into_iter()
            .all(|id| runtime.snapshot().epoch(id) > Epoch::NEVER)
    });
    subscription.changes()
}

fn carried(changes: &runtime::Changes, id: SliceId) -> bool {
    changes.changed().contains(&id)
}

#[test]
fn the_epochs_of_a_read_match_the_slices_it_carries() {
    let (runtime, subscription) = start();
    let first = first_read(&runtime, &subscription);

    let snapshot = runtime.snapshot();
    for id in SliceId::ALL {
        assert!(carried(&first, id), "{id:?} is new to a first read");
        assert!(first.epoch(id) > Epoch::NEVER, "{id:?}");
        assert!(first.epoch(id) <= snapshot.epoch(id), "{id:?}");
    }
    // The carried slice is the one published at that epoch.
    if first.epoch(SliceId::Setup) == snapshot.epoch(SliceId::Setup) {
        assert!(Arc::ptr_eq(
            first.setup.as_ref().unwrap(),
            &snapshot.slices.setup
        ));
    }
    runtime.shutdown();
}

#[test]
fn a_publish_right_after_the_read_is_not_in_its_epochs() {
    let (runtime, subscription) = start();
    let first = first_read(&runtime, &subscription);
    // Let the startup work settle, so the next publish is the one this test causes.
    thread::sleep(Duration::from_millis(100));
    let settled = subscription.changes();
    let before = runtime.snapshot();

    // The read above is done; this publish lands right after it.
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Overlay));
    wait_until("the mode change to publish", || {
        runtime.snapshot().epoch(SliceId::Setup) > before.epoch(SliceId::Setup)
    });

    // A snapshot taken now is ahead of the changes read earlier, and those did not move.
    let after = runtime.snapshot();
    assert!(settled.epoch(SliceId::Setup) <= before.epoch(SliceId::Setup));
    assert!(after.epoch(SliceId::Setup) > before.epoch(SliceId::Setup));
    assert!(settled.epoch(SliceId::Setup) >= first.epoch(SliceId::Setup));
    assert_eq!(after.slices.setup.mode, AccessMode::Overlay);

    // The next read carries the slice and the epoch it was published at.
    let next = subscription.changes();
    assert!(carried(&next, SliceId::Setup));
    assert!(next.epoch(SliceId::Setup) > settled.epoch(SliceId::Setup));
    assert!(next.epoch(SliceId::Setup) <= runtime.snapshot().epoch(SliceId::Setup));
    runtime.shutdown();
}

#[test]
fn a_slice_that_is_not_carried_keeps_the_epoch_already_applied() {
    let (runtime, subscription) = start();
    first_read(&runtime, &subscription);
    thread::sleep(Duration::from_millis(100));
    let applied = subscription.changes();

    let quiet = subscription.changes();
    for id in SliceId::ALL {
        if !carried(&quiet, id) {
            assert_eq!(quiet.epoch(id), applied.epoch(id), "{id:?} moved unseen");
        }
    }
    runtime.shutdown();
}

#[test]
fn epochs_stay_consistent_while_a_publisher_runs() {
    let (runtime, subscription) = start();
    let mut applied = first_read(&runtime, &subscription);

    let stop = Arc::new(AtomicBool::new(false));
    let (flipped, flips) = mpsc::channel();
    let publisher = {
        let runtime = runtime.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || {
            let mut overlay = false;
            while !stop.load(Ordering::SeqCst) {
                overlay = !overlay;
                let mode = if overlay {
                    AccessMode::Overlay
                } else {
                    AccessMode::Companion
                };
                runtime.dispatch(AccessIntent::SetAccessMode(mode));
                let _ = flipped.send(());
                thread::sleep(Duration::from_micros(200));
            }
        })
    };

    let mut moved = 0;
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        let _ = flips.recv_timeout(Duration::from_millis(50));
        let changes = subscription.changes();
        let ceiling = runtime.snapshot();
        for id in SliceId::ALL {
            assert!(changes.epoch(id) >= applied.epoch(id), "{id:?} went back");
            assert!(changes.epoch(id) <= ceiling.epoch(id), "{id:?} ran ahead");
            assert_eq!(
                carried(&changes, id),
                changes.epoch(id) > applied.epoch(id),
                "{id:?} is carried exactly when its epoch moved"
            );
            if changes.epoch(id) > applied.epoch(id) {
                moved += 1;
            }
        }
        applied = changes;
    }
    stop.store(true, Ordering::SeqCst);
    publisher.join().unwrap();
    assert!(moved > 0, "the publisher never got a slice through");
    runtime.shutdown();
}
