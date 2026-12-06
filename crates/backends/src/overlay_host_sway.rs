//! Sway IPC snapshots keep focus checking off the layer-shell dispatch thread.

use std::{
    io,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use capture::matching::Criteria;
use capture_wayland::sway::SwayPlacement;
use overlay::Wake;
use placement::TrackedWindow;

const POLL: Duration = Duration::from_millis(70);
const QUERY_BUDGET: Duration = Duration::from_millis(100);
const MAX_AGE: Duration = Duration::from_millis(200);

type Snapshot = Option<(Instant, TrackedWindow)>;

pub(crate) fn in_sway() -> bool {
    std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none_or(|value| value.is_empty())
        && std::env::var_os("SWAYSOCK").is_some_and(|value| !value.is_empty())
        && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty())
}

pub(super) struct Tracker {
    latest: Arc<Mutex<Snapshot>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Tracker {
    pub(super) fn start(ipc: SwayPlacement, wake: Arc<dyn Wake>) -> io::Result<Self> {
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_latest = Arc::clone(&latest);
        let thread_stop = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("voidview-sway-placement".into())
            .spawn(move || {
                let criteria = Criteria::default();
                while !thread_stop.load(Ordering::Acquire) {
                    let started = Instant::now();
                    let current = ipc
                        .focused_game(&criteria, started + QUERY_BUDGET)
                        .ok()
                        .flatten()
                        .map(|found| TrackedWindow {
                            hyprland_address: None,
                            foreign_toplevel: Some(found.identifier.into()),
                            x11_identity: None,
                            logical_rect: found.placement.logical_rect,
                            output: found.placement.output,
                            fullscreen: found.placement.fullscreen,
                            floating: found.floating,
                        });
                    let mut latest = thread_latest.lock().unwrap_or_else(PoisonError::into_inner);
                    let changed = latest.as_ref().map(|(_, window)| window) != current.as_ref();
                    *latest = current.map(|window| (started, window));
                    drop(latest);
                    if changed {
                        wake.wake();
                    }
                    thread::park_timeout(POLL);
                }
            })?;
        Ok(Self {
            latest,
            stop,
            worker: Some(worker),
        })
    }

    pub(super) fn current(&self) -> Option<TrackedWindow> {
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|(at, _)| at.elapsed() <= MAX_AGE)
            .map(|(_, tracked)| tracked.clone())
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

pub(super) fn matches(geometry: &capture::FrameGeometry, tracked: &TrackedWindow) -> bool {
    geometry.source() == capture::SourceKind::Window
        && geometry.foreign_toplevel().is_some()
        && geometry.foreign_toplevel() == tracked.foreign_toplevel.as_deref()
        && crate::portal::matches_placement(geometry, tracked)
}

#[cfg(test)]
mod tests {
    use capture::{BufferSize, FrameGeometry, LogicalRect, OutputInfo, Scale120};

    use super::*;

    #[test]
    fn exact_window_identity_and_placement_are_both_required() {
        let rect = LogicalRect::new(0, 0, 800, 600);
        let tracked = TrackedWindow {
            hyprland_address: None,
            foreign_toplevel: Some("window-a".into()),
            x11_identity: None,
            logical_rect: rect,
            output: OutputInfo {
                name: "test".into(),
                logical_rect: rect,
                scale: Scale120::ONE,
            },
            fullscreen: true,
            floating: false,
        };
        let size = BufferSize::new(800, 600);
        let geometry = FrameGeometry::new(
            size,
            rect,
            tracked.output.clone(),
            tracked.output.scale,
            capture::Transform::Normal,
            capture::SourceKind::Window,
        )
        .unwrap();
        assert!(!matches(&geometry, &tracked));
        assert!(!matches(
            &geometry.clone().with_foreign_toplevel("window-b"),
            &tracked
        ));
        assert!(matches(
            &geometry.with_foreign_toplevel("window-a"),
            &tracked
        ));
        let unplaced = FrameGeometry::window_pixels(size)
            .unwrap()
            .with_foreign_toplevel("window-a");
        assert!(!matches(&unplaced, &tracked));
    }
}
