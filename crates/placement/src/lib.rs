//! Game window tracking and `FrameGeometry`-driven overlay placement.
#![cfg(any(target_os = "linux", windows))]

use capture::{LogicalRect, OutputInfo};

#[cfg(all(target_os = "linux", feature = "live-checks"))]
pub mod check;
pub mod coordinator;
#[cfg(target_os = "linux")]
pub mod hypr;
#[cfg(target_os = "linux")]
pub mod markers;
#[cfg(target_os = "linux")]
pub mod tracker;

pub use coordinator::{OverlayCoordinator, PlacementMismatch};
#[cfg(target_os = "linux")]
pub use hypr::{
    DesktopMatch, GameMatch, HyprMonitorInfo, HyprWindow, HyprWorkspace, TrackTarget, TrackerError,
    find_game_window, normalize_class, parse_monitors, parse_windows, resolve_tracked_window,
};
#[cfg(target_os = "linux")]
pub use markers::{
    Corner, MarkerHit, MarkerKind, MarkerSpec, OffsetStats, build_markers, draw_markers,
    measure_marker, summarize_offsets,
};
#[cfg(target_os = "linux")]
pub use tracker::{
    HyprlandTracker, MAX_EVENT_LINE_BYTES, TrackerOptions, event_socket_for_ipc, is_placement_event,
};

/// Position of the game client and the output it occupies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackedWindow {
    #[cfg(target_os = "linux")]
    pub hyprland_address: Option<u64>,
    #[cfg(target_os = "linux")]
    pub foreign_toplevel: Option<std::sync::Arc<str>>,
    #[cfg(target_os = "linux")]
    pub x11_identity: Option<(u32, Option<u32>)>,
    #[cfg(windows)]
    pub win32_identity: (capture::WindowHandle, Option<u32>),
    pub logical_rect: LogicalRect,
    pub output: OutputInfo,
    pub fullscreen: bool,
    pub floating: bool,
}

/// Changes to the tracked game window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrackerEvent {
    Tracked(TrackedWindow),
    Gone,
}

#[cfg(target_os = "linux")]
impl TrackedWindow {
    pub fn from_x11(window: capture::GameWindow) -> Option<Self> {
        let capture::WindowHandle::X11 { window: xid } = window.handle else {
            return None;
        };
        Some(Self {
            hyprland_address: None,
            foreign_toplevel: None,
            x11_identity: Some((xid, window.pid)),
            logical_rect: window.logical_rect,
            output: window.output,
            fullscreen: window.fullscreen,
            floating: !window.fullscreen,
        })
    }

    pub fn matches_x11(&self, geometry: &capture::FrameGeometry) -> bool {
        self.x11_identity.is_some()
            && self.x11_identity == geometry.x11_window()
            && self.logical_rect == geometry.window_logical_rect()
            && self.output == *geometry.output()
    }
}

#[cfg(windows)]
impl From<capture::GameWindow> for TrackedWindow {
    fn from(window: capture::GameWindow) -> Self {
        Self {
            win32_identity: (window.handle, window.pid),
            logical_rect: window.logical_rect,
            output: window.output,
            fullscreen: window.fullscreen,
            floating: !window.fullscreen,
        }
    }
}
