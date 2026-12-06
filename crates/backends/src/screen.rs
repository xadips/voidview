//! Shared capture backend, game-window source and EE.cfg mode behind one lock. Grabs retry once
//! after resize or geometry mismatch; release ends a burst. Wayland connects on the first grab.

use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use capture::{CaptureBackend, CaptureError, Frame, GameWindow, GameWindowSource};
use recognize::ImageView;
use recognize::interface::{Interface, search_reward};

pub(crate) const GRAB_TIMEOUT: Duration = Duration::from_millis(1500);

/// More than any `EE.cfg` holds; a larger file is not read.
const EE_CFG_MAX_BYTES: u64 = 1 << 20;

type Connect = Box<dyn FnMut() -> Result<Session, CaptureError> + Send>;
#[cfg(target_os = "linux")]
type Reconnect = fn() -> Result<Session, CaptureError>;
type EeCfgPath = Box<dyn Fn() -> Option<PathBuf> + Send + Sync>;

struct Session {
    backend: Box<dyn CaptureBackend>,
    source: Box<dyn GameWindowSource>,
    /// The window of the last grab, kept until a grab shows it is stale.
    window: Option<GameWindow>,
}

impl Session {
    fn window(&mut self) -> Result<GameWindow, CaptureError> {
        if let Some(window) = &self.window {
            return Ok(window.clone());
        }
        let window = self.source.find()?.ok_or(CaptureError::NoGameWindow)?;
        self.window = Some(window.clone());
        Ok(window)
    }

    fn refind(&mut self) -> Result<GameWindow, CaptureError> {
        self.window = None;
        self.window()
    }

    fn grab_unless(
        &mut self,
        timeout: Duration,
        cancelled: &impl Fn() -> bool,
    ) -> Option<Result<Frame, CaptureError>> {
        if cancelled() {
            return None;
        }
        let window = match self.window() {
            Ok(window) => window,
            Err(error) => return Some(Err(error)),
        };
        if cancelled() {
            return None;
        }
        let result = match self.backend.capture(&window, timeout) {
            Err(CaptureError::Resized { .. }) => {
                if cancelled() {
                    return None;
                }
                self.backend.capture(&window, timeout)
            }
            Err(CaptureError::GeometryMismatch(_)) => {
                // The cached window is stale even if cancellation prevents a retry.
                self.window = None;
                if cancelled() {
                    return None;
                }
                let window = match self.refind() {
                    Ok(window) => window,
                    Err(error) => return Some(Err(error)),
                };
                if cancelled() {
                    return None;
                }
                self.backend.capture(&window, timeout)
            }
            other => other,
        };
        if matches!(
            result,
            Err(CaptureError::SourceLost
                | CaptureError::NoGameWindow
                | CaptureError::GeometryMismatch(_))
        ) {
            self.window = None;
        }
        Some(result)
    }
}

enum Link {
    Idle(Connect),
    Connected(Session),
}

/// What was last read from `EE.cfg`.
struct Cfg {
    path: PathBuf,
    modified: SystemTime,
    interface: Option<Interface>,
}

pub(crate) type ScanPermit = Arc<dyn Fn() -> bool + Send + Sync>;

/// Shared as `Arc<Screen>`; every method takes `&self`.
pub struct Screen {
    link: Mutex<Link>,
    ee_cfg: Option<EeCfgPath>,
    cfg: Mutex<Option<Cfg>>,
    #[cfg(target_os = "linux")]
    portal: Option<std::sync::Arc<crate::portal::DesktopPortal>>,
    #[cfg(target_os = "linux")]
    sway: bool,
    #[cfg(target_os = "linux")]
    reconnect_x11: Option<Reconnect>,
}

impl Screen {
    /// A screen over `backend` and `source`; for tests and for platforms with their own
    /// backends.
    pub fn new(backend: Box<dyn CaptureBackend>, source: Box<dyn GameWindowSource>) -> Self {
        Self::from_link(Link::Connected(Session {
            backend,
            source,
            window: None,
        }))
    }

    /// The Wayland backend (`ext-image-copy-capture`, Hyprland placement), connected on the first
    /// grab and again on the next after a failed connection. On other platforms every grab
    /// fails with `CaptureError::Unsupported`.
    pub fn wayland() -> Self {
        #[cfg(target_os = "linux")]
        if crate::overlay_host_sway::in_sway() {
            return Self::sway();
        }
        Self::from_link(Link::Idle(Box::new(connect_wayland)))
    }

    /// Whether this process was launched for a Gamescope session.
    #[cfg(target_os = "linux")]
    pub fn gamescope_selected() -> bool {
        crate::x11_session::gamescope()
    }

    /// Verify that the selected Xwayland display belongs to Gamescope.
    #[cfg(target_os = "linux")]
    pub fn gamescope_display_verified() -> bool {
        x11::X11Source::connect_gamescope().is_ok()
    }

    /// Platform production source, connected only on the first grab.
    pub fn production() -> Self {
        #[cfg(windows)]
        {
            Self::from_link(Link::Idle(Box::new(connect_windows)))
        }
        #[cfg(target_os = "linux")]
        if crate::x11_session::selected() {
            return Self::x11();
        }
        #[cfg(not(windows))]
        {
            Self::wayland()
        }
    }

    /// A private capture that cannot fall back to the whole output.
    #[cfg(any(windows, target_os = "linux"))]
    pub fn private_window() -> Self {
        #[cfg(windows)]
        {
            Self::production()
        }
        #[cfg(target_os = "linux")]
        {
            if crate::x11_session::selected() {
                Self::x11()
            } else {
                Self::wayland_toplevel()
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn portal(portal: std::sync::Arc<crate::portal::DesktopPortal>) -> Self {
        let (backend, source) = portal.adapters();
        let mut screen = Self::new(Box::new(backend), Box::new(source));
        screen.portal = Some(portal);
        screen
    }

    /// A recognition job can finish after the portal closed or changed its selection.
    pub(crate) fn frame_current(&self, geometry: &capture::FrameGeometry) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(portal) = &self.portal {
            return geometry
                .portal_generation()
                .is_some_and(|generation| portal.generation() == Some(generation));
        }
        #[cfg(target_os = "linux")]
        if let Some(connect) = self.reconnect_x11 {
            let mut link = lock(&self.link);
            let Link::Connected(session) = &mut *link else {
                return false;
            };
            return match session.source.find() {
                Ok(window) => window
                    .and_then(placement::TrackedWindow::from_x11)
                    .is_some_and(|window| window.matches_x11(geometry)),
                Err(error) => {
                    if x11_connection_failed(&error) {
                        *link = Link::Idle(Box::new(connect));
                    }
                    false
                }
            };
        }
        #[cfg(target_os = "linux")]
        if self.sway {
            let mut link = lock(&self.link);
            return if let Link::Connected(session) = &mut *link {
                session.source.find().ok().flatten().is_some_and(|window| {
                    let capture::WindowHandle::ForeignToplevel { identifier, .. } = window.handle
                    else {
                        return false;
                    };
                    geometry.foreign_toplevel() == Some(identifier.as_str())
                })
            } else {
                false
            };
        }
        let _ = geometry;
        true
    }

    /// A private capture that cannot fall back to the whole output.
    #[cfg(target_os = "linux")]
    pub(crate) fn wayland_toplevel() -> Self {
        if crate::overlay_host_sway::in_sway() {
            return Self::sway();
        }
        Self::from_link(Link::Idle(Box::new(connect_wayland_toplevel)))
    }

    #[cfg(target_os = "linux")]
    fn sway() -> Self {
        let mut screen = Self::from_link(Link::Idle(Box::new(connect_sway)));
        screen.sway = true;
        screen
    }

    #[cfg(target_os = "linux")]
    fn x11() -> Self {
        let mut screen = Self::from_link(Link::Idle(Box::new(connect_x11)));
        screen.reconnect_x11 = Some(connect_x11);
        screen
    }

    fn from_link(link: Link) -> Self {
        Self {
            link: Mutex::new(link),
            ee_cfg: None,
            cfg: Mutex::new(None),
            #[cfg(target_os = "linux")]
            portal: None,
            #[cfg(target_os = "linux")]
            sway: false,
            #[cfg(target_os = "linux")]
            reconnect_x11: None,
        }
    }

    /// Reads the interface mode from the `EE.cfg` that `path` names. `path` runs on every
    /// [`Screen::interface`] call, so it follows the game when `EE.log` moves; `None` means no
    /// game files are known.
    #[must_use]
    pub fn with_ee_cfg(
        mut self,
        path: impl Fn() -> Option<PathBuf> + Send + Sync + 'static,
    ) -> Self {
        self.ee_cfg = Some(Box::new(path));
        self
    }

    /// One frame of the game's window, waiting at most `timeout` for the compositor.
    pub fn grab(&self, timeout: Duration) -> Result<Frame, CaptureError> {
        self.grab_unless(timeout, || false)
            .expect("an uncancellable grab cannot be cancelled")
    }

    /// A grab that may be cancelled while waiting for the shared capture lock or a retry.
    /// `None` means cancellation prevented a capture; an in-flight capture may still finish.
    pub(crate) fn grab_unless(
        &self,
        timeout: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Option<Result<Frame, CaptureError>> {
        self.grab_for_scan_unless(timeout, None, cancelled)
    }

    pub(crate) fn grab_for_scan_unless(
        &self,
        timeout: Duration,
        manual: Option<&ScanPermit>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Result<Frame, CaptureError>> {
        let mut link = lock(&self.link);
        if cancelled() {
            return None;
        }
        #[cfg(target_os = "linux")]
        if let Some(portal) = &self.portal
            && portal.manual_only()
        {
            return Some(match manual {
                Some(permit) => portal.capture_scan(timeout, Arc::clone(permit)),
                None => Err(CaptureError::Unsupported(
                    "GNOME window sharing supports manual Scan Screen",
                )),
            });
        }
        let _ = manual;
        if let Link::Idle(connect) = &mut *link {
            let session = match connect() {
                Ok(session) => session,
                Err(error) => return Some(Err(error)),
            };
            *link = Link::Connected(session);
        }
        match &mut *link {
            Link::Connected(session) => {
                #[cfg(target_os = "linux")]
                if self.sway || self.reconnect_x11.is_some() {
                    session.window = None;
                }
                #[cfg(target_os = "linux")]
                if let Some(portal) = &self.portal
                    && let Some(GameWindow {
                        handle: capture::WindowHandle::Portal { generation },
                        ..
                    }) = &session.window
                    && portal.generation() != Some(*generation)
                {
                    session.window = None;
                }
                let result = session.grab_unless(timeout, &cancelled);
                #[cfg(target_os = "linux")]
                if let Some(connect) = self.reconnect_x11
                    && let Some(Err(error)) = &result
                    && x11_connection_failed(error)
                {
                    *link = Link::Idle(Box::new(connect));
                }
                result
            }
            Link::Idle(_) => unreachable!("connected above"),
        }
    }

    /// Closes the capture session. Idempotent; the next grab opens a new one.
    pub fn release(&self) {
        if let Link::Connected(session) = &mut *lock(&self.link) {
            session.backend.release();
        }
    }

    /// Search for an interface when EE.cfg does not specify one.
    pub(crate) fn search_interface(frame: &ImageView<'_>) -> Option<Interface> {
        search_reward(frame).map(|(interface, _)| interface)
    }

    /// Resolve the kiosk's interface, caching the search for this visit.
    pub(crate) fn resolve_interface(
        &self,
        frame: &ImageView<'_>,
        searched: &mut Option<Interface>,
    ) -> Interface {
        self.interface().unwrap_or_else(|| {
            *searched
                .get_or_insert_with(|| Self::search_interface(frame).unwrap_or(Interface::Full))
        })
    }

    /// Reward OCR retains its known/Full/Legacy ladder before searching for a slider.
    pub(crate) fn reward_ladder(
        &self,
        frame: &ImageView<'_>,
        known: Option<Interface>,
        tried: &mut dyn FnMut(Interface) -> bool,
    ) -> bool {
        if let Some(configured) = self.interface() {
            return tried(configured);
        }
        let mut seen = Vec::new();
        let mut rungs = known
            .into_iter()
            .chain([Interface::Full, Interface::Legacy])
            .collect::<Vec<_>>()
            .into_iter();
        let mut search = Some(|| Self::search_interface(frame));
        loop {
            let next = rungs.next().or_else(|| search.take().and_then(|f| f()));
            let Some(interface) = next else { return false };
            if !seen.contains(&interface) {
                seen.push(interface);
                if tried(interface) {
                    return true;
                }
            }
        }
    }

    /// Resolve the comparison's Full calibration without assuming that a missing or malformed
    /// configuration means Full. Warframe omits the scale-mode key when Full is selected.
    #[cfg(any(target_os = "linux", windows, test))]
    pub(crate) fn riven_interface(&self) -> Option<Interface> {
        let path = self.ee_cfg.as_ref()?.as_ref()()?;
        let file = crate::regular_file::open(&path)?;
        if file.metadata().ok()?.len() > EE_CFG_MAX_BYTES {
            return None;
        }
        let mut text = String::new();
        file.take(EE_CFG_MAX_BYTES).read_to_string(&mut text).ok()?;
        if let Some(interface) = Interface::from_ee_cfg(&text) {
            return Some(interface);
        }
        // The game writes a populated key/value file. Do not interpret a damaged file or a
        // malformed scale-mode line as evidence that Full's key was intentionally omitted.
        if !text.lines().any(|line| line.split_once('=').is_some())
            || text.lines().any(|line| {
                line.trim().starts_with("Flash.FlashDrawScaleMode")
                    && line.split_once('=').is_none()
            })
        {
            return None;
        }
        if text
            .lines()
            .filter_map(|line| line.split_once('='))
            .any(|(key, _)| key.trim() == "Flash.FlashDrawScaleMode")
        {
            None
        } else {
            Some(Interface::Full)
        }
    }

    /// The configured interface, cached by file path and modification time.
    /// Missing, unreadable, or absent interface keys return `None`.
    pub fn interface(&self) -> Option<Interface> {
        let path = self.ee_cfg.as_ref().and_then(|path| path())?;
        let modified = fs::metadata(&path).and_then(|meta| meta.modified()).ok();
        let mut cached = lock(&self.cfg);
        let Some(modified) = modified else {
            *cached = None;
            return None;
        };
        if let Some(cfg) = cached.as_ref()
            && cfg.path == path
            && cfg.modified == modified
        {
            return cfg.interface;
        }
        let interface = read_ee_cfg(&path);
        *cached = Some(Cfg {
            path,
            modified,
            interface,
        });
        interface
    }
}

use platform::lock;

fn read_ee_cfg(path: &std::path::Path) -> Option<Interface> {
    let mut text = String::new();
    crate::regular_file::open(path)?
        .take(EE_CFG_MAX_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    Interface::from_ee_cfg(&text)
}

#[cfg(target_os = "linux")]
fn x11_connection_failed(error: &CaptureError) -> bool {
    matches!(error, CaptureError::SourceLost | CaptureError::Timeout)
}

#[cfg(target_os = "linux")]
fn connect_x11() -> Result<Session, CaptureError> {
    let source = if crate::x11_session::gamescope() {
        x11::X11Source::connect_gamescope()?
    } else {
        x11::X11Source::connect()?
    };
    Ok(Session {
        backend: Box::new(source.capture_backend()),
        source: Box::new(source),
        window: None,
    })
}

#[cfg(windows)]
fn connect_windows() -> Result<Session, CaptureError> {
    Ok(Session {
        backend: Box::new(capture_windows::WindowsCapture::new()),
        source: Box::new(capture_windows::Win32WindowSource::new()),
        window: None,
    })
}

#[cfg(target_os = "linux")]
fn connect_sway() -> Result<Session, CaptureError> {
    use capture_wayland::{
        ImageCopyCapture, Options, SourcePreference, WaylandWindowSource, sway::SwayPlacement,
    };

    let source = WaylandWindowSource::connect()?
        .with_unique_match()
        .with_placement(Box::new(SwayPlacement::from_env()?));
    let backend = ImageCopyCapture::connect()?
        .with_options(Options {
            source: SourcePreference::ToplevelOnly,
            ..Options::default()
        })
        .with_unplaced_window_pixels();
    Ok(Session {
        backend: Box::new(backend),
        source: Box::new(source),
        window: None,
    })
}

#[cfg(target_os = "linux")]
fn connect_wayland() -> Result<Session, CaptureError> {
    connect_wayland_with(capture_wayland::SourcePreference::Auto)
}

#[cfg(target_os = "linux")]
fn connect_wayland_toplevel() -> Result<Session, CaptureError> {
    connect_wayland_with(capture_wayland::SourcePreference::ToplevelOnly)
}

#[cfg(target_os = "linux")]
fn connect_wayland_with(
    preference: capture_wayland::SourcePreference,
) -> Result<Session, CaptureError> {
    use capture_wayland::{HyprlandPlacement, ImageCopyCapture, Options, WaylandWindowSource};

    let placement = HyprlandPlacement::from_env()?;
    let enforced = placement.ipc().permissions_enforced();
    let source = WaylandWindowSource::connect()?.with_placement(Box::new(placement));
    let backend = ImageCopyCapture::connect()?
        .with_options(Options {
            source: preference,
            ..Options::default()
        })
        .with_permission_hint(move || enforced);
    Ok(Session {
        backend: Box::new(backend),
        source: Box::new(source),
        window: None,
    })
}

#[cfg(not(target_os = "linux"))]
fn connect_wayland() -> Result<Session, CaptureError> {
    Err(CaptureError::Unsupported("wayland capture needs Linux"))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::mpsc;
    use std::thread;

    use capture::fake::{FakeBackend, FakeCounters, FakeWindowSource, pattern_frame};
    use capture::{
        BackendKind, BufferSize, CaptureStatus, FrameGeometry, GeometryError, LogicalRect,
        OutputInfo, Scale120, SourceKind, Transform, WindowHandle,
    };

    use super::*;

    const TIMEOUT: Duration = Duration::from_millis(10);

    #[cfg(target_os = "linux")]
    #[test]
    fn riven_interface_rejects_a_fifo_without_waiting_for_a_writer() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("EE.cfg");
        rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RUSR).unwrap();
        let screen = cfg_screen(path);
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(screen.riven_interface());
        });
        assert_eq!(receive.recv_timeout(Duration::from_secs(2)).unwrap(), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn interface_rejects_a_fifo_without_waiting_for_a_writer() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("EE.cfg");
        rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RUSR).unwrap();
        let screen = cfg_screen(path);
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(screen.interface());
        });
        assert_eq!(receive.recv_timeout(Duration::from_secs(2)).unwrap(), None);
    }

    fn output(rect: LogicalRect) -> OutputInfo {
        OutputInfo {
            name: "DP-1".into(),
            logical_rect: rect,
            scale: Scale120::ONE,
        }
    }

    fn geometry() -> FrameGeometry {
        let rect = LogicalRect::new(0, 0, 16, 8);
        FrameGeometry::new(
            BufferSize::new(16, 8),
            rect,
            output(rect),
            Scale120::ONE,
            Transform::Normal,
            SourceKind::Window,
        )
        .unwrap()
    }

    fn window(id: u32) -> GameWindow {
        let rect = LogicalRect::new(0, 0, 16, 8);
        GameWindow {
            handle: WindowHandle::Fake(id),
            app_id: "warframe.x64.exe".into(),
            title: "Warframe".into(),
            pid: None,
            logical_rect: rect,
            output: output(rect),
            fullscreen: true,
        }
    }

    fn mismatch() -> CaptureError {
        CaptureError::GeometryMismatch(GeometryError::ScaleMismatch {
            expected: BufferSize::new(16, 8),
            got: BufferSize::new(8, 4),
        })
    }

    fn resized() -> CaptureError {
        CaptureError::Resized {
            buffer: BufferSize::new(16, 8),
        }
    }

    /// A fake backend that records which window each capture was for.
    struct Recording {
        inner: FakeBackend,
        seen: Arc<Mutex<Vec<WindowHandle>>>,
    }

    impl CaptureBackend for Recording {
        fn kind(&self) -> BackendKind {
            self.inner.kind()
        }

        fn status(&self) -> CaptureStatus {
            self.inner.status()
        }

        fn capture(
            &mut self,
            window: &GameWindow,
            timeout: Duration,
        ) -> Result<Frame, CaptureError> {
            self.seen.lock().unwrap().push(window.handle.clone());
            self.inner.capture(window, timeout)
        }

        fn release(&mut self) {
            self.inner.release();
        }
    }

    struct CountingSource {
        inner: FakeWindowSource,
        finds: Arc<AtomicU32>,
    }

    impl GameWindowSource for CountingSource {
        fn find(&mut self) -> Result<Option<GameWindow>, CaptureError> {
            self.finds.fetch_add(1, Ordering::SeqCst);
            self.inner.find()
        }
    }

    struct Rig {
        screen: Screen,
        counters: FakeCounters,
        seen: Arc<Mutex<Vec<WindowHandle>>>,
        finds: Arc<AtomicU32>,
    }

    impl Rig {
        fn new(script: Vec<Result<Frame, CaptureError>>, windows: Vec<GameWindow>) -> Self {
            let mut backend = FakeBackend::new();
            for step in script {
                match step {
                    Ok(frame) => backend.push_frame(frame),
                    Err(error) => backend.push_error(error),
                }
            }
            let counters = backend.counters();
            let mut source = FakeWindowSource::new();
            for window in windows {
                source.push_window(window);
            }
            let seen = Arc::new(Mutex::new(Vec::new()));
            let finds = Arc::new(AtomicU32::new(0));
            let screen = Screen::new(
                Box::new(Recording {
                    inner: backend,
                    seen: Arc::clone(&seen),
                }),
                Box::new(CountingSource {
                    inner: source,
                    finds: Arc::clone(&finds),
                }),
            );
            Self {
                screen,
                counters,
                seen,
                finds,
            }
        }

        fn seen(&self) -> Vec<WindowHandle> {
            self.seen.lock().unwrap().clone()
        }

        fn finds(&self) -> u32 {
            self.finds.load(Ordering::SeqCst)
        }
    }

    fn frame(sequence: u64) -> Result<Frame, CaptureError> {
        Ok(pattern_frame(geometry(), 0, sequence))
    }

    #[test]
    fn releasing_one_consumer_does_not_release_the_other() {
        let first = Rig::new(vec![frame(1)], vec![window(1)]);
        let second = Rig::new(vec![frame(2), frame(3)], vec![window(1)]);
        first.screen.grab(Duration::from_secs(1)).unwrap();
        second.screen.grab(Duration::from_secs(1)).unwrap();
        first.screen.release();
        assert_eq!(first.counters.releases(), 1);
        assert_eq!(second.counters.releases(), 0);
        second.screen.grab(Duration::from_secs(1)).unwrap();
        assert_eq!(second.counters.captures(), 2);
    }

    #[test]
    fn a_cancelled_grab_waiting_for_the_capture_lock_never_captures() {
        struct Blocking {
            inner: FakeBackend,
            entered: mpsc::Sender<()>,
            resume: Option<mpsc::Receiver<()>>,
        }
        impl CaptureBackend for Blocking {
            fn kind(&self) -> BackendKind {
                self.inner.kind()
            }
            fn status(&self) -> CaptureStatus {
                self.inner.status()
            }
            fn capture(
                &mut self,
                window: &GameWindow,
                timeout: Duration,
            ) -> Result<Frame, CaptureError> {
                if let Some(resume) = self.resume.take() {
                    self.entered.send(()).unwrap();
                    resume.recv().unwrap();
                }
                self.inner.capture(window, timeout)
            }
            fn release(&mut self) {
                self.inner.release();
            }
        }
        let mut backend = FakeBackend::new();
        backend.push_frame(pattern_frame(geometry(), 0, 1));
        let counters = backend.counters();
        let (entered, entered_rx) = mpsc::channel();
        let (resume, resume_rx) = mpsc::channel();
        let screen = Arc::new(Screen::new(
            Box::new(Blocking {
                inner: backend,
                entered,
                resume: Some(resume_rx),
            }),
            Box::new(FakeWindowSource::fixed(window(1))),
        ));
        let reward_screen = Arc::clone(&screen);
        let reward = thread::spawn(move || reward_screen.grab(TIMEOUT));
        entered_rx.recv().unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let kiosk_cancel = Arc::clone(&cancelled);
        let kiosk_screen = Arc::clone(&screen);
        let (queued, queued_rx) = mpsc::channel();
        let kiosk = thread::spawn(move || {
            queued.send(()).unwrap();
            kiosk_screen.grab_unless(TIMEOUT, || kiosk_cancel.load(Ordering::SeqCst))
        });
        queued_rx.recv().unwrap();
        cancelled.store(true, Ordering::SeqCst);
        resume.send(()).unwrap();
        assert!(reward.join().unwrap().is_ok());
        assert!(kiosk.join().unwrap().is_none());
        assert_eq!(counters.captures(), 1);
    }

    #[test]
    fn cancellation_after_a_failed_capture_prevents_retries() {
        struct CancelOnCapture {
            inner: FakeBackend,
            cancel: Arc<AtomicBool>,
        }
        impl CaptureBackend for CancelOnCapture {
            fn kind(&self) -> BackendKind {
                self.inner.kind()
            }
            fn status(&self) -> CaptureStatus {
                self.inner.status()
            }
            fn capture(
                &mut self,
                window: &GameWindow,
                timeout: Duration,
            ) -> Result<Frame, CaptureError> {
                let result = self.inner.capture(window, timeout);
                self.cancel.store(true, Ordering::SeqCst);
                result
            }
            fn release(&mut self) {
                self.inner.release();
            }
        }
        for error in [resized(), mismatch()] {
            let mut backend = FakeBackend::new();
            backend.push_error(error);
            backend.push_frame(pattern_frame(geometry(), 0, 1));
            let counters = backend.counters();
            let cancel = Arc::new(AtomicBool::new(false));
            let screen = Screen::new(
                Box::new(CancelOnCapture {
                    inner: backend,
                    cancel: Arc::clone(&cancel),
                }),
                Box::new(FakeWindowSource::fixed(window(1))),
            );
            assert!(
                screen
                    .grab_unless(TIMEOUT, || cancel.load(Ordering::SeqCst))
                    .is_none()
            );
            assert_eq!(counters.captures(), 1);
            assert!(screen.grab(TIMEOUT).is_ok());
        }
    }

    #[test]
    fn a_grab_finds_the_window_once_and_keeps_it() {
        let rig = Rig::new(vec![frame(1), frame(2)], vec![window(1)]);
        assert_eq!(rig.screen.grab(TIMEOUT).unwrap().sequence(), 1);
        assert_eq!(rig.screen.grab(TIMEOUT).unwrap().sequence(), 2);
        assert_eq!(rig.finds(), 1);
        assert_eq!(rig.counters.captures(), 2);
    }

    #[test]
    fn no_window_is_an_error_and_the_next_grab_looks_again() {
        let rig = Rig::new(vec![frame(1)], vec![]);
        assert_eq!(
            rig.screen.grab(TIMEOUT).unwrap_err(),
            CaptureError::NoGameWindow
        );
        assert_eq!(rig.counters.captures(), 0);
        assert_eq!(
            rig.screen.grab(TIMEOUT).unwrap_err(),
            CaptureError::NoGameWindow
        );
        assert_eq!(rig.finds(), 2);
    }

    #[test]
    fn resized_retries_once_with_the_same_window() {
        let rig = Rig::new(vec![Err(resized()), frame(7)], vec![window(1)]);
        assert_eq!(rig.screen.grab(TIMEOUT).unwrap().sequence(), 7);
        assert_eq!(rig.finds(), 1);
        assert_eq!(rig.seen(), [WindowHandle::Fake(1), WindowHandle::Fake(1)]);
    }

    #[test]
    fn a_second_resize_is_returned() {
        let rig = Rig::new(
            vec![Err(resized()), Err(resized()), frame(7)],
            vec![window(1)],
        );
        assert_eq!(rig.screen.grab(TIMEOUT).unwrap_err(), resized());
        assert_eq!(rig.counters.captures(), 2);
        assert_eq!(rig.screen.grab(TIMEOUT).unwrap().sequence(), 7);
    }

    #[test]
    fn a_geometry_mismatch_finds_the_window_again_and_retries_once() {
        let rig = Rig::new(vec![Err(mismatch()), frame(3)], vec![window(1), window(2)]);
        assert_eq!(rig.screen.grab(TIMEOUT).unwrap().sequence(), 3);
        assert_eq!(rig.finds(), 2);
        assert_eq!(rig.seen(), [WindowHandle::Fake(1), WindowHandle::Fake(2)]);
        // The new window is the cached one.
        rig.screen.grab(TIMEOUT).unwrap_err();
        assert_eq!(rig.finds(), 2);
        assert_eq!(rig.seen().last(), Some(&WindowHandle::Fake(2)));
    }

    #[test]
    fn a_second_mismatch_is_returned_and_the_window_is_found_afresh_next_time() {
        let rig = Rig::new(
            vec![Err(mismatch()), Err(mismatch()), frame(4)],
            vec![window(1), window(2), window(3)],
        );
        assert_eq!(rig.screen.grab(TIMEOUT).unwrap_err(), mismatch());
        assert_eq!(rig.counters.captures(), 2);
        assert_eq!(rig.screen.grab(TIMEOUT).unwrap().sequence(), 4);
        assert_eq!(rig.finds(), 3);
        assert_eq!(rig.seen().last(), Some(&WindowHandle::Fake(3)));
    }

    #[test]
    fn the_window_vanishing_during_a_refind_is_no_game_window() {
        let rig = Rig::new(vec![Err(mismatch())], vec![window(1)]);
        assert_eq!(
            rig.screen.grab(TIMEOUT).unwrap_err(),
            CaptureError::NoGameWindow
        );
        assert_eq!(rig.counters.captures(), 1);
    }

    #[test]
    fn other_errors_are_returned_without_a_retry() {
        for error in [
            CaptureError::Timeout,
            CaptureError::Backend("boom".into()),
            CaptureError::PermissionDenied("capture"),
        ] {
            let rig = Rig::new(vec![Err(error.clone()), frame(1)], vec![window(1)]);
            assert_eq!(rig.screen.grab(TIMEOUT).unwrap_err(), error);
            assert_eq!(rig.counters.captures(), 1);
            assert_eq!(rig.finds(), 1);
            assert_eq!(rig.screen.grab(TIMEOUT).unwrap().sequence(), 1);
            assert_eq!(rig.finds(), 1, "a timeout is not a stale window");
        }
    }

    #[test]
    fn a_lost_source_drops_the_window() {
        let rig = Rig::new(
            vec![Err(CaptureError::SourceLost), frame(1)],
            vec![window(1), window(2)],
        );
        assert_eq!(
            rig.screen.grab(TIMEOUT).unwrap_err(),
            CaptureError::SourceLost
        );
        assert_eq!(rig.screen.grab(TIMEOUT).unwrap().sequence(), 1);
        assert_eq!(rig.seen(), [WindowHandle::Fake(1), WindowHandle::Fake(2)]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn x11_reconnects_after_capture_or_discovery_loses_the_server() {
        fn x11_window(xid: u32) -> GameWindow {
            GameWindow {
                handle: WindowHandle::X11 { window: xid },
                ..window(xid)
            }
        }

        fn reconnect() -> Result<Session, CaptureError> {
            let mut backend = FakeBackend::new();
            backend.push_frame(pattern_frame(geometry().with_x11_window(2, None), 0, 2));
            Ok(Session {
                backend: Box::new(backend),
                source: Box::new(FakeWindowSource::fixed(x11_window(2))),
                window: None,
            })
        }

        let old_geometry = geometry().with_x11_window(1, None);
        for failure in [CaptureError::SourceLost, CaptureError::Timeout] {
            let mut capture = FakeBackend::new();
            capture.push_error(failure.clone());
            let mut screen = Screen::new(
                Box::new(capture),
                Box::new(FakeWindowSource::fixed(x11_window(1))),
            );
            screen.reconnect_x11 = Some(reconnect);

            assert_eq!(screen.grab(TIMEOUT).unwrap_err(), failure);
            assert!(!screen.frame_current(&old_geometry));
            let fresh = screen.grab(TIMEOUT).unwrap();
            assert!(!screen.frame_current(&old_geometry));
            assert!(screen.frame_current(fresh.geometry()));

            let mut source = FakeWindowSource::new();
            source.push_error(failure);
            let mut screen = Screen::new(Box::new(FakeBackend::new()), Box::new(source));
            screen.reconnect_x11 = Some(reconnect);

            assert!(!screen.frame_current(&old_geometry));
            assert!(screen.grab(TIMEOUT).is_ok());
        }
    }

    #[test]
    fn release_reaches_the_backend() {
        let rig = Rig::new(vec![frame(1)], vec![window(1)]);
        rig.screen.grab(TIMEOUT).unwrap();
        rig.screen.release();
        assert_eq!(rig.counters.releases(), 1);
        rig.screen.release();
        assert_eq!(
            rig.counters.releases(),
            2,
            "release is the backend's to make idempotent"
        );
    }

    #[test]
    fn a_lazy_screen_connects_on_the_first_grab_and_retries_after_a_failure() {
        let attempts = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&attempts);
        let screen = Screen::from_link(Link::Idle(Box::new(move || {
            if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(CaptureError::Unsupported("not yet"));
            }
            let mut backend = FakeBackend::new();
            backend.push_frame(pattern_frame(geometry(), 0, 5));
            Ok(Session {
                backend: Box::new(backend),
                source: Box::new(FakeWindowSource::fixed(window(1))),
                window: None,
            })
        })));
        screen.release();
        screen.interface();
        assert_eq!(attempts.load(Ordering::SeqCst), 0, "nothing connects early");
        assert_eq!(
            screen.grab(TIMEOUT).unwrap_err(),
            CaptureError::Unsupported("not yet")
        );
        assert_eq!(screen.grab(TIMEOUT).unwrap().sequence(), 5);
        screen.grab(TIMEOUT).unwrap_err();
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn constructing_the_wayland_screen_connects_to_nothing() {
        // The environment may or may not hold a compositor; either way this must not touch it.
        let screen = Screen::wayland();
        screen.release();
        assert_eq!(screen.interface(), None);
    }

    fn cfg_screen(path: PathBuf) -> Screen {
        Rig::new(vec![], vec![])
            .screen
            .with_ee_cfg(move || Some(path.clone()))
    }

    fn set_mtime(path: &std::path::Path, seconds: u64) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
            .unwrap();
    }

    #[test]
    fn the_interface_comes_from_ee_cfg_and_is_read_again_when_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("EE.cfg");
        let screen = cfg_screen(path.clone());
        assert_eq!(screen.interface(), None, "no file");

        fs::write(&path, "Flash.FlashDrawScaleMode=DSM_MATCH_SCREEN\n").unwrap();
        set_mtime(&path, 1_000);
        assert_eq!(screen.interface(), Some(Interface::Legacy));

        // Same mtime: the cached answer, even though the text changed.
        fs::write(
            &path,
            "Flash.FlashDrawScaleMode=DSM_CUSTOM\nFlash.FlashDrawScale=0.75\n",
        )
        .unwrap();
        set_mtime(&path, 1_000);
        assert_eq!(screen.interface(), Some(Interface::Legacy));

        set_mtime(&path, 2_000);
        assert_eq!(screen.interface(), Some(Interface::Custom(750)));

        fs::write(&path, "Unrelated=1\n").unwrap();
        set_mtime(&path, 3_000);
        assert_eq!(
            screen.interface(),
            None,
            "no interface keys is Full, which says nothing"
        );

        fs::remove_file(&path).unwrap();
        assert_eq!(screen.interface(), None);
    }

    #[test]
    fn riven_calibration_needs_a_readable_full_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("EE.cfg");
        let screen = cfg_screen(path.clone());
        assert_eq!(screen.riven_interface(), None);
        fs::write(&path, "Unrelated=1\n").unwrap();
        assert_eq!(screen.riven_interface(), Some(Interface::Full));
        fs::write(&path, "Flash.FlashDrawScaleMode=DSM_MATCH_SCREEN\n").unwrap();
        assert_eq!(screen.riven_interface(), Some(Interface::Legacy));
        fs::write(&path, "Flash.FlashDrawScaleMode=bogus\n").unwrap();
        assert_eq!(screen.riven_interface(), None);
        fs::write(&path, "Flash.FlashDrawScaleMode DSM_MATCH_SCREEN\n").unwrap();
        assert_eq!(screen.riven_interface(), None);
        fs::write(&path, "").unwrap();
        assert_eq!(screen.riven_interface(), None);
    }

    #[test]
    fn an_unreadable_ee_cfg_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("EE.cfg");
        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(cfg_screen(path).interface(), None);
    }

    #[test]
    fn the_interface_follows_the_path_resolver() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("one.cfg"), dir.path().join("two.cfg"));
        fs::write(&one, "Flash.FlashDrawScaleMode=DSM_MATCH_SCREEN\n").unwrap();
        fs::write(
            &two,
            "Flash.FlashDrawScaleMode=DSM_CUSTOM\nFlash.FlashDrawScale=0.5\n",
        )
        .unwrap();
        for path in [&one, &two] {
            set_mtime(path, 1_000);
        }
        let chosen = Arc::new(Mutex::new(one.clone()));
        let pick = Arc::clone(&chosen);
        let screen = Rig::new(vec![], vec![])
            .screen
            .with_ee_cfg(move || Some(pick.lock().unwrap().clone()));
        assert_eq!(screen.interface(), Some(Interface::Legacy));
        *chosen.lock().unwrap() = two;
        assert_eq!(screen.interface(), Some(Interface::Custom(500)));
    }

    #[test]
    fn without_a_resolver_there_is_no_interface() {
        assert_eq!(Rig::new(vec![], vec![]).screen.interface(), None);
    }

    #[test]
    fn the_screen_is_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<Screen>();
    }
}
