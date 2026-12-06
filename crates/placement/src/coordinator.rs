//! Overlay lifecycle and `FrameGeometry`-driven placement coordinator.

use capture::FrameGeometry;
use overlay::{
    OverlaySurface, Placement, PlacementError, SurfaceConfig, SurfaceError, SurfaceEvent,
    SurfaceKind, SurfaceTarget,
};
use thiserror::Error;

use crate::{TrackedWindow, TrackerEvent};

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PlacementMismatch {
    #[error("captured frame is on output {frame:?} while overlay surface is on {surface:?}")]
    OutputChanged { surface: String, frame: String },
    #[error(transparent)]
    Placement(#[from] PlacementError),
}

/// Coordinates an [`OverlaySurface`] with game-window tracking and captured
/// [`FrameGeometry`]:
/// - derives [`Placement`] solely from [`FrameGeometry`] and the configured surface output;
/// - remaps the surface when the game moves to another output (or the output rect changes);
/// - unmaps immediately when idle, when the game is [`TrackerEvent::Gone`], or on `OutputGone`.
#[derive(Debug, Default)]
pub struct OverlayCoordinator {
    tracked: Option<TrackedWindow>,
    frame: Option<FrameGeometry>,
    idle: bool,
    mapped_output: Option<String>,
    mapped_logical: Option<capture::LogicalRect>,
    config: Option<SurfaceConfig>,
    frame_ready: bool,
}

impl OverlayCoordinator {
    /// Starts idle (unmapped).
    pub fn new() -> Self {
        Self {
            idle: true,
            ..Self::default()
        }
    }

    pub fn is_mapped(&self) -> bool {
        self.mapped_output.is_some()
    }

    pub fn is_ready(&self) -> bool {
        self.frame_ready && self.config.is_some() && self.mapped_output.is_some()
    }

    pub fn tracked(&self) -> Option<&TrackedWindow> {
        self.tracked.as_ref()
    }

    pub fn config(&self) -> Option<&SurfaceConfig> {
        self.config.as_ref()
    }

    pub fn mapped_output(&self) -> Option<&str> {
        self.mapped_output.as_deref()
    }

    /// Transitions between idle (unmapped) and active (mapped on the tracked output when known).
    pub fn set_idle(
        &mut self,
        idle: bool,
        surface: &mut impl OverlaySurface,
    ) -> Result<(), SurfaceError> {
        self.idle = idle;
        if idle {
            self.unmap_surface(surface);
            return Ok(());
        }
        if self.mapped_output.is_none()
            && let Some(win) = self.tracked.clone()
        {
            self.map_on_tracked(&win, surface)?;
        }
        Ok(())
    }

    /// Applies a tracker event, remapping on output change or unmapping on `Gone`.
    pub fn apply_tracker(
        &mut self,
        event: TrackerEvent,
        surface: &mut impl OverlaySurface,
    ) -> Result<(), SurfaceError> {
        match event {
            TrackerEvent::Gone => {
                self.tracked = None;
                self.unmap_surface(surface);
                Ok(())
            }
            TrackerEvent::Tracked(win) => {
                let rect = surface_rect(&win, surface.kind());
                let mut changed = self.mapped_output.as_deref() != Some(win.output.name.as_str())
                    || self.mapped_logical != Some(rect);
                if uses_client_rect(surface.kind()) && self.tracked.as_ref() != Some(&win) {
                    changed = true;
                }
                let needs_remap = !self.idle && changed;
                self.tracked = Some(win.clone());
                if needs_remap {
                    self.map_on_tracked(&win, surface)?;
                }
                Ok(())
            }
        }
    }

    /// Reconciles `tracked` from a polled snapshot (`tracker.current()`), ensuring the
    /// coordinator is never left stale or `None` if channel events were drained elsewhere.
    pub fn sync_from_current(
        &mut self,
        current: Option<TrackedWindow>,
        surface: &mut impl OverlaySurface,
    ) -> Result<(), SurfaceError> {
        if self.tracked != current {
            let ev = match current {
                Some(win) => TrackerEvent::Tracked(win),
                None => TrackerEvent::Gone,
            };
            self.apply_tracker(ev, surface)?;
        }
        Ok(())
    }

    /// Updates the captured frame geometry that [`Self::placement`] derives from.
    pub fn set_frame_geometry(&mut self, geometry: FrameGeometry) {
        self.frame = Some(geometry);
    }

    pub fn frame_geometry(&self) -> Option<&FrameGeometry> {
        self.frame.as_ref()
    }

    /// Discards evidence captured for a different game window.
    pub fn clear_frame_geometry(&mut self) {
        self.frame = None;
    }

    /// Feeds surface events returned by [`OverlaySurface::wait`].
    pub fn handle_surface_events(
        &mut self,
        events: &[SurfaceEvent],
        surface: &mut impl OverlaySurface,
    ) {
        for event in events {
            match event {
                SurfaceEvent::Configured(cfg) => {
                    self.config = Some(cfg.clone());
                    self.frame_ready = true;
                }
                SurfaceEvent::FrameReady => {
                    self.frame_ready = true;
                }
                SurfaceEvent::Closed => {
                    self.mapped_output = None;
                    self.mapped_logical = None;
                    self.config = None;
                    self.frame_ready = false;
                }
                SurfaceEvent::OutputGone => {
                    self.unmap_surface(surface);
                }
            }
        }
    }

    /// Marks a frame as submitted via [`OverlaySurface::present`].
    pub fn mark_presented(&mut self) {
        self.frame_ready = false;
    }

    /// Derives [`Placement`] exclusively from the latest [`FrameGeometry`] and the configured
    /// output surface. Returns `Ok(None)` when idle, unconfigured, or waiting for a capture.
    pub fn placement(&self) -> Result<Option<Placement>, PlacementMismatch> {
        if self.idle {
            return Ok(None);
        }
        let (Some(cfg), Some(frame)) = (&self.config, &self.frame) else {
            return Ok(None);
        };
        if !frame.has_placement() {
            return Ok(None);
        }
        if frame.output().name != cfg.output {
            return Err(PlacementMismatch::OutputChanged {
                surface: cfg.output.clone(),
                frame: frame.output().name.clone(),
            });
        }
        Placement::from_frame(cfg.logical, cfg.scale, frame)
            .map(Some)
            .map_err(PlacementMismatch::Placement)
    }

    /// Whether the tracked window differs from the latest captured [`FrameGeometry`], meaning a
    /// fresh capture is needed before drawing.
    pub fn needs_recapture(&self) -> bool {
        let Some(tracked) = &self.tracked else {
            return false;
        };
        let Some(frame) = &self.frame else {
            return true;
        };
        !frame.has_placement()
            || frame.output() != &tracked.output
            || frame.window_logical_rect() != tracked.logical_rect
    }

    fn map_on_tracked(
        &mut self,
        win: &TrackedWindow,
        surface: &mut impl OverlaySurface,
    ) -> Result<(), SurfaceError> {
        let target = SurfaceTarget {
            output: win.output.name.clone(),
            logical: surface_rect(win, surface.kind()),
        };
        surface.map(&target)?;
        self.mapped_output = Some(win.output.name.clone());
        self.mapped_logical = Some(target.logical);
        self.config = None;
        self.frame_ready = false;
        Ok(())
    }

    fn unmap_surface(&mut self, surface: &mut impl OverlaySurface) {
        if self.mapped_output.is_some() || self.config.is_some() {
            surface.unmap();
        }
        self.mapped_output = None;
        self.mapped_logical = None;
        self.config = None;
        self.frame_ready = false;
    }
}

fn surface_rect(win: &TrackedWindow, kind: SurfaceKind) -> capture::LogicalRect {
    if uses_client_rect(kind) {
        win.logical_rect
    } else {
        win.output.logical_rect
    }
}

fn uses_client_rect(kind: SurfaceKind) -> bool {
    matches!(kind, SurfaceKind::X11 | SurfaceKind::Win32)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use capture::{BufferSize, LogicalRect, OutputInfo, Scale120, SourceKind, Transform};
    use overlay::{FakeSurface, OverlaySurface};

    use super::*;

    fn out(name: &str, rect: LogicalRect, scale: u32) -> OutputInfo {
        OutputInfo {
            name: name.into(),
            logical_rect: rect,
            scale: Scale120::new(scale).unwrap(),
        }
    }

    fn tracked(
        name: &str,
        output_rect: LogicalRect,
        win_rect: LogicalRect,
        scale: u32,
    ) -> TrackedWindow {
        TrackedWindow {
            #[cfg(target_os = "linux")]
            hyprland_address: Some(0x10),
            #[cfg(target_os = "linux")]
            foreign_toplevel: None,
            #[cfg(target_os = "linux")]
            x11_identity: None,
            #[cfg(windows)]
            win32_identity: (capture::WindowHandle::Win32 { hwnd: 0x10 }, Some(1)),
            logical_rect: win_rect,
            output: out(name, output_rect, scale),
            fullscreen: true,
            floating: false,
        }
    }

    fn frame_geom(
        name: &str,
        output_rect: LogicalRect,
        win_rect: LogicalRect,
        buf: (u32, u32),
        scale: u32,
    ) -> FrameGeometry {
        FrameGeometry::new(
            BufferSize::new(buf.0, buf.1),
            win_rect,
            out(name, output_rect, scale),
            Scale120::new(scale).unwrap(),
            Transform::Normal,
            SourceKind::Window,
        )
        .unwrap()
    }

    #[test]
    fn native_surfaces_use_client_pixels_at_negative_desktop_coordinates() {
        let monitor = LogicalRect::new(-2560, -180, 2560, 1440);
        let client = LogicalRect::new(-2112, -96, 1600, 900);
        let window = tracked("DISPLAY2", monitor, client, 120);
        let geometry = frame_geom("DISPLAY2", monitor, client, (1600, 900), 120);
        for kind in [SurfaceKind::Win32, SurfaceKind::X11] {
            let surface = surface_rect(&window, kind);
            let placement = Placement::from_frame(surface, Scale120::ONE, &geometry).unwrap();
            assert_eq!(placement.buffer(), BufferSize::new(1600, 900));
            assert_eq!(
                placement.logical_to_px(-2112.0, -96.0),
                overlay::PxPoint::new(0.0, 0.0)
            );
            assert_eq!(
                placement.logical_to_px(-512.0, 804.0),
                overlay::PxPoint::new(1600.0, 900.0)
            );
        }
    }

    #[test]
    fn maps_on_active_remaps_on_monitor_change_and_unmaps_when_idle_or_gone() {
        let mut surface = FakeSurface::new("DP-1", Scale120::ONE);
        let mut coord = OverlayCoordinator::new();

        let dp1 = LogicalRect::new(0, 0, 2560, 1440);
        let dp2 = LogicalRect::new(2560, 0, 2560, 1440);

        // Idle: tracking the game does not map the surface.
        coord
            .apply_tracker(
                TrackerEvent::Tracked(tracked("DP-1", dp1, dp1, 120)),
                &mut surface,
            )
            .unwrap();
        assert!(!coord.is_mapped());
        assert!(surface.config().is_none());

        // Leaving idle maps onto DP-1.
        coord.set_idle(false, &mut surface).unwrap();
        assert_eq!(coord.mapped_output(), Some("DP-1"));
        let evs = surface.wait(Duration::ZERO).unwrap();
        coord.handle_surface_events(&evs, &mut surface);
        assert!(coord.is_ready());

        // Placement derives strictly from FrameGeometry.
        assert_eq!(coord.placement().unwrap(), None);
        let fg1 = frame_geom(
            "DP-1",
            dp1,
            LogicalRect::new(100, 50, 1280, 720),
            (1280, 720),
            120,
        );
        coord.set_frame_geometry(fg1);
        let p1 = coord.placement().unwrap().expect("placement");
        assert_eq!(p1.game(), LogicalRect::new(100, 50, 1280, 720));

        // Game moves to DP-2: surface remaps to DP-2 and old FrameGeometry is rejected.
        coord
            .apply_tracker(
                TrackerEvent::Tracked(tracked("DP-2", dp2, dp2, 120)),
                &mut surface,
            )
            .unwrap();
        assert_eq!(coord.mapped_output(), Some("DP-2"));
        assert!(coord.needs_recapture());
        let evs = surface.wait(Duration::ZERO).unwrap();
        coord.handle_surface_events(&evs, &mut surface);
        assert!(matches!(
            coord.placement(),
            Err(PlacementMismatch::OutputChanged { .. })
        ));

        let fg2 = frame_geom("DP-2", dp2, dp2, (2560, 1440), 120);
        coord.set_frame_geometry(fg2);
        assert!(!coord.needs_recapture());
        let p2 = coord.placement().unwrap().expect("placement on DP-2");
        assert_eq!(p2.buffer(), BufferSize::new(2560, 1440));

        // Going idle unmaps.
        coord.set_idle(true, &mut surface).unwrap();
        assert!(!coord.is_mapped());
        assert!(surface.config().is_none());

        // Returning active remaps; Gone unmaps.
        coord.set_idle(false, &mut surface).unwrap();
        assert_eq!(coord.mapped_output(), Some("DP-2"));
        coord
            .apply_tracker(TrackerEvent::Gone, &mut surface)
            .unwrap();
        assert!(!coord.is_mapped());
        assert!(surface.config().is_none());

        // Seeding from current snapshot after Gone allows immediate map on set_idle(false).
        coord
            .sync_from_current(Some(tracked("DP-1", dp1, dp1, 120)), &mut surface)
            .unwrap();
        coord.set_idle(false, &mut surface).unwrap();
        assert_eq!(coord.mapped_output(), Some("DP-1"));
    }
}
