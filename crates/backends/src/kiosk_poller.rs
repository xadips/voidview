//! Live kiosk backend: paced capture, scroll estimation and parallel label recognition.
//! Unchanged slots are reused; locator misses invalidate reads while the log controls visit presence.

#[cfg(test)]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use capture::{BufferRect, CaptureError, Frame};
use hud_geometry::kiosk::Layout;
use platform::paths::Paths;
use recognize::choice::{self, KIOSK_WORKERS, Locations};
use recognize::engine::EngineFactory;
use recognize::interface::Interface;
use recognize::kiosk::scroll::{FRAME_DELTA_MAX, MIN_PEAK_RATIO, estimate_dy, to_design_px_in};
use recognize::kiosk::{
    Look, PersistentLook, ReadOptions, SlotCache, label_offset_with, row_profiles_for,
};
use recognize::{CandidateSet, ImageView, PixelFormat};
#[cfg(test)]
use runtime::CancelToken;
use runtime::kiosk_poller::{
    ChipRect, KioskBackend, KioskBasketRow, KioskCancel, KioskCell, KioskPoll, KioskRead,
    LookDecision, LookFailure, LookPolicy, LookReport, StartError,
};
use warframe_acquisition::RelicRewardIndex;

use crate::Options;
use crate::screen::Screen;

#[cfg(test)]
use runtime::kiosk_poller::{ABSENT_READS, MOTION_PRESENCE_INTERVAL, SETTLE_LOOKS};

/// How often the poll looks, in each state. The cadence is 60 ms
/// while the grid is moving or settling (a capture costs about 25 ms). A still grid is
/// checked every 150 ms, including after a read, to notice scrolling and basket edits promptly.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    pub motion: Duration,
    pub idle: Duration,
    pub after_read: Duration,
    pub grab_timeout: Duration,
}

impl Timing {
    pub(crate) const LIVE: Self = Self {
        motion: Duration::from_millis(60),
        idle: Duration::from_millis(150),
        after_read: Duration::from_millis(150),
        grab_timeout: crate::screen::GRAB_TIMEOUT,
    };
}

/// What a poll needs that outlives one visit: the vocabulary and the engine row.
pub(crate) struct Reader {
    pub factory: Arc<dyn EngineFactory>,
    pub candidates: Arc<CandidateSet>,
    pub options: ReadOptions,
    pub engine: String,
}

struct Live {
    screen: Arc<Screen>,
    locations: Locations,
    timing: Timing,
}

pub(crate) fn backend(
    screen: &Arc<Screen>,
    paths: &Paths,
    _options: &Options,
) -> Arc<dyn KioskBackend> {
    Arc::new(Live {
        screen: Arc::clone(screen),
        locations: crate::ocr_locations(paths),
        timing: Timing::LIVE,
    })
}

/// Build the vocabulary from the collection's already loaded index.
fn load_reader(locations: &Locations, index: &RelicRewardIndex) -> Result<Reader, StartError> {
    let candidates = CandidateSet::new(index.reward_names().map(str::to_owned));
    if candidates.is_empty() {
        return Err(StartError::Failed(
            "the item catalogue holds no relic rewards".into(),
        ));
    }
    let chosen = choice::kiosk_workers(locations)
        .map_err(|error| StartError::Failed(format!("no OCR engine can start: {error}")))?;
    Ok(Reader {
        engine: choice::ENGINE_LABEL.to_owned(),
        options: chosen.read,
        factory: Arc::from(chosen.factory),
        candidates: Arc::new(candidates),
    })
}

impl KioskBackend for Live {
    fn start(&self) -> Result<Box<dyn KioskPoll>, StartError> {
        Err(StartError::Failed("the item catalogue is not ready".into()))
    }

    fn needs_catalogue(&self) -> bool {
        true
    }

    fn start_with_catalogue(
        &self,
        index: Option<Arc<RelicRewardIndex>>,
    ) -> Result<Box<dyn KioskPoll>, StartError> {
        let index =
            index.ok_or_else(|| StartError::Failed("the item catalogue is not ready".into()))?;
        Ok(Box::new(Poll::new(
            Arc::clone(&self.screen),
            Arc::new(load_reader(&self.locations, &index)?),
            self.timing,
        )))
    }

    fn release(&self) {
        self.screen.release();
    }
}

/// How the poll carries the previous look.
#[derive(Debug, Default)]
struct Carry {
    /// The grid strip's row profile of the previous look, `None` after a failed or blind look.
    profile: Option<Vec<f32>>,
    policy: LookPolicy,
    /// When the previous look ended and how soon the next may start.
    next_at: Option<Instant>,
    viewport: Option<(u32, u32, Interface)>,
    /// Last verified pane. Use a stationary crop for motion comparisons; OCR
    /// remeasures changed frames independently, including after scrolling.
    pane: Option<Layout>,
}

struct Poll {
    screen: Arc<Screen>,
    reader: Arc<Reader>,
    timing: Timing,
    cache: Arc<SlotCache>,
    workers: PersistentLook,
    carry: Carry,
    pixels: Vec<u8>,
    window_identity: Option<(u64, u32)>,
    x11_identity: Option<(u32, Option<u32>)>,
    portal_generation: Option<u64>,
    foreign_toplevel: Option<Box<str>>,
}

impl std::fmt::Debug for Poll {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Poll")
            .field("engine", &self.reader.engine)
            .field("carry", &self.carry)
            .finish_non_exhaustive()
    }
}

impl Poll {
    fn new(screen: Arc<Screen>, reader: Arc<Reader>, timing: Timing) -> Self {
        Self {
            screen,
            workers: PersistentLook::new(reader.factory.clone(), KIOSK_WORKERS),
            reader,
            timing,
            cache: Arc::new(SlotCache::new()),
            carry: Carry::default(),
            pixels: Vec::new(),
            window_identity: None,
            x11_identity: None,
            portal_generation: None,
            foreign_toplevel: None,
        }
    }

    /// Waits until the previous look's interval has passed; false once `cancel` is set.
    fn pace(&self, cancel: &KioskCancel<'_>) -> bool {
        while let Some(at) = self.carry.next_at {
            let now = Instant::now();
            if now >= at {
                break;
            }
            if cancel.is_cancelled() {
                return false;
            }
            if !cancel.sleep(at - now) {
                return false;
            }
        }
        !cancel.is_cancelled()
    }

    fn interface(&self) -> Interface {
        // Full is omitted from EE.cfg. Reward-card bars are not a kiosk scale signal.
        self.screen.interface().unwrap_or(Interface::Full)
    }

    fn capture(&mut self, cancel: &KioskCancel<'_>) -> Result<(Frame, u32, u32), LookFailure> {
        let frame = self
            .screen
            .grab_unless(self.timing.grab_timeout, || cancel.is_cancelled())
            .ok_or_else(|| LookFailure::new("the kiosk poll was stopped"))?
            .map_err(capture_failure)?;
        kiosk_frame_gate(&frame)?;
        let size = frame.geometry().buffer_px();
        let rect = BufferRect::new(0, 0, size.width, size.height);
        frame
            .rgba8(rect, &mut self.pixels)
            .map_err(|_| LookFailure::new("the captured frame could not be decoded"))?;
        Ok((frame, size.width, size.height))
    }
}

/// Reject frames that can contain the overlay before decoding or recognition.
///
/// # Errors
///
/// Returns an overlay-possible failure when the source can contain the overlay.
fn kiosk_frame_gate(frame: &Frame) -> Result<(), LookFailure> {
    if frame.geometry().source().may_contain_overlay() {
        Err(LookFailure::overlay_possible())
    } else {
        Ok(())
    }
}

fn capture_failure(error: CaptureError) -> LookFailure {
    LookFailure::new(format!("capture failed: {error}"))
}

fn label(interface: Interface) -> String {
    match interface {
        Interface::Full => "full".to_owned(),
        Interface::Legacy => "legacy".to_owned(),
        Interface::Custom(permille) => format!("custom {}%", f32::from(permille) / 10.0),
    }
}

impl KioskPoll for Poll {
    fn look(&mut self, cancel: &KioskCancel<'_>) -> Result<LookReport, LookFailure> {
        if !self.pace(cancel) {
            return Err(LookFailure::new("the kiosk poll was stopped"));
        }
        let started = Instant::now();
        let (frame, width, height) = match self.capture(cancel) {
            Ok(captured) => captured,
            Err(failure) => {
                if failure.kind == runtime::kiosk_poller::LookFailureKind::OverlayPossible {
                    self.reset();
                }
                // The next look has nothing to compare with.
                self.carry.profile = None;
                self.carry.policy.still_looks = 0;
                self.carry.policy.absent_reads = 0;
                self.carry.policy.motion_presence_looks = 0;
                self.carry.next_at = Some(Instant::now() + self.timing.after_read);
                return Err(failure);
            }
        };
        let identity = frame.geometry().win32_window();
        if self.window_identity != identity
            || self.x11_identity != frame.geometry().x11_window()
            || self.portal_generation != frame.geometry().portal_generation()
            || self.foreign_toplevel.as_deref() != frame.geometry().foreign_toplevel()
        {
            self.reset();
        }
        self.window_identity = identity;
        self.x11_identity = frame.geometry().x11_window();
        self.portal_generation = frame.geometry().portal_generation();
        self.foreign_toplevel = frame.geometry().foreign_toplevel().map(Into::into);
        let geometry = Some(frame.geometry().clone());
        let pixels = std::mem::take(&mut self.pixels);
        let result = self.look_at(
            &ImageView::new(
                width,
                height,
                width as usize * 4,
                PixelFormat::Rgba8,
                &pixels,
            )
            .map_err(|_| LookFailure::new("the captured frame has an unusable size"))?,
        );
        self.pixels = pixels;
        if !self.screen.frame_current(frame.geometry()) {
            self.reset();
            return Err(capture_failure(CaptureError::SourceLost));
        }
        let outcome = result?;
        Ok(LookReport {
            geometry,
            scroll: outcome.scroll,
            read: outcome.read,
            revalidated: outcome.revalidated,
            grid_absent: outcome.grid_absent,
            latency: started.elapsed(),
            engine: self.reader.engine.clone(),
            interface: outcome.interface,
        })
    }

    fn reset(&mut self) {
        self.carry = Carry::default();
        self.cache = Arc::new(SlotCache::new());
        self.window_identity = None;
        self.portal_generation = None;
        self.foreign_toplevel = None;
    }
}

struct Outcome {
    scroll: Option<i32>,
    read: Option<KioskRead>,
    revalidated: bool,
    grid_absent: bool,
    interface: String,
}

/// Reuses the ordinary kiosk settling and scrolling policy on a shared captured frame.
pub(crate) struct ManualPoll(Poll);

pub(crate) struct ManualLook {
    pub read: Option<KioskRead>,
    pub revalidated: bool,
    pub moved: bool,
    pub grid_absent: bool,
    pub interface: String,
}

impl ManualPoll {
    pub fn new(
        screen: Arc<Screen>,
        locations: &Locations,
        index: &RelicRewardIndex,
    ) -> Result<Self, StartError> {
        let reader = Arc::new(load_reader(locations, index)?);
        Ok(Self(Poll::new(screen, reader, Timing::LIVE)))
    }

    pub fn look(&mut self, frame: &ImageView<'_>) -> Result<ManualLook, LookFailure> {
        let interface = self.0.interface();
        if interface != Interface::Full {
            return Ok(ManualLook {
                read: None,
                revalidated: false,
                moved: true,
                grid_absent: false,
                interface: label(interface),
            });
        }
        let outcome = self.0.look_at(frame)?;
        let salt = match outcome.interface.as_str() {
            "full" => 1,
            "legacy" => 2,
            _ => 0,
        };
        let same_read = salt != 0 && self.0.carry.policy.read_hash == Some(frame.pixel_hash(salt));
        Ok(ManualLook {
            read: outcome.read,
            revalidated: outcome.revalidated || same_read,
            moved: outcome.scroll != Some(0),
            grid_absent: outcome.grid_absent,
            interface: outcome.interface,
        })
    }
}

impl Poll {
    /// Records one independent locator miss; a returned absence invalidates both caches.
    fn missed_grid(&mut self) -> bool {
        let absent = self.carry.policy.missed();
        if absent {
            self.cache = Arc::new(SlotCache::new());
            if self.carry.pane.take().is_some() {
                self.carry.profile = None;
            }
        }
        absent
    }

    fn look_at(&mut self, frame: &ImageView<'_>) -> Result<Outcome, LookFailure> {
        let interface = self.interface();
        let viewport = (frame.width(), frame.height(), interface);
        if self.carry.viewport.is_some_and(|old| old != viewport) {
            self.carry = Carry::default();
            self.cache = Arc::new(SlotCache::new());
        }
        self.carry.viewport = Some(viewport);
        let named = label(interface);
        let Some(layout) = Layout::new(interface, frame.width(), frame.height()) else {
            return Err(LookFailure::new(format!(
                "the {named} interface has no kiosk layout at {}x{}",
                frame.width(),
                frame.height()
            )));
        };
        let luma = recognize::kiosk::prep::FrameLuma::new(frame);
        let luma = luma.view();
        let tracking = self.carry.pane.unwrap_or(layout);
        let profile = row_profiles_for(&luma, &tracking);
        let rows = profile.len();
        // Frame to frame: only pixels that moved between two looks count, so a still screen is
        // still at any offset from anything.
        let delta = match &self.carry.profile {
            Some(previous) => estimate_dy(previous, &profile, FRAME_DELTA_MAX, MIN_PEAK_RATIO),
            None => Some(0),
        };
        self.carry.profile = Some(profile);
        match self.carry.policy.advance(delta) {
            LookDecision::Motion {
                rows: moved,
                inspect_presence,
            } => {
                return Ok(self.motion_outcome(&tracking, rows, moved, inspect_presence, named));
            }
            LookDecision::Settling => {
                self.carry.next_at = Some(Instant::now() + self.timing.motion);
                return Ok(Outcome {
                    scroll: Some(0),
                    read: None,
                    revalidated: false,
                    grid_absent: false,
                    interface: named,
                });
            }
            LookDecision::Unmeasured => {
                self.carry.next_at = Some(Instant::now() + self.timing.motion);
                return Ok(Outcome {
                    scroll: None,
                    read: None,
                    revalidated: false,
                    grid_absent: false,
                    interface: named,
                });
            }
            LookDecision::Read => {}
        }
        let measured = delta.map(|_| 0);

        // A settled grid whose pixels read already costs nothing more.
        let salt = match interface {
            Interface::Full => 1,
            Interface::Legacy => 2,
            Interface::Custom(permille) => u64::from(permille) + 3,
        };
        let hash = frame.pixel_hash(salt);
        if self.carry.policy.reusable(measured.is_some(), hash) {
            self.carry.next_at = Some(Instant::now() + self.timing.idle);
            return Ok(Outcome {
                scroll: Some(0),
                read: None,
                revalidated: true,
                grid_absent: false,
                interface: named,
            });
        }

        let options = ReadOptions {
            interface,
            ..self.reader.options
        };
        let looked = self
            .workers
            .look(
                frame,
                &luma,
                self.reader.candidates.clone(),
                options,
                self.cache.clone(),
            )
            .map_err(|error| {
                self.carry.policy.absent_reads = 0;
                LookFailure::new(format!("reading the kiosk failed: {error}"))
            })?;
        let Some(looked) = looked else {
            // A single miss can be animation or a filtered grid. Repeated locator misses
            // are independent evidence of absence even if the strip measures zero motion.
            let grid_absent = self.missed_grid();
            self.carry.policy.still_looks = 0;
            self.carry.policy.unmeasured_looks = 0;
            self.carry.next_at = Some(Instant::now() + self.timing.motion);
            return Ok(Outcome {
                scroll: measured,
                read: None,
                revalidated: false,
                grid_absent,
                interface: named,
            });
        };
        if looked.layout != tracking {
            self.carry.pane = looked.layout.grid().map(Layout::measured);
            self.carry.profile = Some(row_profiles_for(&luma, &looked.layout));
        }
        self.carry.policy.read_succeeded(hash);
        self.carry.next_at = Some(Instant::now() + self.timing.after_read);
        Ok(Outcome {
            scroll: measured,
            read: Some(read_of(&looked)),
            revalidated: false,
            grid_absent: false,
            interface: named,
        })
    }

    fn motion_outcome(
        &mut self,
        layout: &Layout,
        rows: usize,
        moved: i32,
        inspect_presence: bool,
        interface: String,
    ) -> Outcome {
        let mut grid_absent = false;
        if inspect_presence {
            let profile = self.carry.profile.as_ref().expect("profile just stored");
            let at = layout.label_anchors(profile.len());
            if label_offset_with(
                profile,
                at.strip_top,
                at.first_top,
                at.pitch,
                at.band,
                layout.label_contrast(),
            )
            .is_some()
            {
                self.carry.policy.absent_reads = 0;
            } else {
                grid_absent = self.missed_grid();
            }
        }
        self.carry.next_at = Some(Instant::now() + self.timing.motion);
        Outcome {
            scroll: Some(to_design_px_in(moved, rows, layout.strip_design_height())),
            read: None,
            revalidated: false,
            grid_absent,
            interface,
        }
    }
}

fn rect(parts: Option<recognize::PixelRect>) -> ChipRect {
    let recognize::PixelRect {
        x,
        y,
        width,
        height,
    } = parts.unwrap_or(recognize::PixelRect::new(0, 0, 0, 0));
    ChipRect {
        x,
        y,
        width,
        height,
    }
}

fn read_of(looked: &Look) -> KioskRead {
    let layout = looked.layout;
    KioskRead {
        grid: layout.grid(),
        cells: looked
            .cells
            .iter()
            .map(|cell| KioskCell {
                col: cell.col as u32,
                row: cell.row as u32,
                name: cell.name.clone(),
                score: cell.score,
                rect: rect(layout.grid_label_rect(cell.col, cell.row, looked.located.dy)),
            })
            .collect(),
        basket: looked
            .basket
            .iter()
            .map(|row| KioskBasketRow {
                index: row.index as u32,
                name: row.name.clone(),
                quantity: row.quantity,
                score: row.score,
                rect: rect(layout.basket_label_rect(row.index)),
            })
            .collect(),
        scroll_dy: looked.scroll_dy,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use capture::fake::FakeBackend;
    use capture::{
        BackendKind, BufferSize, FrameGeometry, GameWindow, LogicalRect, OutputInfo, PixelLayout,
        Scale120, SourceKind, Transform, WindowHandle,
    };
    use recognize::engine::{OcrLine, OcrOutput, OcrWord};
    use recognize::fake::FakeFactory;
    use recognize::image::PixelRect;

    use super::*;

    const ZERO: Timing = Timing {
        motion: Duration::ZERO,
        idle: Duration::ZERO,
        after_read: Duration::ZERO,
        grab_timeout: Duration::from_millis(10),
    };

    #[derive(Clone)]
    struct Pixels {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    }

    fn corpus(set: &str, file: &str) -> Pixels {
        let path = corpus_test_data::corpus_data_dir()
            .join(set)
            .join("frames")
            .join(file);
        let bytes = std::fs::read(path).expect("corpus frame");
        let image = corpus_test_data::decode_png(&bytes).expect("corpus PNG");
        Pixels {
            width: image.width,
            height: image.height,
            rgba: image.rgba().expect("expanded PNG"),
        }
    }

    /// Mask label bands while retaining textured rows from the scrubbed kiosk frame.
    fn masked_kiosk() -> Pixels {
        let mut pixels = corpus("own-kiosk", "ducats-1440-full-1.png");
        let layout = Layout::new(Interface::Full, pixels.width, pixels.height).unwrap();
        let recognize::PixelRect {
            x,
            y,
            width: w,
            height: h,
        } = layout.grid_strip();
        for yy in y + 160..y + h {
            let start = (yy as usize * pixels.width as usize + x as usize) * 4;
            for pixel in pixels.rgba[start..start + w as usize * 4]
                .as_chunks_mut::<4>()
                .0
            {
                pixel[..3].fill(0);
            }
        }
        pixels
    }

    impl Pixels {
        /// The same screen with its rows moved down by `dy` between `top` and `bottom`.
        fn scrolled(&self, dy: i32, top: u32, bottom: u32) -> Self {
            let mut rgba = self.rgba.clone();
            let row = self.width as usize * 4;
            for y in top..bottom {
                let from = i64::from(y) - i64::from(dy);
                let from = from.clamp(i64::from(top), i64::from(bottom) - 1) as usize;
                rgba[y as usize * row..][..row].copy_from_slice(&self.rgba[from * row..][..row]);
            }
            Self {
                width: self.width,
                height: self.height,
                rgba,
            }
        }

        fn frame(&self, sequence: u64) -> Frame {
            self.frame_with_source(sequence, SourceKind::Window)
        }

        fn frame_with_source(&self, sequence: u64, source: SourceKind) -> Frame {
            self.frame_with_identity(sequence, source, None)
        }

        fn frame_with_identity(
            &self,
            sequence: u64,
            source: SourceKind,
            identity: Option<(u64, u32)>,
        ) -> Frame {
            let rect = LogicalRect::new(0, 0, self.width, self.height);
            let geometry = FrameGeometry::new(
                BufferSize::new(self.width, self.height),
                rect,
                OutputInfo {
                    name: "DP-1".into(),
                    logical_rect: rect,
                    scale: Scale120::ONE,
                },
                Scale120::ONE,
                Transform::Normal,
                source,
            )
            .unwrap();
            let geometry = match identity {
                Some((hwnd, pid)) => geometry.with_win32_window(hwnd, pid),
                None => geometry,
            };
            Frame::new(
                geometry,
                PixelLayout::Abgr8888,
                self.width * 4,
                self.rgba.clone().into(),
                sequence,
                Instant::now(),
                BackendKind::Fake,
            )
            .unwrap()
        }
    }

    fn window(width: u32, height: u32) -> GameWindow {
        let rect = LogicalRect::new(0, 0, width, height);
        GameWindow {
            handle: WindowHandle::Fake(1),
            app_id: "warframe.x64.exe".into(),
            title: "Warframe".into(),
            pid: None,
            logical_rect: rect,
            output: OutputInfo {
                name: "DP-1".into(),
                logical_rect: rect,
                scale: Scale120::ONE,
            },
            fullscreen: true,
        }
    }

    fn says(text: &str) -> OcrOutput {
        let bbox = PixelRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        OcrOutput {
            lines: vec![OcrLine {
                words: text
                    .split_whitespace()
                    .map(|word| OcrWord {
                        text: word.to_owned(),
                        confidence: 1.0,
                        bbox,
                        symbols: Vec::new(),
                    })
                    .collect(),
                bbox,
                confidence: 1.0,
            }],
            elapsed: Duration::ZERO,
        }
    }

    struct Rig {
        _dir: Option<tempfile::TempDir>,
        poll: Poll,
        factory: Arc<FakeFactory>,
        captures: capture::fake::FakeCounters,
    }

    /// A poll over scripted frames and an engine that reads every label as one part's name.
    fn make_rig(frames: Vec<Result<Pixels, CaptureError>>, ee_cfg: Option<&str>) -> Rig {
        let (width, height) = frames
            .iter()
            .find_map(|f| f.as_ref().ok().map(|p| (p.width, p.height)))
            .unwrap_or((1920, 1080));
        let frames = frames
            .into_iter()
            .enumerate()
            .map(|(sequence, frame)| frame.map(|pixels| pixels.frame(sequence as u64)))
            .collect();
        make_frame_rig(frames, width, height, ee_cfg)
    }

    fn make_frame_rig(
        frames: Vec<Result<Frame, CaptureError>>,
        width: u32,
        height: u32,
        ee_cfg: Option<&str>,
    ) -> Rig {
        let mut backend = FakeBackend::new();
        for frame in frames {
            match frame {
                Ok(frame) => backend.push_frame(frame),
                Err(error) => backend.push_error(error),
            }
        }
        let captures = backend.counters();
        let mut screen = Screen::new(
            Box::new(backend),
            Box::new(capture::fake::FakeWindowSource::fixed(window(
                width, height,
            ))),
        );
        let mut held = None;
        if let Some(text) = ee_cfg {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("EE.cfg");
            std::fs::write(&path, text).unwrap();
            screen = screen.with_ee_cfg(move || Some(path.clone()));
            held = Some(dir);
        }
        let factory = Arc::new(FakeFactory::new());
        factory.script().set_default(Ok(says("Ash Prime Systems")));
        let shared = Arc::clone(&factory);
        struct Shared(Arc<FakeFactory>);
        impl EngineFactory for Shared {
            fn name(&self) -> &'static str {
                self.0.name()
            }
            fn create(&self) -> Result<Box<dyn recognize::OcrEngine>, recognize::OcrError> {
                self.0.create()
            }
        }
        let reader = Arc::new(Reader {
            factory: Arc::new(Shared(shared)),
            candidates: Arc::new(CandidateSet::new([
                "Ash Prime Systems",
                "Atlas Prime Neuroptics",
            ])),
            options: ReadOptions::default(),
            engine: "fake/rten".into(),
        });
        Rig {
            _dir: held,
            poll: Poll::new(Arc::new(screen), reader, ZERO),
            factory,
            captures,
        }
    }

    fn look(rig: &mut Rig) -> Result<LookReport, LookFailure> {
        rig.poll
            .look(&KioskCancel::new(&CancelToken::new(), &CancelToken::new()))
    }

    fn requests(rig: &Rig) -> usize {
        rig.factory.script().requests().len()
    }

    #[test]
    fn automatic_and_manual_share_the_measured_grid_and_reset_on_resize() {
        let base = corpus("kiosk-calibration", "kiosk-open.png");
        let mut tall = Pixels {
            width: 1920,
            height: 1200,
            rgba: vec![0; 1920 * 1200 * 4],
        };
        let start = 60 * 1920 * 4;
        tall.rgba[start..start + base.rgba.len()].copy_from_slice(&base.rgba);
        let mut rig = make_rig(vec![Ok(tall.clone()), Ok(tall.clone())], None);
        assert!(look(&mut rig).unwrap().read.is_none());
        let automatic = look(&mut rig).unwrap().read.unwrap();
        let grid = automatic.grid.unwrap();
        let cell = automatic
            .cells
            .iter()
            .find(|c| (c.col, c.row) == (0, 0))
            .unwrap();
        let tile = grid.tile(0, 0).unwrap();
        assert_eq!(cell.rect.x, tile.x);
        assert_eq!(cell.rect.y + cell.rect.height, tile.y + tile.height);
        let mut poll = ManualPoll(make_rig(vec![], None).poll);
        let mut scan = |p: &Pixels| {
            poll.look(
                &ImageView::new(
                    p.width,
                    p.height,
                    p.width as usize * 4,
                    PixelFormat::Rgba8,
                    &p.rgba,
                )
                .unwrap(),
            )
            .unwrap()
        };
        assert!(scan(&tall).read.is_none());
        assert_eq!(scan(&tall).read.as_ref(), Some(&automatic));
        assert!(scan(&tall).revalidated);
        let resized = scan(&base);
        assert!(!resized.revalidated && resized.read.is_none());
        assert!(scan(&base).read.unwrap().grid.is_none());
    }

    #[test]
    fn manual_shared_frame_observes_settling_scroll_and_dismissal() {
        let base = corpus("kiosk-calibration", "kiosk-open.png");
        let moved = base.scrolled(40, 300, 1000);
        let blank = corpus("blank", "blank-black-1080p.png");
        let rig = make_rig(vec![Ok(base.clone())], None);
        let mut poll = ManualPoll(rig.poll);
        let mut look = |pixels: &Pixels| {
            let frame = ImageView::new(
                pixels.width,
                pixels.height,
                pixels.width as usize * 4,
                PixelFormat::Rgba8,
                &pixels.rgba,
            )
            .unwrap();
            poll.look(&frame).unwrap()
        };
        assert!(
            look(&base).read.is_none(),
            "the first still look only establishes a baseline"
        );
        assert!(
            look(&base).read.is_some(),
            "the second still look reads the grid"
        );
        assert!(
            look(&base).revalidated,
            "unchanged pixels retain their provenance"
        );
        assert!(look(&moved).moved, "scroll withdraws the old positions");
        assert!(
            look(&moved).read.is_none(),
            "the first still look after scrolling is unsettled"
        );
        assert!(
            look(&moved).read.is_some(),
            "the new positions require another still look"
        );
        let dismissed = look(&blank);
        assert!(
            dismissed.moved || !dismissed.revalidated,
            "dismissal withdraws the retained read immediately"
        );
    }

    #[test]
    fn a_change_between_the_old_hash_samples_triggers_a_new_read() {
        let original = corpus("kiosk-calibration", "kiosk-open.png");
        let mut changed = original.clone();
        let at = (changed.width as usize + 1) * 4;
        changed.rgba[at] ^= 1;
        let mut rig = make_rig(
            vec![
                Ok(original.clone()),
                Ok(original),
                Ok(changed.clone()),
                Ok(changed),
            ],
            None,
        );
        assert!(look(&mut rig).unwrap().read.is_none());
        assert!(look(&mut rig).unwrap().read.is_some());
        assert!(look(&mut rig).unwrap().read.is_none());
        assert!(look(&mut rig).unwrap().read.is_some());
    }

    #[test]
    fn overlay_possible_frames_are_refused_before_ocr_and_identical_window_recovers() {
        let mut pixels = corpus("kiosk-calibration", "kiosk-open.png");
        // Synthetic opaque chips on the same kiosk pixels in both source kinds.
        let (right, top) =
            hud_geometry::kiosk::tile_anchor(pixels.width, pixels.height, 0, 0).unwrap();
        let (left, top) = (right as u32 - 60, top as u32);
        for y in top..top + 20 {
            for x in left..left + 60 {
                let at = (y * pixels.width + x) as usize * 4;
                pixels.rgba[at..at + 4].copy_from_slice(&[255, 0, 255, 255]);
            }
        }
        let frames = [
            SourceKind::Window,
            SourceKind::Window,
            SourceKind::Output,
            SourceKind::Window,
            SourceKind::Window,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, source)| Ok(pixels.frame_with_source(i as u64, source)))
        .collect();
        let mut rig = make_frame_rig(frames, pixels.width, pixels.height, None);
        look(&mut rig).unwrap();
        let first = look(&mut rig).unwrap().read.expect("window reads");
        let before = requests(&rig);
        assert!(before > 0);
        rig.poll.pixels.fill(91);
        let failure = look(&mut rig).unwrap_err();
        assert_eq!(
            failure.kind,
            runtime::kiosk_poller::LookFailureKind::OverlayPossible
        );
        assert_eq!(requests(&rig), before, "no OCR on output");
        assert!(
            rig.poll.pixels.iter().all(|&byte| byte == 91),
            "no decode on output"
        );
        assert!(rig.poll.carry.policy.read_hash.is_none());
        look(&mut rig).unwrap();
        let restored = look(&mut rig).unwrap().read.expect("window reads again");
        assert_eq!(restored, first);
        assert!(requests(&rig) > before, "slot cache was invalidated");
    }

    #[test]
    fn a_still_kiosk_baselines_settles_reads_once_and_then_costs_no_engine_run() {
        let frame = || Ok(corpus("kiosk-calibration", "kiosk-open.png"));
        let mut rig = make_rig((0..6).map(|_| frame()).collect(), None);

        let first = look(&mut rig).unwrap();
        assert_eq!(first.scroll, Some(0), "the baseline is still");
        assert!(first.read.is_none(), "one still look is not settled");
        assert!(first.geometry.is_some());
        assert_eq!(requests(&rig), 0);

        let second = look(&mut rig).unwrap();
        let read = second.read.expect("two still looks read");
        assert_eq!(second.interface, "full");
        assert_eq!(second.engine, "fake/rten");
        assert!(!read.cells.is_empty(), "the grid read");
        assert!(
            read.cells
                .iter()
                .all(|cell| cell.name == "Ash Prime Systems"
                    && cell.rect.width > 0
                    && cell.rect.x + cell.rect.width <= 1920
                    && cell.rect.y + cell.rect.height <= 1080),
            "{:?}",
            read.cells
        );
        assert!(!read.basket.is_empty(), "the basket read");
        let after_read = requests(&rig);
        assert!(after_read > 0);

        for _ in 0..3 {
            let third = look(&mut rig).unwrap();
            assert_eq!(third.scroll, Some(0));
            assert!(third.read.is_none(), "unchanged pixels are not read again");
        }
        assert_eq!(requests(&rig), after_read);
        assert_eq!(rig.captures.captures(), 5);
    }

    #[test]
    fn another_window_cannot_reuse_kiosk_recognition() {
        let pixels = corpus("kiosk-calibration", "kiosk-open.png");
        let frames = [(1, 10), (1, 10), (1, 10), (1, 10), (2, 20), (2, 20)]
            .into_iter()
            .enumerate()
            .map(|(i, identity)| {
                Ok(pixels.frame_with_identity(i as u64, SourceKind::Window, Some(identity)))
            })
            .collect();
        let mut rig = make_frame_rig(frames, pixels.width, pixels.height, None);
        assert!(look(&mut rig).unwrap().read.is_none());
        assert!(look(&mut rig).unwrap().read.is_some());
        let prior = requests(&rig);
        assert!(look(&mut rig).unwrap().read.is_none());
        assert!(look(&mut rig).unwrap().revalidated);
        let changed = look(&mut rig).unwrap();
        assert!(!changed.revalidated && changed.read.is_none());
        assert!(look(&mut rig).unwrap().read.is_some());
        assert!(requests(&rig) > prior);
    }

    #[test]
    fn returning_to_same_pixels_confirms_the_retained_read_without_ocr() {
        let base = corpus("kiosk-calibration", "kiosk-open.png");
        let mut rig = make_rig(
            vec![
                Ok(base.clone()),
                Ok(base.clone()),
                Ok(base.scrolled(40, 300, 1000)),
                Ok(base.clone()),
                Ok(base.clone()),
                Ok(base),
            ],
            None,
        );
        look(&mut rig).unwrap();
        assert!(look(&mut rig).unwrap().read.is_some());
        let ocr = requests(&rig);
        assert!(
            look(&mut rig)
                .unwrap()
                .scroll
                .is_some_and(|dy| dy.abs() > 1)
        );
        assert!(
            look(&mut rig)
                .unwrap()
                .scroll
                .is_some_and(|dy| dy.abs() > 1)
        );
        assert!(!look(&mut rig).unwrap().revalidated);
        let confirmed = look(&mut rig).unwrap();
        assert!(confirmed.revalidated && confirmed.read.is_none());
        assert_eq!(confirmed.scroll, Some(0));
        assert_eq!(requests(&rig), ocr);
    }

    #[test]
    fn own_stationary_kiosk_stays_readable() {
        for (file, mode) in [
            ("ducats-1440-full-1.png", "DSM_FULL"),
            ("ducats-1440-full-2.png", "DSM_FULL"),
            ("ducats-1440-legacy-1.png", "DSM_MATCH_SCREEN"),
            ("ducats-1440-legacy-2.png", "DSM_MATCH_SCREEN"),
        ] {
            let cfg = format!("Flash.FlashDrawScaleMode={mode}\n");
            let mut rig = make_rig(
                (0..6).map(|_| Ok(corpus("own-kiosk", file))).collect(),
                Some(&cfg),
            );
            let scrolls: Vec<_> = (0..6).map(|_| look(&mut rig).unwrap().scroll).collect();
            assert_eq!(scrolls, vec![Some(0); 6], "{file}");
        }
    }

    #[test]
    fn stationary_scrubbed_kiosk_does_not_alternate_unreadable() {
        let pixels = masked_kiosk();
        let frames = (0..6)
            .map(|_| {
                Ok(Pixels {
                    width: pixels.width,
                    height: pixels.height,
                    rgba: pixels.rgba.clone(),
                })
            })
            .collect();
        let mut rig = make_rig(frames, Some("Flash.FlashDrawScaleMode=DSM_FULL\n"));
        let scrolls: Vec<_> = (0..6).map(|_| look(&mut rig).unwrap().scroll).collect();
        assert_eq!(scrolls, vec![Some(0); 6]);
    }

    #[test]
    fn a_moving_grid_reports_deltas_in_design_pixels_and_reads_nothing() {
        let still = corpus("kiosk-calibration", "kiosk-open.png");
        // The grid pane is 1080p's rows 290-1000 or so; move the tile rows by 40 px.
        let moved = still.scrolled(40, 300, 1000);
        let mut rig = make_rig(vec![Ok(still), Ok(moved)], None);
        look(&mut rig).unwrap();
        let scrolled = look(&mut rig).unwrap();
        let dy = scrolled.scroll.expect("a measurable shift");
        assert!((35..=45).contains(&dy), "{dy}");
        assert!(scrolled.read.is_none());
        assert_eq!(requests(&rig), 0);
    }

    #[test]
    fn sustained_motion_never_reads() {
        let base = corpus("kiosk-calibration", "kiosk-open.png");
        let frames = (0..9)
            .map(|k| Ok(base.scrolled(k * 20, 300, 1000)))
            .collect();
        let mut rig = make_rig(frames, None);
        look(&mut rig).unwrap();
        for _ in 1..9 {
            let moved = look(&mut rig).unwrap();
            let dy = moved.scroll.expect("each step is measurable");
            assert!((15..=25).contains(&dy), "{dy}");
            assert!(moved.read.is_none());
        }
        assert_eq!(requests(&rig), 0, "no engine run while the grid moves");
    }

    #[test]
    fn moving_non_grid_is_detected_without_ocr_and_motion_stays_measured() {
        let kiosk = || Ok(corpus("own-kiosk", "ducats-1440-full-1.png"));
        let other = masked_kiosk();
        let layout = Layout::new(Interface::Full, other.width, other.height).unwrap();
        let recognize::PixelRect { y, height: h, .. } = layout.grid_strip();
        let frames = (0..2)
            .map(|_| kiosk())
            .chain((0..32).map(|n| Ok(other.scrolled((n % 2) * 20, y, y + h))))
            .collect();
        let mut rig = make_rig(frames, Some("Flash.FlashDrawScaleMode=DSM_FULL\n"));
        look(&mut rig).unwrap();
        assert!(look(&mut rig).unwrap().read.is_some());
        let before = requests(&rig);
        let reports: Vec<_> = (0..32).map(|_| look(&mut rig).unwrap()).collect();
        assert!(
            reports
                .iter()
                .filter(|r| r.scroll.is_some_and(|dy| dy.abs() > 1))
                .count()
                >= 24
        );
        assert_eq!(reports.iter().filter(|r| r.grid_absent).count(), 1);
        assert_eq!(reports.iter().position(|r| r.grid_absent), Some(12));
        assert!(reports.iter().all(|r| r.read.is_none()));
        assert_eq!(requests(&rig), before, "presence checks do not run OCR");
    }

    #[test]
    fn ordinary_scrolling_keeps_grid_present_without_ocr() {
        let base = corpus("kiosk-calibration", "kiosk-open.png");
        let frames = (0..2)
            .map(|_| Ok(corpus("kiosk-calibration", "kiosk-open.png")))
            .chain((0..24).map(|n| Ok(base.scrolled((n % 2) * 20, 300, 1000))))
            .collect();
        let mut rig = make_rig(frames, None);
        look(&mut rig).unwrap();
        assert!(look(&mut rig).unwrap().read.is_some());
        let before = requests(&rig);
        let reports: Vec<_> = (0..24).map(|_| look(&mut rig).unwrap()).collect();
        assert!(
            reports
                .iter()
                .filter(|r| r.scroll.is_some_and(|dy| dy.abs() > 1))
                .count()
                >= 22
        );
        assert!(reports.iter().all(|r| !r.grid_absent && r.read.is_none()));
        assert_eq!(requests(&rig), before);
    }

    #[test]
    fn unsampled_still_look_preserves_motion_check_schedule() {
        let base = corpus("kiosk-calibration", "kiosk-open.png");
        let frames = (0..3)
            .map(|_| Ok(corpus("kiosk-calibration", "kiosk-open.png")))
            .chain([Ok(base.scrolled(20, 300, 1000))])
            .collect();
        let mut rig = make_rig(frames, None);
        look(&mut rig).unwrap();
        assert!(look(&mut rig).unwrap().read.is_some());
        rig.poll.carry.policy.motion_presence_looks = MOTION_PRESENCE_INTERVAL - 1;
        rig.poll.carry.policy.absent_reads = ABSENT_READS - 1;
        assert_eq!(look(&mut rig).unwrap().scroll, Some(0));
        assert_eq!(
            rig.poll.carry.policy.motion_presence_looks,
            MOTION_PRESENCE_INTERVAL - 1
        );
        let moved = look(&mut rig).unwrap();
        assert!(moved.scroll.is_some_and(|dy| dy.abs() > 1));
        assert!(!moved.grid_absent);
        assert_eq!(rig.poll.carry.policy.motion_presence_looks, 0);
        assert_eq!(
            rig.poll.carry.policy.absent_reads, 0,
            "a located grid ends the miss streak"
        );
    }

    #[test]
    fn a_stopped_scroll_reads_at_the_located_offset_after_the_settle_looks() {
        let base = corpus("kiosk-calibration", "kiosk-open.png");
        let moved = || Ok(base.scrolled(40, 300, 1000));
        let mut rig = make_rig(
            vec![
                Ok(corpus("kiosk-calibration", "kiosk-open.png")),
                moved(),
                moved(),
                moved(),
                moved(),
            ],
            None,
        );
        look(&mut rig).unwrap();
        let motion = look(&mut rig).unwrap();
        assert!((35..=45).contains(&motion.scroll.unwrap()));
        let first_still = look(&mut rig).unwrap();
        assert_eq!(first_still.scroll, Some(0));
        assert!(first_still.read.is_none(), "one still look is not settled");
        let settled = look(&mut rig).unwrap();
        assert_eq!(settled.scroll, Some(0));
        let read = settled.read.expect("the stopped grid reads");
        assert!(!read.cells.is_empty());
        // The offset is the locator's, the same one a fresh poll finds on that frame.
        let mut fresh = make_rig(
            vec![
                Ok(base.scrolled(40, 300, 1000)),
                Ok(base.scrolled(40, 300, 1000)),
            ],
            None,
        );
        look(&mut fresh).unwrap();
        let again = look(&mut fresh).unwrap().read.expect("reads");
        assert_eq!(read.scroll_dy, again.scroll_dy);
    }

    #[test]
    fn an_empty_read_after_motion_is_an_unreadable_look_and_keeps_the_poll_going() {
        let base = corpus("kiosk-calibration", "kiosk-open.png");
        let blank = || Ok(corpus("blank", "blank-black-1080p.png"));
        let mut rig = make_rig(
            vec![
                Ok(corpus("kiosk-calibration", "kiosk-open.png")),
                Ok(base.scrolled(40, 300, 1000)),
                blank(),
                blank(),
                blank(),
            ],
            None,
        );
        look(&mut rig).unwrap();
        look(&mut rig).unwrap();
        for _ in 0..3 {
            let report = look(&mut rig).expect("an empty screen is not a failure");
            assert!(report.read.is_none());
        }
        assert_eq!(requests(&rig), 0);
    }

    #[test]
    fn a_screen_with_no_kiosk_reads_nothing_and_is_an_unreadable_look() {
        let blank = || Ok(corpus("blank", "blank-black-1080p.png"));
        let mut rig = make_rig(vec![blank(), blank(), blank()], None);
        look(&mut rig).unwrap();
        let second = look(&mut rig).unwrap();
        assert!(second.read.is_none());
        assert_eq!(second.scroll, None, "blind, not still");
        assert_eq!(requests(&rig), 0, "no label bands, no engine run");
    }

    #[test]
    fn sustained_non_kiosk_frames_clear_a_read_and_identical_kiosk_recovers() {
        let kiosk = || Ok(corpus("own-kiosk", "ducats-1440-full-1.png"));
        let other = || Ok(masked_kiosk());
        let mut rig = make_rig(
            (0..2)
                .map(|_| kiosk())
                .chain((0..12).map(|_| other()))
                .chain((0..6).map(|_| kiosk()))
                .collect(),
            Some("Flash.FlashDrawScaleMode=DSM_FULL\n"),
        );
        look(&mut rig).unwrap();
        let original = look(&mut rig).unwrap().read.expect("kiosk read");
        assert!(!original.cells.is_empty());
        let mut reports = Vec::new();
        for _ in 0..12 {
            reports.push(look(&mut rig).unwrap());
        }
        assert!(
            reports.iter().any(|r| r.grid_absent && r.scroll == Some(0)),
            "absence must be reported even with measured stillness: {reports:?}"
        );
        assert!(reports.iter().all(|r| r.read.is_none()));
        let mut restored = None;
        for _ in 0..6 {
            let report = look(&mut rig).unwrap();
            if report.read.is_some() {
                restored = report.read;
            }
        }
        assert_eq!(
            restored,
            Some(original),
            "identical kiosk frame must be read again"
        );
    }

    #[test]
    fn cached_grid_breaks_a_miss_streak() {
        let frame = || Ok(corpus("kiosk-calibration", "kiosk-open.png"));
        let mut rig = make_rig((0..4).map(|_| frame()).collect(), None);
        look(&mut rig).unwrap();
        assert!(look(&mut rig).unwrap().read.is_some());
        rig.poll.carry.policy.absent_reads = ABSENT_READS - 1;
        look(&mut rig).unwrap();
        let cached = look(&mut rig).unwrap();
        assert!(cached.read.is_none());
        assert!(!cached.grid_absent);
        assert_eq!(rig.poll.carry.policy.absent_reads, 0);
    }

    #[test]
    fn reward_frame_also_reports_absence_without_measurable_scroll() {
        let kiosk = || Ok(corpus("own-kiosk", "ducats-1440-full-1.png"));
        let other = || Ok(corpus("own-reward", "reward-1440-full-1.png"));
        let mut rig = make_rig(
            (0..2)
                .map(|_| kiosk())
                .chain((0..12).map(|_| other()))
                .collect(),
            Some("Flash.FlashDrawScaleMode=DSM_FULL\n"),
        );
        look(&mut rig).unwrap();
        assert!(look(&mut rig).unwrap().read.is_some());
        let reports: Vec<_> = (0..12).map(|_| look(&mut rig).unwrap()).collect();
        assert_eq!(
            reports
                .iter()
                .filter(|r| r.grid_absent && r.scroll.is_none())
                .count(),
            1
        );
        assert!(reports.iter().all(|r| r.read.is_none()));
    }

    #[test]
    fn a_capture_failure_is_a_failure_and_the_next_look_starts_over() {
        let frame = || Ok(corpus("kiosk-calibration", "kiosk-open.png"));
        let mut rig = make_rig(
            vec![frame(), Err(CaptureError::SourceLost), frame(), frame()],
            None,
        );
        look(&mut rig).unwrap();
        let failure = look(&mut rig).unwrap_err();
        assert!(failure.message.contains("capture failed"), "{failure}");
        let after = look(&mut rig).unwrap();
        assert_eq!(after.scroll, Some(0), "a fresh baseline after the failure");
        assert!(after.read.is_none());
        assert!(look(&mut rig).unwrap().read.is_some());
    }

    #[test]
    fn a_reset_forgets_the_last_read_so_the_rebuilt_grid_reads_again() {
        let frame = || Ok(corpus("kiosk-calibration", "kiosk-open.png"));
        let mut rig = make_rig((0..8).map(|_| frame()).collect(), None);
        look(&mut rig).unwrap();
        assert!(look(&mut rig).unwrap().read.is_some());
        assert!(look(&mut rig).unwrap().read.is_none());
        rig.poll.reset();
        look(&mut rig).unwrap();
        assert!(look(&mut rig).unwrap().read.is_some());
    }

    #[test]
    fn the_interface_comes_from_ee_cfg_and_a_mode_without_a_layout_fails_loudly() {
        let frame = || Ok(corpus("kiosk-calibration", "kiosk-open.png"));
        // Legacy has a measured layout at 2560x1440 only.
        let mut rig = make_rig(
            vec![frame()],
            Some("Flash.FlashDrawScaleMode=DSM_MATCH_SCREEN\n"),
        );
        let failure = look(&mut rig).unwrap_err();
        assert!(failure.message.contains("legacy"), "{failure}");

        let mut rig = make_rig(
            vec![frame()],
            Some("Flash.FlashDrawScaleMode=DSM_CUSTOM\nFlash.FlashDrawScale=0.75\n"),
        );
        let failure = look(&mut rig).unwrap_err();
        assert!(failure.message.contains("custom 75%"), "{failure}");
    }

    #[test]
    fn a_cancelled_poll_stops_waiting_for_its_interval() {
        let mut rig = make_rig(vec![Ok(corpus("blank", "blank-black-1080p.png"))], None);
        rig.poll.timing = Timing::LIVE;
        rig.poll.carry.next_at = Some(Instant::now() + Duration::from_secs(3600));
        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(
            rig.poll
                .look(&KioskCancel::new(&cancel, &CancelToken::new()))
                .is_err()
        );
        assert_eq!(rig.captures.captures(), 0);
    }

    #[test]
    fn the_live_backend_without_a_catalogue_says_so_and_reads_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        let screen = Arc::new(Screen::wayland());
        let backend = backend(&screen, &paths, &Options::new(crate::Monitor::Idle, true));
        match backend.start() {
            Err(StartError::Failed(message)) => assert!(message.contains("catalogue"), "{message}"),
            Err(StartError::Unavailable) => panic!("a live backend is available"),
            Ok(_) => panic!("there is no catalogue"),
        }
    }

    /// Measures a look with the real engines, on the corpus's kiosk frames. Needs the models:
    /// `VOIDVIEW_MODELS_DIR=... cargo test --release -p backends -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the OCR models"]
    fn measured_look_latency_on_corpus_frames() {
        let Some(models) = std::env::var_os(crate::MODELS_ENV) else {
            panic!("set {}", crate::MODELS_ENV);
        };
        let chosen =
            choice::kiosk_workers(&Locations::with_models(PathBuf::from(models))).expect("engine");
        let manifest = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../corpus/data/kiosk-calibration/manifest.json"),
        )
        .unwrap();
        let names: Vec<String> = manifest
            .lines()
            .filter_map(|line| line.trim().strip_prefix("\"name\": \""))
            .filter_map(|rest| rest.strip_suffix("\",").or_else(|| rest.strip_suffix('"')))
            .map(str::to_owned)
            .collect();
        assert!(names.len() > 20, "{}", names.len());
        let reader = Arc::new(Reader {
            engine: choice::ENGINE_LABEL.to_owned(),
            options: chosen.read,
            factory: Arc::from(chosen.factory),
            candidates: Arc::new(CandidateSet::new(names)),
        });
        let mut cold = Vec::new();
        let mut cached = Vec::new();
        for _ in 0..8 {
            let mut rig = make_rig(
                (0..4)
                    .map(|_| Ok(corpus("kiosk-calibration", "kiosk-open.png")))
                    .collect(),
                None,
            );
            rig.poll.workers = PersistentLook::new(reader.factory.clone(), KIOSK_WORKERS);
            rig.poll.reader = Arc::clone(&reader);
            look(&mut rig).unwrap();
            let read = look(&mut rig).unwrap();
            let cells = read.read.as_ref().map_or(0, |r| r.cells.len());
            assert!(cells > 0);
            cold.push(read.latency);
            // The same pixels after a rebuild that kept the cache: what a re-look costs.
            rig.poll.carry.policy.read_hash = None;
            rig.poll.carry.policy.still_looks = SETTLE_LOOKS;
            cached.push(look(&mut rig).unwrap().latency);
        }
        let stat = |mut v: Vec<Duration>| {
            v.sort();
            (v[v.len() / 2], v[v.len() - 1])
        };
        eprintln!(
            "look latency (median, max): cold {:?}, cached {:?}",
            stat(cold),
            stat(cached)
        );
    }
}
