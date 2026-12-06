//! Wayland capture backend; each worker owns one session, reused across captures and released between bursts.

use std::fs::File;
use std::sync::Arc;
use std::time::{Duration, Instant};

use capture::{
    BackendKind, BufferSize, CaptureBackend, CaptureError, CaptureStatus, Frame, FrameGeometry,
    GameWindow, GeometryError, PixelLayout, SourceKind, Transform, WindowHandle,
};
use wayland_client::Connection;

use crate::wl::{self, FailReason, FrameOutcome, Session, ShmBuffer, Wl, backend_error};

const PERMISSION_PENDING: &str =
    "screen capture is waiting for permission or was denied (ecosystem:enforce_permissions)";

/// Which source a session captures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SourcePreference {
    /// The game's toplevel, the monitor when that is not possible.
    #[default]
    Auto,
    /// Only the resolved game toplevel; never request a monitor source.
    ToplevelOnly,
    /// Always the monitor (the live check's positive control).
    OutputOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub source: SourcePreference,
    /// How long [`CaptureBackend::status`] reports `Degraded` after a failure. Defaults to 5 s.
    pub failure_cooldown: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            source: SourcePreference::Auto,
            failure_cooldown: Duration::from_secs(5),
        }
    }
}

/// How long the last successful frame took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureTiming {
    /// From the capture request to the compositor's `ready`.
    pub request_to_ready: Duration,
    /// Reading the pixels out of the shm buffer into the frame's storage.
    pub readback: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Toplevel(String),
    Output(String),
}

struct Open {
    session: Session,
    target: Target,
    buffer: Option<ShmBuffer>,
    layout: PixelLayout,
    /// The constraint generation the buffer was built from.
    built_generation: u32,
    frames: u64,
    consecutive_failures: u8,
}

/// `Some(true)` when screen capture needs the user's consent right now.
type PermissionHint = Box<dyn Fn() -> bool + Send>;

pub struct ImageCopyCapture {
    unplaced_window_pixels: bool,
    wl: Wl,
    options: Options,
    permission_hint: Option<PermissionHint>,
    open: Option<Open>,
    /// The shm file, kept across sessions and resizes (with its size).
    memfd: Option<(File, u64)>,
    scratch: Arc<[u8]>,
    sequence: u64,
    last_failure: Option<(Instant, &'static str)>,
    last_timing: Option<CaptureTiming>,
}

/// The first readable opaque format, else the first readable one: Hyprland offers the alpha
/// variant first, and an X byte cannot carry stray alpha.
fn choose_format(offered: &[u32]) -> Option<(u32, PixelLayout)> {
    let readable = || {
        offered
            .iter()
            .filter_map(|&code| PixelLayout::from_wl_shm(code).map(|l| (code, l)))
    };
    readable()
        .find(|(_, l)| !l.has_alpha())
        .or_else(|| readable().next())
}

/// A frame that disagrees with the window is a stale placement and the caller can fix it; what
/// no placement could fix (an absurd size, a transform) is a backend failure.
fn geometry_error(error: GeometryError) -> CaptureError {
    match error {
        GeometryError::ScaleMismatch { .. }
        | GeometryError::OutputMismatch
        | GeometryError::Empty => CaptureError::GeometryMismatch(error),
        GeometryError::TooLarge | GeometryError::UnsupportedTransform(_) => backend_error(error),
    }
}

fn failure_kind(e: &CaptureError) -> Option<&'static str> {
    match e {
        CaptureError::Resized { .. }
        | CaptureError::GeometryMismatch(_)
        | CaptureError::NoGameWindow
        | CaptureError::PermissionDenied(_) => None,
        CaptureError::Unsupported(_) => Some("unsupported"),
        CaptureError::SourceLost => Some("source lost"),
        CaptureError::Timeout => Some("timeout"),
        CaptureError::Backend(_) => Some("backend error"),
    }
}

impl ImageCopyCapture {
    /// Connects to `$WAYLAND_DISPLAY`.
    pub fn connect() -> Result<Self, CaptureError> {
        Ok(Self::new(Wl::connect()?))
    }

    /// On an existing connection (tests hand in a socket pair).
    pub fn from_connection(conn: Connection) -> Result<Self, CaptureError> {
        Ok(Self::new(Wl::from_connection(conn)?))
    }

    fn new(wl: Wl) -> Self {
        Self {
            wl,
            options: Options::default(),
            permission_hint: None,
            unplaced_window_pixels: false,
            open: None,
            memfd: None,
            scratch: Arc::from([]),
            sequence: 0,
            last_failure: None,
            last_timing: None,
        }
    }

    #[must_use]
    pub fn with_options(mut self, options: Options) -> Self {
        self.options = options;
        self
    }

    /// Keep a window frame usable for recognition if its buffer scale cannot be placed.
    #[must_use]
    pub fn with_unplaced_window_pixels(mut self) -> Self {
        self.unplaced_window_pixels = true;
        self
    }

    /// Tells the backend whether the compositor enforces screen-capture permissions (Hyprland's
    /// `ecosystem:enforce_permissions`), so a session that stalls or is stopped before its first
    /// buffer constraints maps to [`CaptureError::PermissionDenied`] instead of
    /// `Timeout`/`SourceLost`.
    #[must_use]
    pub fn with_permission_hint(mut self, hint: impl Fn() -> bool + Send + 'static) -> Self {
        self.permission_hint = Some(Box::new(hint));
        self
    }

    /// Timing of the last successful frame.
    pub fn last_timing(&self) -> Option<CaptureTiming> {
        self.last_timing
    }

    /// Bound versions of the globals the backend uses (`None`: the compositor lacks it).
    pub fn protocol_versions(&self) -> std::collections::BTreeMap<String, Option<u32>> {
        self.wl.versions.clone()
    }

    fn permissions_enforced(&self) -> bool {
        self.permission_hint.as_ref().is_some_and(|hint| hint())
    }

    fn toplevel_path(&self) -> bool {
        self.options.source != SourcePreference::OutputOnly
            && self.wl.globals.toplevel_sources.is_some()
            && self.wl.globals.toplevel_list.is_some()
    }

    fn output_path(&self) -> bool {
        self.wl.globals.output_sources.is_some() && self.wl.has_outputs()
    }

    /// The globals the backend cannot work without, as the names the user needs to hear.
    fn missing_required(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if self.wl.globals.shm.is_none() {
            missing.push(wl::SHM);
        }
        if self.wl.globals.copy_capture.is_none() {
            missing.push(wl::COPY_CAPTURE);
        }
        let toplevel =
            self.wl.globals.toplevel_sources.is_some() && self.wl.globals.toplevel_list.is_some();
        let output = self.output_path();
        if self.options.source == SourcePreference::ToplevelOnly {
            if self.wl.globals.toplevel_list.is_none() {
                missing.push(wl::TOPLEVEL_LIST);
            }
            if self.wl.globals.toplevel_sources.is_none() {
                missing.push(wl::TOPLEVEL_SOURCES);
            }
            return missing;
        }
        // `Auto` needs either path, an output-only backend needs the output one.
        let auto = self.options.source == SourcePreference::Auto;
        if !output && (!auto || !toplevel) {
            if auto {
                if self.wl.globals.toplevel_list.is_none() {
                    missing.push(wl::TOPLEVEL_LIST);
                }
                if self.wl.globals.toplevel_sources.is_none() {
                    missing.push(wl::TOPLEVEL_SOURCES);
                }
            }
            if self.wl.globals.output_sources.is_none() {
                missing.push(wl::OUTPUT_SOURCES);
            } else {
                missing.push("wl_output");
            }
        }
        missing
    }

    fn close(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        if self.wl.broken().is_some() {
            // Nothing can be sent any more; the proxies just go away.
            return;
        }
        if let Some(buffer) = open.buffer {
            buffer.destroy();
        }
        self.wl.close_session(open.session);
    }

    /// Whether the backend's own toplevel list knows `identifier`, after a roundtrip if it
    /// does not at first (the window may be brand new).
    fn resolve_toplevel(
        &mut self,
        identifier: &str,
        deadline: Instant,
    ) -> Result<bool, CaptureError> {
        let known = |wl: &Wl| {
            wl.state
                .toplevels
                .iter()
                .any(|t| t.done && t.identifier == identifier)
        };
        if known(&self.wl) {
            return Ok(true);
        }
        self.wl.sync_toplevels(deadline)?;
        Ok(known(&self.wl))
    }

    fn choose_target(
        &mut self,
        window: &GameWindow,
        deadline: Instant,
    ) -> Result<Target, CaptureError> {
        let WindowHandle::ForeignToplevel { identifier, .. } = &window.handle else {
            return Err(CaptureError::Unsupported("foreign toplevel window handle"));
        };
        if self.toplevel_path() && self.resolve_toplevel(identifier, deadline)? {
            return Ok(Target::Toplevel(identifier.clone()));
        }
        if self.options.source == SourcePreference::ToplevelOnly {
            return Err(CaptureError::SourceLost);
        }
        if self.output_path() && self.wl.output_proxy(&window.output.name).is_some() {
            return Ok(Target::Output(window.output.name.clone()));
        }
        Err(if self.toplevel_path() {
            CaptureError::SourceLost
        } else {
            CaptureError::Unsupported(wl::OUTPUT_SOURCES)
        })
    }

    /// Creates the session for `target` and waits for its first buffer constraints. The session
    /// stays open when the wait times out, so a pending permission prompt is not asked twice.
    fn open_session(&mut self, target: Target) -> Result<(), CaptureError> {
        let session = match &target {
            Target::Toplevel(identifier) => {
                let handle = self
                    .wl
                    .state
                    .toplevels
                    .iter()
                    .find(|t| t.done && &t.identifier == identifier)
                    .map(|t| t.handle.clone())
                    .ok_or(CaptureError::SourceLost)?;
                self.wl.toplevel_session(&handle)?
            }
            Target::Output(name) => {
                let output = self.wl.output_proxy(name).ok_or(CaptureError::SourceLost)?;
                self.wl.output_session(&output)?
            }
        };
        self.open = Some(Open {
            session,
            target,
            buffer: None,
            layout: PixelLayout::Xrgb8888,
            built_generation: 0,
            frames: 0,
            consecutive_failures: 0,
        });
        Ok(())
    }

    fn record_session_failure(&mut self) {
        let should_close = if let Some(open) = self.open.as_mut() {
            open.consecutive_failures = open.consecutive_failures.saturating_add(1);
            open.consecutive_failures >= 2
        } else {
            false
        };
        if should_close {
            self.close();
        }
    }

    /// The error for a session that never reached its first frame: a pending permission prompt
    /// when the compositor enforces them and the failure is a stall, else `otherwise`.
    fn first_frame_error(&self, otherwise: CaptureError) -> CaptureError {
        let stalled = matches!(otherwise, CaptureError::Timeout | CaptureError::SourceLost);
        if stalled && self.permissions_enforced() {
            CaptureError::PermissionDenied(PERMISSION_PENDING)
        } else {
            otherwise
        }
    }

    /// Makes the buffer match the latest constraints. `Some(size)` when an existing buffer was
    /// replaced (the caller reports `Resized`), `None` when nothing changed or this is the first
    /// buffer.
    fn sync_buffer(
        wl: &mut Wl,
        memfd: &mut Option<(File, u64)>,
        open: &mut Open,
    ) -> Result<Option<BufferSize>, CaptureError> {
        let (generation, constraints) = wl
            .constraints(&open.session)
            .ok_or_else(|| backend_error("the session has no buffer constraints"))?;
        let (width, height) = constraints
            .buffer_size
            .filter(|(w, h)| *w > 0 && *h > 0)
            .ok_or_else(|| backend_error("the compositor sent no usable buffer_size"))?;
        let (code, layout) = choose_format(&constraints.shm_formats).ok_or_else(|| {
            backend_error(format_args!(
                "no readable shm format offered (shm: {:#x?}, dmabuf formats: {})",
                constraints.shm_formats,
                constraints.dmabuf_formats.len()
            ))
        })?;
        open.built_generation = generation;
        let same = open
            .buffer
            .as_ref()
            .is_some_and(|b| (b.width, b.height, b.format) == (width, height, code));
        if same {
            return Ok(None);
        }
        let replaced = open.buffer.take();
        let had_buffer = replaced.is_some();
        if let Some(old) = replaced {
            old.destroy();
        }
        open.buffer = Some(wl.shm_buffer(memfd, width, height, code)?);
        open.layout = layout;
        Ok(had_buffer.then(|| BufferSize::new(width, height)))
    }

    fn capture_inner(
        &mut self,
        window: &GameWindow,
        deadline: Instant,
    ) -> Result<Frame, CaptureError> {
        if let Some(e) = self.wl.broken() {
            return Err(e.clone());
        }
        self.wl.pump()?;
        if let Some(&missing) = self.missing_required().first() {
            self.close();
            return Err(CaptureError::Unsupported(missing));
        }
        if let Some(open) = &self.open
            && let Some(err) = self.wl.session_error(&open.session)
        {
            self.close();
            return Err(err);
        }
        let target = match self.choose_target(window, deadline) {
            Ok(target) => target,
            Err(error) => {
                if self.options.source == SourcePreference::ToplevelOnly {
                    self.close();
                }
                return Err(error);
            }
        };

        if let Some(open) = &self.open {
            let stopped = self.wl.stopped(&open.session);
            if stopped || open.target != target {
                let never_configured = open.frames == 0 && open.buffer.is_none();
                self.close();
                if stopped {
                    return Err(if never_configured {
                        self.first_frame_error(CaptureError::SourceLost)
                    } else {
                        CaptureError::SourceLost
                    });
                }
            }
        }
        if self.open.is_none() {
            self.open_session(target)?;
        }

        self.capture_open(window, deadline)
    }

    fn capture_open(
        &mut self,
        window: &GameWindow,
        deadline: Instant,
    ) -> Result<Frame, CaptureError> {
        // The first buffer constraints.
        let Some(open) = self.open.as_ref() else {
            return Err(backend_error("capture session is not open"));
        };
        if open.buffer.is_none() {
            let session = &open.session;
            match self.wl.wait_constraints(session, 0, deadline) {
                Ok(Some(_)) => {}
                Ok(None) => {
                    let err = self.first_frame_error(CaptureError::Timeout);
                    if matches!(err, CaptureError::PermissionDenied(_)) {
                        self.close();
                    }
                    return Err(err);
                }
                Err(CaptureError::SourceLost) => {
                    self.close();
                    return Err(self.first_frame_error(CaptureError::SourceLost));
                }
                Err(e) => {
                    self.close();
                    return Err(e);
                }
            }
        }
        let Some(open) = self.open.as_mut() else {
            return Err(backend_error("capture session is not open"));
        };
        if let Some(buffer) = Self::sync_buffer(&mut self.wl, &mut self.memfd, open)? {
            if let Some(open) = self.open.as_mut() {
                open.consecutive_failures = 0;
            }
            return Err(CaptureError::Resized { buffer });
        }

        let Some(open) = self.open.as_mut() else {
            return Err(backend_error("capture session is not open"));
        };
        let Some(buffer) = open.buffer.as_ref() else {
            return Err(backend_error("capture buffer is not ready"));
        };
        let outcome = match self.wl.capture_frame(&open.session, buffer, deadline) {
            Ok(outcome) => outcome,
            Err(e) => {
                self.close();
                return Err(e);
            }
        };
        match outcome {
            FrameOutcome::Ready {
                transform,
                requested,
                ready,
            } => self.finish_frame(window, transform, requested, ready),
            FrameOutcome::Failed(FailReason::BufferConstraints) => {
                self.handle_constraints_failure(deadline)
            }
            FrameOutcome::Failed(FailReason::Stopped) | FrameOutcome::Stopped => {
                self.close();
                Err(CaptureError::SourceLost)
            }
            FrameOutcome::Failed(FailReason::Unknown) => {
                self.record_session_failure();
                Err(backend_error(
                    "the compositor failed the frame (reason unknown)",
                ))
            }
            FrameOutcome::Failed(FailReason::Other(code)) => {
                self.record_session_failure();
                Err(backend_error(format_args!(
                    "the compositor failed the frame (reason code {code})"
                )))
            }
            FrameOutcome::Timeout => {
                let Some(open) = self.open.as_ref() else {
                    return Err(backend_error("capture session is not open"));
                };
                let err = if open.frames == 0 {
                    self.first_frame_error(CaptureError::Timeout)
                } else {
                    CaptureError::Timeout
                };
                if matches!(err, CaptureError::PermissionDenied(_)) {
                    self.close();
                } else {
                    self.record_session_failure();
                }
                Err(err)
            }
        }
    }

    fn handle_constraints_failure(&mut self, deadline: Instant) -> Result<Frame, CaptureError> {
        let Some(open) = self.open.as_ref() else {
            return Err(backend_error("capture session is not open"));
        };
        let seen = open.built_generation;
        let session = &open.session;
        match self.wl.wait_constraints(session, seen, deadline) {
            Ok(Some(_)) => {}
            Ok(None) => {
                self.record_session_failure();
                return Err(CaptureError::Timeout);
            }
            Err(CaptureError::SourceLost) => {
                self.close();
                return Err(CaptureError::SourceLost);
            }
            Err(e) => {
                self.close();
                return Err(e);
            }
        }
        let Some(open) = self.open.as_mut() else {
            return Err(backend_error("capture session is not open"));
        };
        match Self::sync_buffer(&mut self.wl, &mut self.memfd, open)? {
            Some(buffer) => {
                if let Some(open) = self.open.as_mut() {
                    open.consecutive_failures = 0;
                }
                Err(CaptureError::Resized { buffer })
            }
            // The compositor failed the frame for constraints but re-sent the ones the
            // buffer already matches; the caller retries.
            None => {
                let size = self
                    .open
                    .as_mut()
                    .map(|o| {
                        o.consecutive_failures = 0;
                        o.buffer.as_ref().map_or(BufferSize::new(0, 0), |b| {
                            BufferSize::new(b.width, b.height)
                        })
                    })
                    .unwrap_or_else(|| BufferSize::new(0, 0));
                Err(CaptureError::Resized { buffer: size })
            }
        }
    }

    fn finish_frame(
        &mut self,
        window: &GameWindow,
        raw_transform: u32,
        requested: Instant,
        ready: Instant,
    ) -> Result<Frame, CaptureError> {
        let read_started = Instant::now();
        let Some(open) = self.open.as_mut() else {
            return Err(backend_error("capture session is not open"));
        };
        let Some(buffer) = open.buffer.as_ref() else {
            return Err(backend_error("capture buffer is not ready"));
        };
        let Some((file, _)) = self.memfd.as_ref() else {
            return Err(backend_error("capture buffer has no memfd"));
        };
        if self.scratch.len() != buffer.len() || Arc::get_mut(&mut self.scratch).is_none() {
            self.scratch = std::iter::repeat_n(0, buffer.len()).collect();
        }
        let Some(scratch) = Arc::get_mut(&mut self.scratch) else {
            return Err(backend_error("capture buffer is shared"));
        };
        buffer.read(file, scratch)?;
        let data = Arc::clone(&self.scratch);
        let readback = read_started.elapsed();

        let transform = Transform::from_wl(raw_transform).ok_or_else(|| {
            backend_error(format_args!("unknown wl_output.transform {raw_transform}"))
        })?;
        let size = BufferSize::new(buffer.width, buffer.height);
        let (rect, source) = match open.target {
            Target::Toplevel(_) => (window.logical_rect, SourceKind::Window),
            Target::Output(_) => (window.output.logical_rect, SourceKind::Output),
        };
        let geometry = FrameGeometry::new(
            size,
            rect,
            window.output.clone(),
            window.output.scale,
            transform,
            source,
        )
        .or_else(|error| {
            if self.unplaced_window_pixels
                && source == SourceKind::Window
                && matches!(error, GeometryError::ScaleMismatch { .. })
            {
                FrameGeometry::window_pixels(size)
            } else {
                Err(error)
            }
        })
        .map_err(geometry_error)?;
        let geometry = match &open.target {
            Target::Toplevel(identifier) if self.unplaced_window_pixels => {
                geometry.with_foreign_toplevel(identifier)
            }
            _ => geometry,
        };
        let layout = open.layout;
        let stride = buffer.stride;
        let frame = Frame::new(
            geometry,
            layout,
            stride,
            data,
            self.sequence + 1,
            ready,
            BackendKind::ExtImageCopyCapture,
        )
        .map_err(backend_error)?;
        self.sequence += 1;
        if let Some(open) = self.open.as_mut() {
            open.frames += 1;
            open.consecutive_failures = 0;
        }
        self.last_timing = Some(CaptureTiming {
            request_to_ready: ready.saturating_duration_since(requested),
            readback,
        });
        Ok(frame)
    }
}

impl CaptureBackend for ImageCopyCapture {
    fn kind(&self) -> BackendKind {
        BackendKind::ExtImageCopyCapture
    }

    fn status(&self) -> CaptureStatus {
        if let Some(e) = self.wl.broken() {
            return CaptureStatus::Unavailable(format!("the Wayland connection failed: {e}"));
        }
        let missing = self.missing_required();
        if !missing.is_empty() {
            return CaptureStatus::Unavailable(format!(
                "the compositor lacks {}",
                missing.join(", ")
            ));
        }
        if let Some((at, kind)) = self.last_failure
            && at.elapsed() < self.options.failure_cooldown
        {
            return CaptureStatus::Degraded(format!("the last capture failed ({kind})"));
        }
        if self.options.source == SourcePreference::Auto && !self.toplevel_path() {
            return CaptureStatus::Degraded(
                "no toplevel capture: capturing the monitor, which can show the overlay".into(),
            );
        }
        CaptureStatus::Available
    }

    fn capture(&mut self, window: &GameWindow, timeout: Duration) -> Result<Frame, CaptureError> {
        let deadline = Instant::now() + timeout;
        let result = self.capture_inner(window, deadline);
        if let Err(e) = &result
            && let Some(kind) = failure_kind(e)
        {
            self.last_failure = Some((Instant::now(), kind));
        }
        result
    }

    fn release(&mut self) {
        self.close();
    }
}

impl Drop for ImageCopyCapture {
    fn drop(&mut self) {
        self.close();
    }
}
