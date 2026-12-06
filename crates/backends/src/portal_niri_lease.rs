//! Keep the selected niri window bound to the portal session and age out placement evidence.

use std::{
    io,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use capture_portal::Service;
use placement::TrackedWindow;

use crate::portal_niri::{NiriCapture, Selection};

const POLL: Duration = Duration::from_millis(100);
const MAX_EVIDENCE_AGE: Duration = Duration::from_millis(400);
const PLACEMENT_SETTLE: Duration = Duration::from_millis(600);

#[derive(Clone)]
pub(super) struct Evidence {
    observed_at: Instant,
    pub window: Option<TrackedWindow>,
    pub geometry_since: Instant,
}

impl Evidence {
    fn observe(previous: Option<Self>, window: Option<TrackedWindow>, now: Instant) -> Self {
        let geometry_since = previous
            .filter(|value| {
                value.window == window && now.duration_since(value.observed_at) <= MAX_EVIDENCE_AGE
            })
            .map_or(now, |value| value.geometry_since);
        Self {
            observed_at: now,
            window,
            geometry_since,
        }
    }

    pub(super) fn placement(&self) -> Option<TrackedWindow> {
        (self.observed_at.duration_since(self.geometry_since) >= PLACEMENT_SETTLE)
            .then(|| self.window.clone())
            .flatten()
    }
}

pub(super) struct Lease {
    pub generation: u64,
    latest: Arc<Mutex<Option<Evidence>>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Lease {
    pub(super) fn start(
        adapter: Arc<NiriCapture>,
        selected: Selection,
        service: Arc<Service>,
        generation: u64,
    ) -> io::Result<Self> {
        let latest = Arc::new(Mutex::new(Some(Evidence::observe(
            None,
            None,
            Instant::now(),
        ))));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_latest = Arc::clone(&latest);
        let thread_stop = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("voidview-niri-cast".into())
            .spawn(move || {
                while !thread_stop.load(Ordering::Acquire) && service.is_active(generation) {
                    let observed_at = Instant::now();
                    let evidence = adapter.verify(&selected);
                    let mut latest = thread_latest.lock().unwrap_or_else(PoisonError::into_inner);
                    let previous = latest.take();
                    match evidence {
                        Ok(Some(evidence)) => {
                            let window = evidence.placement.filter(|_| evidence.focused);
                            *latest = Some(Evidence::observe(previous, window, observed_at));
                        }
                        // A broken IPC lease can no longer vouch for the source.
                        Ok(None) | Err(_) => {
                            drop(latest);
                            if !thread_stop.load(Ordering::Acquire) {
                                service.source_lost(generation);
                            }
                            break;
                        }
                    }
                    drop(latest);
                    thread::park_timeout(POLL);
                }
            })?;
        Ok(Self {
            generation,
            latest,
            stop,
            worker: Some(worker),
        })
    }

    pub(super) fn current(&self) -> Option<Evidence> {
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .filter(|evidence| evidence.observed_at.elapsed() <= MAX_EVIDENCE_AGE)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use capture::{LogicalRect, OutputInfo, Scale120};

    use super::*;

    #[test]
    fn placement_waits_for_stable_evidence_and_resets_after_focus_or_gaps() {
        let window = TrackedWindow {
            hyprland_address: None,
            foreign_toplevel: None,
            x11_identity: None,
            logical_rect: LogicalRect::new(0, 0, 800, 600),
            output: OutputInfo {
                name: "test".into(),
                logical_rect: LogicalRect::new(0, 0, 800, 600),
                scale: Scale120::ONE,
            },
            fullscreen: true,
            floating: true,
        };
        let start = Instant::now();
        let initial = Evidence::observe(None, Some(window.clone()), start);
        assert!(initial.placement().is_none());
        let next = Evidence::observe(Some(initial), Some(window.clone()), start + POLL * 3);
        assert!(next.placement().is_none());
        let stable = Evidence::observe(Some(next), Some(window.clone()), start + PLACEMENT_SETTLE);
        assert_eq!(stable.placement(), Some(window.clone()));
        let gap = Evidence::observe(
            Some(stable.clone()),
            Some(window.clone()),
            stable.observed_at + MAX_EVIDENCE_AGE + POLL,
        );
        assert!(gap.placement().is_none());
        let blurred = Evidence::observe(Some(stable), None, start + PLACEMENT_SETTLE + POLL);
        let refocused = Evidence::observe(
            Some(blurred),
            Some(window),
            start + PLACEMENT_SETTLE + POLL * 2,
        );
        assert!(refocused.placement().is_none());
    }
}
