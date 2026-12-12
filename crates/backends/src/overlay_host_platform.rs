//! Compositor startup and native window identity for the shared host.

#[cfg(target_os = "linux")]
use super::{AutomaticViews, Slices, State, unavailable};
use super::{OverlayHost, surface_failure};
use overlay::{OverlaySurface, Wake};
use runtime::{BackendError, CancelToken, overlay::OverlayFeed};
use std::sync::Arc;

#[cfg(target_os = "linux")]
use capture_wayland::HyprlandIpc;
#[cfg(target_os = "linux")]
use overlay::{
    Damage, DrawList, SurfaceConfig, SurfaceError, SurfaceEvent, SurfaceKind, SurfaceTarget,
};
#[cfg(target_os = "linux")]
use overlay_wayland::LayerShellSurface;
#[cfg(windows)]
pub(super) use overlay_windows::Win32Surface as HostSurface;
#[cfg(target_os = "linux")]
use placement::{GameMatch, HyprlandTracker, TrackTarget, TrackedWindow, TrackerOptions};
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
pub(super) enum HostSurface {
    Wayland(Box<LayerShellSurface>),
    X11(Box<x11::X11Surface>),
}

pub(super) fn subscribe(
    surface: Option<&HostSurface>,
    feed: &OverlayFeed,
) -> (Arc<dyn Wake>, runtime::Subscription) {
    let wake = surface.map_or_else(
        || Arc::new(ThreadWake(std::thread::current())) as Arc<dyn Wake>,
        OverlaySurface::waker,
    );
    let subscription = feed.subscribe({
        let wake = Arc::clone(&wake);
        move || wake.wake()
    });
    (wake, subscription)
}

struct ThreadWake(std::thread::Thread);

impl Wake for ThreadWake {
    fn wake(&self) {
        self.0.unpark();
    }
}

#[cfg(target_os = "linux")]
macro_rules! dispatch_surface {
    ($surface:expr, $method:ident($($arg:expr),*)) => {
        match $surface {
            HostSurface::Wayland(surface) => surface.$method($($arg),*),
            HostSurface::X11(surface) => surface.$method($($arg),*),
        }
    };
}

#[cfg(target_os = "linux")]
impl HostSurface {
    pub(super) fn wayland(surface: LayerShellSurface) -> Self {
        Self::Wayland(Box::new(surface))
    }

    pub(super) fn as_wayland(&self) -> Option<&LayerShellSurface> {
        match self {
            Self::Wayland(surface) => Some(surface),
            Self::X11(_) => None,
        }
    }

    pub(super) fn expect_x11_window(&mut self, identity: Option<x11::WindowIdentity>) {
        if let Self::X11(surface) = self {
            surface.expect_window(identity);
        }
    }

    pub(super) fn watch_frame_callback(&mut self, commit: u64) {
        if let Self::Wayland(surface) = self {
            surface.watch_frame_callback(commit);
        }
    }

    pub(super) fn take_watched_frame_callback(&mut self) -> Option<Instant> {
        match self {
            Self::Wayland(surface) => surface.take_watched_frame_callback(),
            Self::X11(_) => None,
        }
    }

    pub(super) fn buffer_count(&self) -> usize {
        dispatch_surface!(self, buffer_count())
    }

    pub(super) fn commits(&self) -> u64 {
        dispatch_surface!(self, commits())
    }
}

#[cfg(target_os = "linux")]
impl OverlaySurface for HostSurface {
    fn kind(&self) -> SurfaceKind {
        dispatch_surface!(self, kind())
    }

    fn map(&mut self, target: &SurfaceTarget) -> Result<(), SurfaceError> {
        dispatch_surface!(self, map(target))
    }

    fn unmap(&mut self) {
        dispatch_surface!(self, unmap());
    }

    fn config(&self) -> Option<&SurfaceConfig> {
        dispatch_surface!(self, config())
    }

    fn waker(&self) -> Arc<dyn Wake> {
        dispatch_surface!(self, waker())
    }

    fn wait(&mut self, timeout: Duration) -> Result<Vec<SurfaceEvent>, SurfaceError> {
        dispatch_surface!(self, wait(timeout))
    }

    fn present(&mut self, list: &DrawList, damage: Damage) -> Result<(), SurfaceError> {
        dispatch_surface!(self, present(list, damage))
    }
}

pub(super) fn overlay_output_matches(
    host: &OverlayHost,
    config: &overlay::SurfaceConfig,
    tracked: &placement::TrackedWindow,
) -> bool {
    #[cfg(target_os = "linux")]
    {
        if tracked.x11_identity.is_some() {
            return config.logical == tracked.logical_rect
                && config.scale == capture::Scale120::ONE;
        }
        (host.portal.is_none() && tracked.foreign_toplevel.is_none())
            || (config.logical == tracked.output.logical_rect
                && config.scale == tracked.output.scale)
    }
    #[cfg(windows)]
    {
        let _ = (host, config, tracked);
        true
    }
}

#[cfg(target_os = "linux")]
pub(super) enum HostTracker {
    Hyprland(HyprlandTracker),
    Sway(crate::overlay_host_sway::Tracker),
    X11(Box<x11::X11Source>),
    Portal(std::sync::Arc<crate::portal::DesktopPortal>),
}

#[cfg(target_os = "linux")]
impl HostTracker {
    pub(super) fn current(&self) -> Option<placement::TrackedWindow> {
        match self {
            Self::Hyprland(tracker) => {
                for _ in tracker.receiver().try_iter() {}
                tracker.current()
            }
            Self::Sway(tracker) => tracker.current(),
            Self::X11(tracker) => tracker
                .foreground()
                .ok()
                .flatten()
                .and_then(placement::TrackedWindow::from_x11),
            Self::Portal(portal) => portal.tracked(),
        }
    }

    pub(super) fn stop(&mut self) {
        if let Self::Hyprland(tracker) = self {
            tracker.stop();
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn start_host(
    cancel: &CancelToken,
) -> Result<(Option<HostSurface>, HostTracker), BackendError> {
    if crate::x11_session::selected() {
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        if crate::x11_session::gamescope() {
            let tracker = x11::X11Source::connect_gamescope().map_err(unavailable)?;
            return Ok((None, HostTracker::X11(Box::new(tracker))));
        }
        let tracker = x11::X11Source::connect().map_err(unavailable)?;
        let surface = x11::X11Surface::connect().map_err(surface_failure)?;
        return Ok((
            Some(HostSurface::X11(Box::new(surface))),
            HostTracker::X11(Box::new(tracker)),
        ));
    }
    let token = cancel.clone();
    let surface = LayerShellSurface::connect_cancellable(move || token.is_cancelled())
        .map_err(surface_failure)?;
    if crate::overlay_host_sway::in_sway() {
        let ipc = capture_wayland::sway::SwayPlacement::from_env().map_err(unavailable)?;
        let tracker =
            crate::overlay_host_sway::Tracker::start(ipc, surface.waker()).map_err(unavailable)?;
        return Ok((
            Some(HostSurface::wayland(surface)),
            HostTracker::Sway(tracker),
        ));
    }
    let ipc = HyprlandIpc::from_env().map_err(unavailable)?;
    let tracker = HyprlandTracker::start(
        ipc,
        TrackTarget::Criteria(GameMatch::default()),
        TrackerOptions::default(),
        Some(surface.waker()),
    )
    .map_err(unavailable)?;
    Ok((
        Some(HostSurface::wayland(surface)),
        HostTracker::Hyprland(tracker),
    ))
}

/// Keep the last X11 evidence through blur while authorizing only the foreground surface.
#[cfg(target_os = "linux")]
pub(super) fn sync_x11_window(
    last: &mut Option<TrackedWindow>,
    tracked: Option<&TrackedWindow>,
    surface: Option<&mut HostSurface>,
    automatic: &mut AutomaticViews,
    state: &mut State,
    slices: &Slices,
) -> bool {
    let identity = tracked.and_then(|window| window.x11_identity);
    if let Some(surface) = surface {
        surface.expect_x11_window(identity);
    }
    let replaced = tracked.is_some_and(|window| {
        last.replace(window.clone())
            .is_some_and(|previous| previous.x11_identity != identity)
    });
    if replaced {
        automatic.clear_window_views(state);
    }
    automatic.validate_x11_evidence(state, slices, last.as_ref());
    replaced
}

#[cfg(target_os = "linux")]
pub(super) fn frame_current(
    host: &OverlayHost,
    tracker: &HostTracker,
    coordinator: &mut placement::OverlayCoordinator,
    surface: &mut HostSurface,
) -> Result<bool, BackendError> {
    let sway = matches!(tracker, HostTracker::Sway(_));
    let x11 = matches!(tracker, HostTracker::X11(_));
    if host.portal.is_none() && !sway && !x11 {
        return Ok(true);
    }
    let current = tracker.current();
    let output_matches = !sway
        || current.as_ref().is_some_and(|tracked| {
            surface
                .as_wayland()
                .into_iter()
                .flat_map(LayerShellSurface::outputs)
                .any(|output| {
                    output.name == tracked.output.name
                        && output.logical == Some(tracked.output.logical_rect)
                        && output.transform == Some(capture::Transform::Normal)
                })
        });
    if coordinator.tracked() != current.as_ref() || !output_matches {
        coordinator
            .sync_from_current(None, surface)
            .map_err(surface_failure)?;
        return Ok(false);
    }
    if coordinator.frame_geometry().is_some_and(|geometry| {
        if let Some(portal) = &host.portal {
            !portal.matches(geometry)
        } else if x11 {
            !current
                .as_ref()
                .is_some_and(|tracked| tracked.matches_x11(geometry))
        } else {
            !current
                .as_ref()
                .is_some_and(|tracked| crate::overlay_host_sway::matches(geometry, tracked))
        }
    }) {
        coordinator.clear_frame_geometry();
    }
    Ok(true)
}

#[cfg(target_os = "linux")]
pub(super) fn start_portal_host(
    cancel: &CancelToken,
    portal: std::sync::Arc<crate::portal::DesktopPortal>,
) -> Result<(Option<HostSurface>, HostTracker), BackendError> {
    let token = cancel.clone();
    let surface = match LayerShellSurface::connect_cancellable(move || token.is_cancelled()) {
        Ok(surface) => Some(surface),
        Err(SurfaceError::Cancelled) => return Err(BackendError::Cancelled),
        Err(_) => None,
    };
    portal.refresh_surface(surface.as_ref());
    Ok((
        surface.map(HostSurface::wayland),
        HostTracker::Portal(portal),
    ))
}

#[cfg(windows)]
pub(super) struct HostTracker;

#[cfg(windows)]
fn foreground_game() -> Option<capture::GameWindow> {
    capture_windows::foreground_game_window().ok().flatten()
}

#[cfg(windows)]
impl HostTracker {
    pub(super) fn current(&self) -> Option<placement::TrackedWindow> {
        foreground_game().map(Into::into)
    }
}

#[cfg(windows)]
pub(super) fn start_host(
    cancel: &CancelToken,
) -> Result<(Option<HostSurface>, HostTracker), BackendError> {
    if cancel.is_cancelled() {
        return Err(BackendError::Cancelled);
    }
    let surface = HostSurface::new(foreground_game).map_err(surface_failure)?;
    Ok((Some(surface), HostTracker))
}

#[cfg(windows)]
pub(super) fn window_identity(tracked: Option<&placement::TrackedWindow>) -> Option<(u64, u32)> {
    match &tracked?.win32_identity {
        (capture::WindowHandle::Win32 { hwnd }, Some(pid)) => Some((*hwnd, *pid)),
        _ => None,
    }
}

#[cfg(any(windows, test))]
pub(super) fn window_replaced(last: &mut Option<(u64, u32)>, current: Option<(u64, u32)>) -> bool {
    if let Some(current) = current {
        return last.replace(current).is_some_and(|last| last != current);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracking_remembers_window_identity_across_blur() {
        let mut last = None;
        assert!(!window_replaced(&mut last, Some((1, 2))));
        assert!(!window_replaced(&mut last, None));
        assert!(!window_replaced(&mut last, Some((1, 2))));
        assert!(!window_replaced(&mut last, None));
        assert!(window_replaced(&mut last, Some((1, 3))));
    }
}
