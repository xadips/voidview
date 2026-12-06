//! Scripted backend and window source for tests.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::backend::{BackendKind, CaptureBackend, CaptureError, CaptureStatus};
use crate::discovery::{GameWindow, GameWindowSource};
use crate::format::PixelLayout;
use crate::frame::Frame;
use crate::geometry::FrameGeometry;

/// The RGBA8 pixel the synthetic pattern holds at (`x`, `y`): R and G are the low bytes of the
/// coordinates and B their next four bits each, so (`x`, `y`) is recoverable below 4096.
pub fn pattern_rgba(x: u32, y: u32) -> [u8; 4] {
    [
        x as u8,
        y as u8,
        (((x >> 8) & 0xf) as u8) << 4 | ((y >> 8) & 0xf) as u8,
        255,
    ]
}

/// The coordinates a pattern pixel encodes.
pub fn pattern_coords(rgba: [u8; 4]) -> (u32, u32) {
    (
        u32::from(rgba[0]) | u32::from(rgba[2] >> 4) << 8,
        u32::from(rgba[1]) | u32::from(rgba[2] & 0xf) << 8,
    )
}

/// An XRGB8888 frame whose pixels follow [`pattern_rgba`]. Each row is followed by
/// `row_padding` bytes of filler.
pub fn pattern_frame(geometry: FrameGeometry, row_padding: u32, sequence: u64) -> Frame {
    let size = geometry.buffer_px();
    let stride = size.width * 4 + row_padding;
    let mut data = vec![0xee; stride as usize * size.height as usize];
    for y in 0..size.height {
        for x in 0..size.width {
            let [r, g, b, _] = pattern_rgba(x, y);
            let at = (y * stride + x * 4) as usize;
            data[at..at + 4].copy_from_slice(&[b, g, r, 0]);
        }
    }
    Frame::new(
        geometry,
        PixelLayout::Xrgb8888,
        stride,
        data.into(),
        sequence,
        Instant::now(),
        BackendKind::Fake,
    )
    .expect("pattern buffer is sized from the geometry")
}

/// Capture and release counts, shared so a test can read them after the backend is dropped.
#[derive(Clone, Debug, Default)]
pub struct FakeCounters {
    captures: Arc<AtomicU64>,
    releases: Arc<AtomicU64>,
}

impl FakeCounters {
    pub fn captures(&self) -> u64 {
        self.captures.load(Ordering::SeqCst)
    }

    pub fn releases(&self) -> u64 {
        self.releases.load(Ordering::SeqCst)
    }
}

/// A [`CaptureBackend`] that replays a script, then falls back to the pattern generator.
///
/// `capture` pops the next scripted result; with the script empty it returns a fresh
/// [`pattern_frame`] when built with [`pattern`](Self::pattern), else a `Backend` error. Any
/// [`CaptureError`] can be scripted with `push_error`, `Resized` and `GeometryMismatch` included.
pub struct FakeBackend {
    script: VecDeque<Result<Frame, CaptureError>>,
    pattern: Option<FrameGeometry>,
    row_padding: u32,
    next_sequence: u64,
    status: CaptureStatus,
    counters: FakeCounters,
    session_open: bool,
}

impl FakeBackend {
    /// A backend with an empty script and no generator.
    pub fn new() -> Self {
        Self {
            script: VecDeque::new(),
            pattern: None,
            row_padding: 0,
            next_sequence: 1,
            status: CaptureStatus::Available,
            counters: FakeCounters::default(),
            session_open: false,
        }
    }

    /// A backend that produces [`pattern_frame`]s of `geometry` once its script runs out.
    pub fn pattern(geometry: FrameGeometry) -> Self {
        let mut backend = Self::new();
        backend.pattern = Some(geometry);
        backend
    }

    /// Pads every generated row with `bytes` of filler.
    pub fn with_row_padding(mut self, bytes: u32) -> Self {
        self.row_padding = bytes;
        self
    }

    pub fn push_frame(&mut self, frame: Frame) {
        self.script.push_back(Ok(frame));
    }

    pub fn push_error(&mut self, error: CaptureError) {
        self.script.push_back(Err(error));
    }

    pub fn set_status(&mut self, status: CaptureStatus) {
        self.status = status;
    }

    pub fn counters(&self) -> FakeCounters {
        self.counters.clone()
    }

    pub fn captures(&self) -> u64 {
        self.counters.captures()
    }

    pub fn releases(&self) -> u64 {
        self.counters.releases()
    }

    /// Whether a `capture` has opened a session that `release` has not closed.
    pub fn session_open(&self) -> bool {
        self.session_open
    }

    /// Scripted results not yet consumed.
    pub fn pending(&self) -> usize {
        self.script.len()
    }
}

impl Default for FakeBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl CaptureBackend for FakeBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Fake
    }

    fn status(&self) -> CaptureStatus {
        self.status.clone()
    }

    fn capture(&mut self, _window: &GameWindow, _timeout: Duration) -> Result<Frame, CaptureError> {
        self.counters.captures.fetch_add(1, Ordering::SeqCst);
        let result = match self.script.pop_front() {
            Some(result) => result,
            None => match &self.pattern {
                Some(geometry) => {
                    let sequence = self.next_sequence;
                    self.next_sequence += 1;
                    Ok(pattern_frame(geometry.clone(), self.row_padding, sequence))
                }
                None => Err(CaptureError::Backend("fake script exhausted".into())),
            },
        };
        self.session_open = !matches!(result, Err(CaptureError::SourceLost));
        result
    }

    fn release(&mut self) {
        self.counters.releases.fetch_add(1, Ordering::SeqCst);
        self.session_open = false;
    }
}

impl Drop for FakeBackend {
    fn drop(&mut self) {
        if self.session_open {
            self.release();
        }
    }
}

/// A [`GameWindowSource`] that replays scripted `find` results, then answers with its fixed
/// window (none unless built with [`fixed`](Self::fixed)).
#[derive(Default)]
pub struct FakeWindowSource {
    script: VecDeque<Result<Option<GameWindow>, CaptureError>>,
    fixed: Option<GameWindow>,
    finds: u64,
}

impl FakeWindowSource {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fixed(window: GameWindow) -> Self {
        Self {
            fixed: Some(window),
            ..Self::default()
        }
    }

    pub fn push_window(&mut self, window: GameWindow) {
        self.script.push_back(Ok(Some(window)));
    }

    pub fn push_none(&mut self) {
        self.script.push_back(Ok(None));
    }

    pub fn push_error(&mut self, error: CaptureError) {
        self.script.push_back(Err(error));
    }

    /// How many times `find` was called.
    pub fn finds(&self) -> u64 {
        self.finds
    }
}

impl GameWindowSource for FakeWindowSource {
    fn find(&mut self) -> Result<Option<GameWindow>, CaptureError> {
        self.finds += 1;
        match self.script.pop_front() {
            Some(result) => result,
            None => Ok(self.fixed.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::WindowHandle;
    use crate::geometry::{
        BufferRect, BufferSize, GeometryError, LogicalRect, OutputInfo, Scale120, SourceKind,
        Transform,
    };

    const TIMEOUT: Duration = Duration::from_millis(10);

    fn output(rect: LogicalRect) -> OutputInfo {
        OutputInfo {
            name: "DP-1".into(),
            logical_rect: rect,
            scale: Scale120::ONE,
        }
    }

    fn geometry(width: u32, height: u32) -> FrameGeometry {
        let rect = LogicalRect::new(0, 0, width, height);
        FrameGeometry::new(
            BufferSize::new(width, height),
            rect,
            output(rect),
            Scale120::ONE,
            Transform::Normal,
            SourceKind::Window,
        )
        .unwrap()
    }

    fn window() -> GameWindow {
        let rect = LogicalRect::new(0, 0, 64, 48);
        GameWindow {
            handle: WindowHandle::Fake(1),
            app_id: "warframe.x64.exe".into(),
            title: "Warframe".into(),
            pid: Some(4242),
            logical_rect: rect,
            output: output(rect),
            fullscreen: true,
        }
    }

    #[test]
    fn pattern_pixels_round_trip_coordinates() {
        for (x, y) in [(0, 0), (255, 1), (256, 300), (1919, 1079), (4095, 4095)] {
            assert_eq!(pattern_coords(pattern_rgba(x, y)), (x, y));
        }
    }

    #[test]
    fn pattern_frame_is_xrgb8888_with_filler_padding() {
        let frame = pattern_frame(geometry(4, 2), 8, 3);
        assert_eq!(frame.layout(), PixelLayout::Xrgb8888);
        assert_eq!(frame.stride(), 24);
        assert_eq!(frame.sequence(), 3);
        assert_eq!(frame.backend(), BackendKind::Fake);
        assert!(frame.data()[16..24].iter().all(|&b| b == 0xee));
    }

    #[test]
    fn script_runs_before_the_generator() {
        let g = geometry(8, 8);
        let mut backend = FakeBackend::pattern(g.clone());
        backend.push_error(CaptureError::Timeout);
        backend.push_frame(pattern_frame(g, 0, 99));
        assert_eq!(backend.pending(), 2);
        assert_eq!(
            backend.capture(&window(), TIMEOUT).unwrap_err(),
            CaptureError::Timeout
        );
        assert_eq!(backend.capture(&window(), TIMEOUT).unwrap().sequence(), 99);
        let (a, b) = (
            backend.capture(&window(), TIMEOUT).unwrap(),
            backend.capture(&window(), TIMEOUT).unwrap(),
        );
        assert_eq!((a.sequence(), b.sequence()), (1, 2));
        assert_eq!(backend.captures(), 4);
        assert_eq!(backend.pending(), 0);
    }

    #[test]
    fn empty_script_without_generator_is_an_error() {
        let mut backend = FakeBackend::new();
        assert!(matches!(
            backend.capture(&window(), TIMEOUT),
            Err(CaptureError::Backend(_))
        ));
        assert_eq!(backend.kind(), BackendKind::Fake);
    }

    #[test]
    fn generator_pads_rows_and_crops_decode() {
        let mut backend = FakeBackend::pattern(geometry(16, 16)).with_row_padding(12);
        let frame = backend.capture(&window(), TIMEOUT).unwrap();
        assert_eq!(frame.stride(), 16 * 4 + 12);
        let mut out = Vec::new();
        frame.rgba8(BufferRect::new(3, 4, 2, 2), &mut out).unwrap();
        assert_eq!(pattern_coords([out[0], out[1], out[2], out[3]]), (3, 4));
        assert_eq!(pattern_coords([out[12], out[13], out[14], out[15]]), (4, 5));
    }

    #[test]
    fn release_is_counted_and_closes_the_session() {
        let mut backend = FakeBackend::pattern(geometry(8, 8));
        assert!(!backend.session_open());
        backend.capture(&window(), TIMEOUT).unwrap();
        backend.capture(&window(), TIMEOUT).unwrap();
        assert!(backend.session_open());
        backend.release();
        backend.release();
        assert!(!backend.session_open());
        assert_eq!((backend.captures(), backend.releases()), (2, 2));
    }

    #[test]
    fn source_lost_closes_the_session() {
        let mut backend = FakeBackend::pattern(geometry(8, 8));
        backend.capture(&window(), TIMEOUT).unwrap();
        backend.push_error(CaptureError::SourceLost);
        assert!(backend.capture(&window(), TIMEOUT).is_err());
        assert!(!backend.session_open());
    }

    #[test]
    fn a_geometry_mismatch_leaves_the_session_open() {
        let mut backend = FakeBackend::pattern(geometry(8, 8));
        backend.capture(&window(), TIMEOUT).unwrap();
        let mismatch = CaptureError::GeometryMismatch(GeometryError::Empty);
        backend.push_error(mismatch.clone());
        assert_eq!(backend.capture(&window(), TIMEOUT).unwrap_err(), mismatch);
        assert!(backend.session_open());
        assert!(backend.capture(&window(), TIMEOUT).is_ok());
        assert_eq!(backend.releases(), 0);
    }

    #[test]
    fn dropping_an_open_session_releases_it() {
        let mut backend = FakeBackend::pattern(geometry(8, 8));
        let counters = backend.counters();
        backend.capture(&window(), TIMEOUT).unwrap();
        drop(backend);
        assert_eq!((counters.captures(), counters.releases()), (1, 1));

        let idle = FakeBackend::pattern(geometry(8, 8));
        let counters = idle.counters();
        drop(idle);
        assert_eq!(counters.releases(), 0);
    }

    #[test]
    fn status_is_configurable() {
        let mut backend = FakeBackend::new();
        assert_eq!(backend.status(), CaptureStatus::Available);
        backend.set_status(CaptureStatus::Degraded("monitor source".into()));
        assert_eq!(
            backend.status(),
            CaptureStatus::Degraded("monitor source".into())
        );
        backend.set_status(CaptureStatus::Unavailable("no protocol".into()));
        assert_eq!(
            backend.status(),
            CaptureStatus::Unavailable("no protocol".into())
        );
    }

    #[test]
    fn window_source_follows_its_script() {
        let mut source = FakeWindowSource::new();
        source.push_none();
        source.push_window(window());
        source.push_error(CaptureError::NoGameWindow);
        assert_eq!(source.find(), Ok(None));
        assert_eq!(source.find().unwrap().unwrap().app_id, "warframe.x64.exe");
        assert_eq!(source.find(), Err(CaptureError::NoGameWindow));
        assert_eq!(source.find(), Ok(None));
        assert_eq!(source.finds(), 4);
    }

    #[test]
    fn fixed_window_source_answers_after_the_script() {
        let mut source = FakeWindowSource::fixed(window());
        source.push_none();
        assert_eq!(source.find(), Ok(None));
        assert!(source.find().unwrap().is_some());
        assert!(source.find().unwrap().is_some());
    }
}
