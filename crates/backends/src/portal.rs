//! A desktop capture selection shared by the reward, kiosk and Riven readers.

use std::ffi::OsStr;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use capture::{
    BackendKind, BufferSize, CaptureBackend, CaptureError, CaptureStatus, Frame, FrameGeometry,
    GameWindow, GameWindowSource, LogicalRect, Scale120, SourceKind, Transform, WindowHandle,
};
use capture_portal::{Pixels, Service, Source};
use placement::TrackedWindow;
use placement_kde::{Evidence, State, Tracker, warframe_media_name};
use runtime::{BackendError, BackendHealth, CancelToken, HealthState};

use crate::{portal_niri::NiriCapture, portal_niri_lease::Lease};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Desktop {
    Kde,
    Gnome,
    Niri,
}

pub(crate) struct DesktopPortal {
    desktop: Desktop,
    service: Arc<Service>,
    authorization: Mutex<()>,
    tracker: Mutex<Option<(u64, Tracker)>>,
    niri: Option<Arc<NiriCapture>>,
    niri_lease: Mutex<Option<Lease>>,
    surface: Mutex<SurfaceOutputs>,
}

#[derive(Default)]
struct SurfaceOutputs {
    outputs: Vec<overlay_wayland::OutputInfo>,
    fractional: bool,
}

impl SurfaceOutputs {
    fn matches(&self, output: &capture::OutputInfo) -> bool {
        self.outputs.iter().any(|out| {
            out.name == output.name
                && out.transform == Some(Transform::Normal)
                && out.logical == Some(output.logical_rect)
                && (self.fractional
                    || u32::try_from(out.scale)
                        .ok()
                        .and_then(|scale| scale.checked_mul(120))
                        == Some(output.scale.get()))
        })
    }
}

impl std::fmt::Debug for DesktopPortal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DesktopPortal")
            .finish_non_exhaustive()
    }
}

impl DesktopPortal {
    pub(crate) fn for_session() -> Option<Arc<Self>> {
        let desktop = portal_desktop(
            std::env::var_os("XDG_CURRENT_DESKTOP").as_deref(),
            std::env::var_os("XDG_SESSION_TYPE").as_deref(),
            std::env::var_os("WAYLAND_DISPLAY").as_deref(),
            std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").as_deref(),
        )?;
        Some(Arc::new(Self::new(desktop)))
    }

    fn new(desktop: Desktop) -> Self {
        let service = match desktop {
            Desktop::Gnome => Service::on_demand(),
            _ => Service::default(),
        };
        Self {
            desktop,
            service: Arc::new(service),
            authorization: Mutex::new(()),
            tracker: Mutex::new(None),
            niri: (desktop == Desktop::Niri)
                .then(NiriCapture::for_session)
                .flatten()
                .map(Arc::new),
            niri_lease: Mutex::new(None),
            surface: Mutex::new(SurfaceOutputs::default()),
        }
    }

    pub(crate) fn authorize(&self, cancel: &CancelToken) -> Result<(), BackendError> {
        let _request = self
            .authorization
            .try_lock()
            .map_err(|_| BackendError::Refused("window selection is already in progress"))?;
        self.stop();
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        if self.desktop == Desktop::Niri
            && !self
                .niri
                .as_ref()
                .is_some_and(|adapter| adapter.supports_cast_identity())
        {
            return Err(BackendError::Refused(
                "niri 26.04 or later is required. Check the niri session's NIRI_SOCKET.",
            ));
        }
        let source_generation = Arc::new(OnceLock::new());
        let niri_selection = OnceLock::new();
        let candidate = if self.desktop == Desktop::Kde {
            self.prepare_tracker(cancel, Arc::clone(&source_generation))
        } else {
            None
        };
        self.service
            .authorize(&|| cancel.is_cancelled(), &|source| {
                let accepted = match self.desktop {
                    Desktop::Kde => is_warframe(source),
                    Desktop::Gnome => crate::portal_gnome::is_mutter_window(
                        source.window,
                        source.media_name.as_deref(),
                    ),
                    Desktop::Niri => self.niri.as_ref().is_some_and(|adapter| {
                        // niri publishes the PipeWire node just before updating its IPC cast list.
                        let deadline = Instant::now() + Duration::from_millis(450);
                        while !cancel.is_cancelled() && Instant::now() < deadline {
                            if let Some(selected) = adapter.select(source.node_id) {
                                return niri_selection.set(selected).is_ok();
                            }
                            std::thread::sleep(Duration::from_millis(25));
                        }
                        false
                    }),
                };
                if !accepted {
                    return false;
                }
                let _ = source_generation.set(source.generation);
                true
            })
            .map_err(|error| {
                if cancel.is_cancelled() {
                    BackendError::Cancelled
                } else {
                    BackendError::Unavailable(error.to_string().into())
                }
            })?;
        let Some(source) = self.service.snapshot() else {
            return Err(BackendError::Refused(
                "window sharing ended. Reconnect in Settings",
            ));
        };
        if cancel.is_cancelled() {
            self.service.source_lost(source.generation);
            return Err(BackendError::Cancelled);
        }
        if let (Some(adapter), Some(selected)) = (&self.niri, niri_selection.into_inner()) {
            if adapter.verify_source(&selected) != Ok(true) {
                self.service.source_lost(source.generation);
                return Err(BackendError::Refused(
                    "could not verify the selected niri window",
                ));
            }
            let lease = match Lease::start(
                Arc::clone(adapter),
                selected,
                Arc::clone(&self.service),
                source.generation,
            ) {
                Ok(lease) => lease,
                Err(_) => {
                    self.service.source_lost(source.generation);
                    return Err(BackendError::Refused(
                        "could not track the selected niri window",
                    ));
                }
            };
            let mut slot = self
                .niri_lease
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if cancel.is_cancelled() || !self.service.is_active(source.generation) {
                return Err(BackendError::Cancelled);
            }
            *slot = Some(lease);
            return Ok(());
        }
        let prepared = if let Some((prepared, before)) = candidate
            && let State::Available(after) = prepared.latest()
            && same_selection(&source, &before, &after)
        {
            Some(prepared)
        } else {
            None
        };
        let mut tracker = self.tracker.lock().unwrap_or_else(PoisonError::into_inner);
        if cancel.is_cancelled() || self.generation() != Some(source.generation) {
            return Err(BackendError::Cancelled);
        }
        *tracker = prepared.map(|tracker| (source.generation, tracker));
        Ok(())
    }

    fn prepare_tracker(
        &self,
        cancel: &CancelToken,
        generation: Arc<OnceLock<u64>>,
    ) -> Option<(Tracker, Arc<Evidence>)> {
        let service = Arc::clone(&self.service);
        let cancelled = cancel.clone();
        let tracker = Tracker::start_warframe(move || {
            !cancelled.is_cancelled()
                && generation
                    .get()
                    .is_none_or(|&generation| service.is_active(generation))
        })
        .ok()?;
        // Establish a unique KWin window before the picker can select an app with
        // more than one candidate. A missing candidate only affects placement.
        let deadline = Instant::now() + Duration::from_millis(1200);
        while !cancel.is_cancelled() && Instant::now() < deadline {
            match tracker.latest() {
                State::Available(evidence) => return Some((tracker, evidence)),
                State::Pending => std::thread::sleep(Duration::from_millis(15)),
                _ => break,
            }
        }
        None
    }

    pub(crate) fn stop(&self) {
        self.service.stop();
        let lease = self
            .niri_lease
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(lease);
        let tracked = self
            .tracker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((_, mut tracker)) = tracked {
            tracker.stop();
        }
    }

    pub(crate) fn generation(&self) -> Option<u64> {
        let generation = self.service.snapshot()?.generation;
        if self.desktop == Desktop::Niri && self.niri_evidence(generation).is_none() {
            return None;
        }
        Some(generation)
    }

    fn niri_evidence(&self, generation: u64) -> Option<crate::portal_niri_lease::Evidence> {
        let lease = self
            .niri_lease
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let lease = lease
            .as_ref()
            .filter(|lease| lease.generation == generation)?;
        lease.current()
    }

    fn kde_evidence(&self, generation: u64) -> Option<Arc<Evidence>> {
        if self.generation() != Some(generation) {
            return None;
        }
        let tracker = self.tracker.lock().unwrap_or_else(PoisonError::into_inner);
        let (bound, tracker) = tracker.as_ref()?;
        if *bound != generation {
            return None;
        }
        match tracker.latest() {
            State::Available(evidence) => Some(evidence),
            _ => None,
        }
    }

    pub(crate) fn tracked(&self) -> Option<TrackedWindow> {
        self.placement(self.generation()?)
            .filter(|evidence| evidence.focused)
            .map(|evidence| evidence.window)
    }

    pub(crate) fn matches(&self, geometry: &FrameGeometry) -> bool {
        geometry
            .portal_generation()
            .filter(|&generation| self.generation() == Some(generation))
            .and_then(|generation| self.placement(generation))
            .is_some_and(|placement| {
                geometry.portal_placement_since() == Some(placement.geometry_since)
                    && matches_placement(geometry, &placement.window)
            })
    }

    fn placement(&self, generation: u64) -> Option<PlacementEvidence> {
        let placement = match self.desktop {
            Desktop::Kde => {
                let evidence = self.kde_evidence(generation)?;
                PlacementEvidence {
                    window: tracked_window(&evidence)?,
                    focused: evidence.window.active && !evidence.window.minimized,
                    geometry_since: evidence.geometry_since,
                    pixels_since: evidence.pixels_since,
                }
            }
            Desktop::Niri => {
                let evidence = self.niri_evidence(generation)?;
                PlacementEvidence {
                    window: evidence.placement()?,
                    focused: true,
                    geometry_since: evidence.geometry_since,
                    pixels_since: evidence.geometry_since,
                }
            }
            Desktop::Gnome => return None,
        };
        let surface = self.surface.lock().unwrap_or_else(PoisonError::into_inner);
        surface
            .matches(&placement.window.output)
            .then_some(placement)
    }

    pub(crate) fn refresh_surface(&self, surface: Option<&overlay_wayland::LayerShellSurface>) {
        let mut current = self.surface.lock().unwrap_or_else(PoisonError::into_inner);
        *current = surface.map_or_else(SurfaceOutputs::default, |surface| SurfaceOutputs {
            outputs: surface.outputs(),
            fractional: surface.capabilities().fractional_scale,
        });
    }

    pub(crate) fn health(&self) -> BackendHealth {
        if self.desktop == Desktop::Niri && self.niri.is_none() {
            return BackendHealth::new(
                HealthState::Failed,
                "Window capture requires niri 26.04 or later and the session's NIRI_SOCKET.",
            );
        }
        match self.service.status() {
            CaptureStatus::Available => self.connected_health(),
            CaptureStatus::Degraded(message) => BackendHealth::new(HealthState::Degraded, message),
            CaptureStatus::Unavailable(message) => BackendHealth::new(HealthState::Failed, message),
        }
    }

    fn connected_health(&self) -> BackendHealth {
        let Some(generation) = self.generation() else {
            return BackendHealth::new(
                HealthState::Failed,
                "Window sharing ended. Reconnect in Settings.",
            );
        };
        if self.desktop == Desktop::Gnome {
            return BackendHealth::new(
                HealthState::Degraded,
                "The selected GNOME window is ready for Scan Screen. Return to the game and move or scroll once if the screen is still. Automatic overlays are unavailable.",
            );
        }
        let Some(placement) = self.placement(generation) else {
            let message = if self.desktop == Desktop::Niri {
                "Warframe is shared. Scan Screen works. Overlays require a focused, borderless floating window filling one display with verified placement."
            } else {
                "Warframe is shared. For overlays, use a borderless window on one display and reconnect in Settings."
            };
            return BackendHealth::new(HealthState::Degraded, message);
        };
        if self
            .service
            .frame(generation, Duration::ZERO)
            .is_ok_and(|pixels| {
                pixels.captured_at >= placement.pixels_since
                    && frame_geometry(
                        pixels.size,
                        Some((&placement.window, placement.geometry_since)),
                        generation,
                    )
                    .is_ok_and(|geometry| geometry.has_placement())
            })
        {
            BackendHealth::new(HealthState::Ready, "Warframe window sharing is connected.")
        } else {
            BackendHealth::new(
                HealthState::Degraded,
                "Warframe is shared. Return to the game and interact to refresh the frame for overlay placement.",
            )
        }
    }

    pub(crate) fn manual_only(&self) -> bool {
        self.desktop == Desktop::Gnome
    }

    pub(crate) fn capture_scan(
        self: &Arc<Self>,
        timeout: Duration,
        permit: crate::screen::ScanPermit,
    ) -> Result<Frame, CaptureError> {
        let generation = self.generation().ok_or(CaptureError::PermissionDenied(
            "connect the Warframe window in Settings",
        ))?;
        let pixels = self.service.frame_guarded(generation, timeout, permit)?;
        PortalBackend(Arc::clone(self)).finish_frame(generation, pixels)
    }

    pub(crate) fn adapters(self: &Arc<Self>) -> (PortalBackend, PortalWindow) {
        (
            PortalBackend(Arc::clone(self)),
            PortalWindow(Arc::clone(self)),
        )
    }
}

fn portal_desktop(
    desktop: Option<&OsStr>,
    session: Option<&OsStr>,
    display: Option<&OsStr>,
    hyprland: Option<&OsStr>,
) -> Option<Desktop> {
    if hyprland.is_some_and(|signature| !signature.is_empty())
        || display.is_none_or(OsStr::is_empty)
        || session.is_some_and(|session| session != "wayland")
    {
        return None;
    }
    let desktop = desktop?.to_str()?;
    // niri may also include GNOME for desktop integration. Prefer the compositor name.
    let names = || desktop.split(':');
    if names().any(|name| name.eq_ignore_ascii_case("KDE")) {
        Some(Desktop::Kde)
    } else if names().any(|name| name.eq_ignore_ascii_case("niri")) {
        Some(Desktop::Niri)
    } else if names().any(|name| name.eq_ignore_ascii_case("GNOME")) {
        Some(Desktop::Gnome)
    } else {
        None
    }
}

fn is_warframe(source: &Source) -> bool {
    source
        .media_name
        .as_deref()
        .is_some_and(warframe_media_name)
}

fn same_selection(source: &Source, before: &Evidence, after: &Evidence) -> bool {
    let before = &before.window;
    let after = &after.window;
    before.uuid == after.uuid
        && before.desktop_file_name == after.desktop_file_name
        && source.media_name.as_deref().is_some_and(|name| {
            name.eq_ignore_ascii_case(&format!("kwin-screencast-{}", after.desktop_file_name))
        })
}

pub(crate) fn matches_placement(geometry: &FrameGeometry, tracked: &TrackedWindow) -> bool {
    geometry.has_placement()
        && geometry.window_logical_rect() == tracked.logical_rect
        && geometry.output() == &tracked.output
}

fn tracked_window(evidence: &Evidence) -> Option<TrackedWindow> {
    let window = &evidence.window;
    let rect = |rect: &placement_kde::Rect| {
        let x = i32::try_from(rect.x as i64).ok()?;
        let y = i32::try_from(rect.y as i64).ok()?;
        let width = u32::try_from(rect.width as i64).ok()?;
        let height = u32::try_from(rect.height as i64).ok()?;
        let logical = LogicalRect::new(x, y, width, height);
        (!logical.is_empty()
            && rect.x == f64::from(x)
            && rect.y == f64::from(y)
            && rect.width == f64::from(width)
            && rect.height == f64::from(height))
        .then_some(logical)
    };
    let logical_rect = rect(&window.client)?;
    let output_rect = rect(&window.output.geometry)?;
    let scale = Scale120::from_f64(window.output.scale)?;
    // KWin versions have used either client bounds or frame bounds for a cast.
    // The mapping is exact when these bounds agree and the window fits one output.
    if window.popup
        || rect(&window.frame)? != logical_rect
        || logical_rect.intersect(&output_rect) != Some(logical_rect)
        || window.output.name.is_empty()
        || (window.output.scale - scale.as_f64()).abs() > 0.0001
    {
        return None;
    }
    let fullscreen = logical_rect == output_rect;
    Some(TrackedWindow {
        hyprland_address: None,
        foreign_toplevel: None,
        x11_identity: None,
        logical_rect,
        output: capture::OutputInfo {
            name: window.output.name.clone(),
            logical_rect: output_rect,
            scale,
        },
        fullscreen,
        floating: !fullscreen,
    })
}

/// Capture uses window-relative pixels even if KWin cannot locate the stream on a display.
fn frame_geometry(
    buffer: BufferSize,
    placement: Option<(&TrackedWindow, Instant)>,
    generation: u64,
) -> Result<FrameGeometry, CaptureError> {
    placement
        .and_then(|(window, since)| {
            FrameGeometry::new(
                buffer,
                window.logical_rect,
                window.output.clone(),
                window.output.scale,
                Transform::Normal,
                SourceKind::Window,
            )
            .ok()
            .map(|geometry| geometry.with_portal_placement_since(since))
        })
        .map_or_else(|| FrameGeometry::window_pixels(buffer), Ok)
        .map(|geometry| geometry.with_portal_generation(generation))
        .map_err(CaptureError::GeometryMismatch)
}

pub(crate) struct PortalWindow(Arc<DesktopPortal>);

impl GameWindowSource for PortalWindow {
    fn find(&mut self) -> Result<Option<GameWindow>, CaptureError> {
        let Some(generation) = self.0.generation() else {
            return Err(CaptureError::PermissionDenied(
                "connect the Warframe window in Settings",
            ));
        };
        let pixels = FrameGeometry::window_pixels(BufferSize::new(1, 1))
            .map_err(CaptureError::GeometryMismatch)?;
        Ok(Some(GameWindow {
            handle: WindowHandle::Portal { generation },
            app_id: String::new(),
            title: String::new(),
            pid: None,
            logical_rect: pixels.window_logical_rect(),
            output: pixels.output().clone(),
            fullscreen: false,
        }))
    }
}

struct PlacementEvidence {
    window: TrackedWindow,
    focused: bool,
    geometry_since: Instant,
    pixels_since: Instant,
}

pub(crate) struct PortalBackend(Arc<DesktopPortal>);

impl CaptureBackend for PortalBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Portal
    }

    fn status(&self) -> CaptureStatus {
        self.0.service.status()
    }

    fn capture(&mut self, window: &GameWindow, timeout: Duration) -> Result<Frame, CaptureError> {
        let WindowHandle::Portal { generation } = window.handle else {
            return Err(CaptureError::SourceLost);
        };
        if self.0.generation() != Some(generation) {
            return Err(CaptureError::SourceLost);
        }
        if self.0.manual_only() {
            return Err(CaptureError::Unsupported(
                "GNOME window sharing supports manual Scan Screen",
            ));
        }
        let pixels = self.0.service.frame(generation, timeout)?;
        self.finish_frame(generation, pixels)
    }

    fn release(&mut self) {
        // Settings owns the selected stream. Individual readers release their borrow.
    }
}

impl PortalBackend {
    fn finish_frame(&self, generation: u64, pixels: Pixels) -> Result<Frame, CaptureError> {
        let Pixels {
            size,
            layout,
            stride,
            data,
            sequence,
            captured_at,
        } = pixels;
        let placement = self
            .0
            .placement(generation)
            .filter(|evidence| captured_at >= evidence.pixels_since);
        if self.0.generation() != Some(generation) {
            return Err(CaptureError::SourceLost);
        }
        let geometry = frame_geometry(
            size,
            placement
                .as_ref()
                .map(|evidence| (&evidence.window, evidence.geometry_since)),
            generation,
        )?;
        Frame::new(
            geometry,
            layout,
            stride,
            data,
            sequence,
            captured_at,
            self.kind(),
        )
        .map_err(|_| CaptureError::Backend("the shared window frame was incomplete".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use placement_kde::{Output, Rect, Window};

    fn evidence() -> Evidence {
        let client = Rect {
            x: -1280.0,
            y: 0.0,
            width: 1280.0,
            height: 720.0,
        };
        let now = Instant::now();
        Evidence {
            window: Window {
                uuid: "fixture".into(),
                desktop_file_name: "warframe.x64.exe".into(),
                app_id: "warframe.x64.exe".into(),
                client: client.clone(),
                frame: client.clone(),
                output: Output {
                    name: "DP-2".into(),
                    geometry: client,
                    scale: 1.5,
                },
                active: true,
                minimized: false,
                popup: false,
            },
            observed_at: now,
            geometry_since: now,
            pixels_since: now,
        }
    }

    #[test]
    fn portal_selection_respects_desktop_and_keeps_hyprland_and_sway_direct() {
        let plasma = Some(OsStr::new("KDE:Plasma"));
        let display = Some(OsStr::new("wayland-1"));
        assert_eq!(
            portal_desktop(plasma, Some(OsStr::new("wayland")), display, None),
            Some(Desktop::Kde)
        );
        assert_eq!(
            portal_desktop(plasma, Some(OsStr::new("x11")), display, None),
            None
        );
        assert_eq!(
            portal_desktop(plasma, None, display, Some(OsStr::new("hyprland"))),
            None
        );
        assert_eq!(
            portal_desktop(Some(OsStr::new("GNOME:GNOME-Classic")), None, display, None),
            Some(Desktop::Gnome)
        );
        assert_eq!(
            portal_desktop(Some(OsStr::new("niri:GNOME")), None, display, None),
            Some(Desktop::Niri)
        );
        assert_eq!(
            portal_desktop(Some(OsStr::new("sway")), None, display, None),
            None
        );
    }

    #[test]
    fn gnome_automatic_read_is_rejected_at_the_screen_boundary() {
        let screen = crate::screen::Screen::portal(Arc::new(DesktopPortal::new(Desktop::Gnome)));
        assert!(matches!(
            screen.grab(Duration::ZERO),
            Err(CaptureError::Unsupported(_))
        ));
        assert!(matches!(
            screen.grab_for_scan_unless(
                Duration::ZERO,
                Some(&(Arc::new(|| true) as crate::screen::ScanPermit)),
                || false
            ),
            Some(Err(CaptureError::PermissionDenied(_)))
        ));
    }

    #[test]
    fn placement_is_bound_to_the_same_game_window_across_selection() {
        let before = evidence();
        let mut after = before.clone();
        let source = Source {
            generation: 1,
            media_name: Some("kwin-screencast-Warframe.x64.exe".into()),
            node_id: 1,
            window: true,
        };
        assert!(same_selection(&source, &before, &after));
        after.window.uuid = "replacement".into();
        assert!(!same_selection(&source, &before, &after));
        let other_game_window = Source {
            media_name: Some("kwin-screencast-steam_app_230410".into()),
            ..source
        };
        assert!(!same_selection(&other_game_window, &before, &before));
        assert!(!is_warframe(&Source {
            media_name: Some("kwin-screencast-org.kde.konsole".into()),
            ..other_game_window
        }));
    }

    #[test]
    fn placement_requires_matching_scale_output_and_capture_dimensions() {
        let evidence = evidence();
        let tracked = tracked_window(&evidence).unwrap();
        let mut surface = SurfaceOutputs {
            outputs: vec![overlay_wayland::OutputInfo {
                name: "DP-2".into(),
                logical: Some(tracked.output.logical_rect),
                scale: 2,
                transform: Some(Transform::Normal),
            }],
            fractional: true,
        };
        assert!(surface.matches(&tracked.output));
        surface.fractional = false;
        assert!(!surface.matches(&tracked.output));
        surface.fractional = true;
        surface.outputs[0].transform = Some(Transform::R90);
        assert!(!surface.matches(&tracked.output));

        let place = Some((&tracked, evidence.geometry_since));
        let verified = frame_geometry(BufferSize::new(1920, 1080), place, 7).unwrap();
        assert!(matches_placement(&verified, &tracked));
        assert_eq!(verified.portal_generation(), Some(7));
        assert_eq!(
            verified.portal_placement_since(),
            Some(evidence.geometry_since)
        );

        let during_resize = frame_geometry(BufferSize::new(1280, 720), place, 7).unwrap();
        assert!(!matches_placement(&during_resize, &tracked));
        assert_eq!(during_resize.buffer_px(), BufferSize::new(1280, 720));
        assert_eq!(during_resize.portal_generation(), Some(7));
        assert_eq!(during_resize.portal_placement_since(), None);
        assert_eq!(during_resize.source(), SourceKind::Window);
    }

    #[test]
    fn decorated_or_spanning_windows_have_no_verified_mapping() {
        let mut evidence = evidence();
        evidence.window.frame.height += 24.0;
        assert!(tracked_window(&evidence).is_none());
        evidence.window.frame = evidence.window.client.clone();
        evidence.window.output.geometry.width -= 1.0;
        assert!(tracked_window(&evidence).is_none());
    }
}
