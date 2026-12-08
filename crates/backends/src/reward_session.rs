//! Live reward backend. A worker owns the non-Send OCR engine; reads share a verified factory,
//! choose the interface from EE.cfg or screen search, and cache unchanged title bands. Capture is
//! released when the burst ends or the reader drops.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use capture::{BufferRect, CaptureError};
use platform::paths::Paths;
use recognize::choice::{self, Locations};
use recognize::interface::Interface;
use recognize::reward::{
    CardCandidates, FrameCache, MAX_CARDS, ReadFailure, ReadOptions, RewardEntry,
    card_block_left_in, card_block_width_in,
};
use recognize::{EngineFactory, ImageView, OcrEngine, OcrError, PixelFormat};
use runtime::reward_session::{
    Candidates, Read, ReadCard, ReadError, ReadRequest, RewardBackend, RewardReader, Timing,
};

use crate::Options;
use crate::screen::Screen;

pub(crate) fn backend(
    screen: &Arc<Screen>,
    paths: &Paths,
    _options: &Options,
) -> Arc<dyn RewardBackend> {
    let at = crate::ocr_locations(paths);
    Arc::new(ScreenReward::new(Arc::clone(screen), move || load(&at)))
}

/// The engine factory and how the chosen row reads titles.
struct Loaded {
    factory: Arc<dyn EngineFactory>,
    options: ReadOptions,
}

fn load(at: &Locations) -> Result<Loaded, OcrError> {
    let chosen = choice::reward(at)?;
    Ok(Loaded {
        factory: Arc::from(chosen.factory),
        options: chosen.read,
    })
}

/// Use the same pinned model selection as the live reader, without creating its engine.
pub(crate) fn check_models(at: &Locations) -> Result<(), OcrError> {
    load(at).map(|_| ())
}

type Loader = Box<dyn Fn() -> Result<Loaded, OcrError> + Send + Sync>;

pub(crate) struct ScreenReward {
    screen: Arc<Screen>,
    load: Loader,
    loaded: Mutex<Option<Arc<Loaded>>>,
    timing: Timing,
}

impl ScreenReward {
    fn new(
        screen: Arc<Screen>,
        load: impl Fn() -> Result<Loaded, OcrError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            screen,
            load: Box::new(load),
            loaded: Mutex::new(None),
            timing: Timing::LIVE,
        }
    }

    /// The verified factory, loaded on the first burst and kept; a failed load is tried again on
    /// the next (the models may have been fetched since).
    fn loaded(&self) -> Result<Arc<Loaded>, ReadError> {
        let mut loaded = self.loaded.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(loaded) = loaded.as_ref() {
            return Ok(Arc::clone(loaded));
        }
        let fresh = Arc::new((self.load)().map_err(unavailable)?);
        *loaded = Some(Arc::clone(&fresh));
        Ok(fresh)
    }
}

fn unavailable(error: OcrError) -> ReadError {
    // `OcrError` messages are fixed strings: no paths, no engine text.
    match error {
        OcrError::ModelMissing => ReadError::ModelMissing,
        other => ReadError::Unavailable(other.to_string()),
    }
}

impl RewardBackend for ScreenReward {
    fn open(&self) -> Result<Box<dyn RewardReader>, ReadError> {
        let loaded = self.loaded()?;
        let engine = loaded.factory.create().map_err(unavailable)?;
        Ok(Box::new(Reader {
            screen: Arc::clone(&self.screen),
            engine,
            base: loaded.options,
            caches: Vec::new(),
            window_identity: None,
            x11_identity: None,
            portal_generation: None,
            foreign_toplevel: None,
            pixels: Vec::new(),
            entries: None,
            known: None,
        }))
    }

    fn timing(&self) -> Timing {
        self.timing
    }
}

/// A request's candidates as the matcher takes them.
struct Entries {
    from: Candidates,
    pool: Vec<RewardEntry>,
    catalogue: Vec<RewardEntry>,
}

struct Reader {
    screen: Arc<Screen>,
    engine: Box<dyn OcrEngine>,
    base: ReadOptions,
    /// One cache per interface tried: a ladder of reads would otherwise evict each other's.
    caches: Vec<(Interface, Option<usize>, FrameCache)>,
    window_identity: Option<Option<(u64, u32)>>,
    x11_identity: Option<(u32, Option<u32>)>,
    portal_generation: Option<u64>,
    foreign_toplevel: Option<Box<str>>,
    /// The frame as RGBA8, reused between reads.
    pixels: Vec<u8>,
    entries: Option<Entries>,
    /// The interface a read last succeeded in, tried first from then on.
    known: Option<Interface>,
}

fn failed(reason: &str, routine: bool) -> ReadError {
    ReadError::Failed {
        reason: reason.to_owned(),
        routine,
    }
}

/// Capture errors by what the player can do about them. The messages are fixed: a backend's own
/// text may carry socket paths.
fn capture_failure(error: &CaptureError) -> ReadError {
    match error {
        CaptureError::NoGameWindow => failed("no game window found", false),
        CaptureError::Unsupported(what) => {
            ReadError::Unavailable(format!("screen capture is not supported here: {what}"))
        }
        CaptureError::PermissionDenied(what) => {
            ReadError::Unavailable(format!("screen capture was denied: {what}"))
        }
        CaptureError::SourceLost => failed("the capture source was lost", false),
        CaptureError::Timeout => failed("the capture timed out", false),
        CaptureError::Resized { .. } | CaptureError::GeometryMismatch(_) => {
            failed("the game window changed while it was captured", false)
        }
        CaptureError::Backend(_) => failed("the capture backend failed", false),
    }
}

/// The entries of `candidates`, rebuilt only when they changed.
fn entries_of<'a>(slot: &'a mut Option<Entries>, candidates: &Candidates) -> &'a Entries {
    if slot.as_ref().is_none_or(|e| e.from != *candidates) {
        let entry = |name: &String| RewardEntry::new(name.as_str(), 0);
        *slot = Some(Entries {
            from: candidates.clone(),
            pool: candidates.pool.iter().map(entry).collect(),
            catalogue: candidates.catalogue.iter().map(entry).collect(),
        });
    }
    slot.as_ref().expect("set above")
}

/// The card counts to read in `interface`, as the `expected_cards` option: the log's count when
/// it fits the window; with no count, `None` (the reader searches 4 down to 2) when four cards
/// fit, else only the narrower layouts that do, widest first. Empty when nothing fits.
fn layouts_that_fit(
    interface: Interface,
    expected: Option<usize>,
    width: u32,
    height: u32,
) -> Vec<Option<usize>> {
    let fits = |cards| block_fits(interface, cards, width, height);
    match expected {
        Some(cards) if (1..=MAX_CARDS).contains(&cards) && !fits(cards) => Vec::new(),
        Some(cards) => vec![Some(cards)],
        None if fits(MAX_CARDS) => vec![None],
        None => (2..MAX_CARDS)
            .rev()
            .filter(|c| fits(*c))
            .map(Some)
            .collect(),
    }
}

/// Whether the window holds the card block of `cards` cards: a window too narrow for it has a
/// negative left edge, which the geometry clamps to zero, so the read would take other pixels
/// for the first card's title.
fn block_fits(interface: Interface, cards: usize, width: u32, height: u32) -> bool {
    let left = card_block_left_in(interface, cards, width, height);
    let right = left + card_block_width_in(interface, cards, height);
    left >= 0.0 && right <= width as f32
}

impl Reader {
    fn observe_capture_window(&mut self, geometry: &capture::FrameGeometry) {
        let identity = geometry.win32_window();
        if self
            .window_identity
            .is_some_and(|previous| previous != identity)
            || self.x11_identity != geometry.x11_window()
            || self.portal_generation != geometry.portal_generation()
            || self.foreign_toplevel.as_deref() != geometry.foreign_toplevel()
        {
            self.caches.clear();
            self.known = None;
        }
        self.window_identity = Some(identity);
        self.x11_identity = geometry.x11_window();
        self.portal_generation = geometry.portal_generation();
        self.foreign_toplevel = geometry.foreign_toplevel().map(Into::into);
    }
}

impl RewardReader for Reader {
    fn read(&mut self, request: &ReadRequest<'_>) -> Result<Read, ReadError> {
        let started = Instant::now();
        let frame = self
            .screen
            .grab(crate::screen::GRAB_TIMEOUT)
            .map_err(|error| capture_failure(&error))?;
        self.observe_capture_window(frame.geometry());
        let Self {
            screen,
            engine,
            base,
            caches,
            pixels,
            entries,
            known,
            ..
        } = self;
        let identity = frame.geometry().win32_window();
        let portal_generation = frame.geometry().portal_generation();
        let size = frame.geometry().buffer_px();
        let size = frame
            .rgba8(BufferRect::new(0, 0, size.width, size.height), &mut *pixels)
            .map_err(|_| failed("the captured frame was empty", false))?;
        let view = ImageView::new(
            size.width,
            size.height,
            size.width as usize * 4,
            PixelFormat::Rgba8,
            pixels,
        )
        .map_err(|_| failed("the captured frame was not a usable image", false))?;
        let capture = started.elapsed();

        let entries = entries_of(entries, request.candidates);
        let candidates = CardCandidates {
            pool: &entries.pool,
            catalog: &entries.catalogue,
        };
        let ocr_started = Instant::now();
        let mut fitted = false;
        let mut first_failure: Option<ReadFailure> = None;
        let mut won: Option<(Interface, Vec<recognize::reward::RewardObservation>)> = None;
        {
            let mut attempt = |interface: Interface| -> bool {
                let layouts =
                    layouts_that_fit(interface, request.expected_cards, size.width, size.height);
                for expected_cards in layouts {
                    fitted = true;
                    let options = ReadOptions {
                        interface,
                        expected_cards,
                        ..*base
                    };
                    let at = match caches
                        .iter()
                        .position(|(i, n, _)| *i == interface && *n == expected_cards)
                    {
                        Some(at) => at,
                        None => {
                            caches.push((interface, expected_cards, FrameCache::new()));
                            caches.len() - 1
                        }
                    };
                    let (result, _cached) =
                        caches[at]
                            .2
                            .read_cards(engine.as_mut(), &view, candidates, options);
                    match result {
                        Ok(cards) => {
                            won = Some((interface, cards));
                            return true;
                        }
                        Err(failure) => {
                            // An engine that fails fails in every interface.
                            let broken = !failure.is_routine();
                            if first_failure.is_none() || broken {
                                first_failure = Some(failure);
                            }
                            if broken {
                                return true;
                            }
                        }
                    }
                }
                false
            };
            screen.reward_ladder(&view, *known, &mut attempt);
        }
        let ocr = ocr_started.elapsed();
        if !screen.frame_current(frame.geometry()) {
            return Err(capture_failure(&CaptureError::SourceLost));
        }
        if let Some((interface, cards)) = won {
            *known = Some(interface);
            return Ok(Read {
                win32_window: identity,
                window_geometry: (portal_generation.is_some()
                    || frame.geometry().foreign_toplevel().is_some()
                    || frame.geometry().x11_window().is_some())
                .then(|| Arc::new(frame.geometry().clone())),
                cards: cards
                    .into_iter()
                    .map(|card| ReadCard {
                        name: card.name,
                        confidence: card.confidence,
                    })
                    .collect(),
                interface: interface.name().to_owned(),
                capture,
                ocr,
            });
        }
        match first_failure {
            Some(failure) => Err(failed(failure.reason(), failure.is_routine())),
            None if !fitted => Err(failed(
                "the game window is too narrow for the reward cards",
                false,
            )),
            None => Err(failed("no reward candidates", true)),
        }
    }

    fn release(&mut self) {
        self.screen.release();
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.screen.release();
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use capture::fake::{FakeBackend, FakeCounters, FakeWindowSource};
    use capture::{
        BackendKind, BufferSize, Frame, FrameGeometry, GameWindow, LogicalRect, OutputInfo,
        PixelLayout, Scale120, SourceKind, Transform, WindowHandle,
    };
    use corpus::pipelines::reward::{CaseKind, FrameCase, load_default_cases, load_default_frames};
    use recognize::FakeFactory;
    use recognize::engine::{OcrLine, OcrOutput, OcrWord};
    use recognize::image::PixelRect;

    use super::*;

    // ---- frames ------------------------------------------------------------------------------

    fn output(rect: LogicalRect) -> OutputInfo {
        OutputInfo {
            name: "DP-1".into(),
            logical_rect: rect,
            scale: Scale120::ONE,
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
            output: output(rect),
            fullscreen: true,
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

    fn rgba_frame(width: u32, height: u32, data: &[u8], sequence: u64) -> Frame {
        Frame::new(
            geometry(width, height),
            PixelLayout::Rgba8888,
            width * 4,
            data.into(),
            sequence,
            Instant::now(),
            BackendKind::Fake,
        )
        .unwrap()
    }

    fn blank(width: u32, height: u32, sequence: u64) -> Frame {
        rgba_frame(
            width,
            height,
            &vec![16; width as usize * height as usize * 4],
            sequence,
        )
    }

    fn case_frame(case: &FrameCase, sequence: u64) -> Frame {
        rgba_frame(
            case.image.width(),
            case.image.height(),
            case.image.data(),
            sequence,
        )
    }

    fn screen(frames: Vec<Frame>, width: u32, height: u32) -> (Arc<Screen>, FakeCounters) {
        let mut backend = FakeBackend::new();
        for frame in frames {
            backend.push_frame(frame);
        }
        let counters = backend.counters();
        let screen = Screen::new(
            Box::new(backend),
            Box::new(FakeWindowSource::fixed(window(width, height))),
        );
        (Arc::new(screen), counters)
    }

    // ---- engines -----------------------------------------------------------------------------

    fn title(text: &str) -> Result<OcrOutput, OcrError> {
        let bbox = PixelRect {
            x: 0,
            y: 0,
            width: 10,
            height: 30,
        };
        Ok(OcrOutput {
            lines: vec![OcrLine {
                words: vec![OcrWord {
                    text: text.to_owned(),
                    confidence: 1.0,
                    bbox,
                    symbols: Vec::new(),
                }],
                bbox,
                confidence: 1.0,
            }],
            elapsed: Duration::ZERO,
        })
    }

    /// A backend whose engine says `titles` in turn, whatever the pixels.
    fn fake_backend(screen: Arc<Screen>, titles: &[&str]) -> (ScreenReward, FakeFactory) {
        let factory = FakeFactory::new();
        for text in titles {
            factory.script().push(title(text));
        }
        let handle = factory.clone();
        let reward = ScreenReward::new(screen, move || {
            Ok(Loaded {
                factory: Arc::new(handle.clone()),
                options: ReadOptions::default(),
            })
        });
        (reward, factory)
    }

    fn candidates(pool: &[&str]) -> Candidates {
        Candidates {
            pool: pool.iter().map(|s| (*s).to_owned()).collect(),
            catalogue: pool
                .iter()
                .map(|s| (*s).to_owned())
                .collect::<Vec<_>>()
                .into(),
            basis: runtime::reward_session::PoolBasis::Squad,
        }
    }

    const POOL: [&str; 4] = [
        "Braton Prime Blueprint",
        "2X Forma Blueprint",
        "Burston Prime Stock",
        "Trumna Prime Blueprint",
    ];

    fn request<'a>(candidates: &'a Candidates, expected: Option<usize>) -> ReadRequest<'a> {
        ReadRequest {
            candidates,
            expected_cards: expected,
        }
    }

    // ---- with a fake engine ------------------------------------------------------------------

    #[test]
    fn a_read_names_the_cards_in_order_and_the_burst_releases_the_session() {
        let (screen, counters) = screen(vec![blank(1920, 1080, 0)], 1920, 1080);
        let (backend, factory) = fake_backend(screen, &POOL);
        let pool = candidates(&POOL);
        let mut reader = backend.open().unwrap();
        let read = reader.read(&request(&pool, Some(4))).unwrap();
        assert_eq!(
            read.cards
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            POOL
        );
        assert_eq!(read.interface, "full", "no EE.cfg and no bars: Full");
        assert_eq!(factory.script().requests().len(), 4);
        assert_eq!(counters.captures(), 1);
        assert_eq!(
            counters.releases(),
            0,
            "the session stays open for the burst"
        );
        reader.release();
        assert_eq!(counters.releases(), 1);
    }

    #[test]
    fn dropping_a_reader_releases_the_session_too() {
        let (screen, counters) = screen(vec![blank(1920, 1080, 0)], 1920, 1080);
        let (backend, _factory) = fake_backend(screen, &POOL);
        drop(backend.open().unwrap());
        assert_eq!(counters.releases(), 1);
    }

    #[test]
    fn a_known_count_is_the_only_layout_read() {
        let (screen, _) = screen(vec![blank(1920, 1080, 0)], 1920, 1080);
        let (backend, factory) = fake_backend(screen, &POOL[..3]);
        let pool = candidates(&POOL);
        let mut reader = backend.open().unwrap();
        let read = reader.read(&request(&pool, Some(3))).unwrap();
        assert_eq!(read.cards.len(), 3);
        assert_eq!(
            factory.script().requests().len(),
            3,
            "three bands, no guessing"
        );
    }

    #[test]
    fn an_unchanged_screen_is_read_from_the_cache() {
        let frames = vec![blank(1920, 1080, 0), blank(1920, 1080, 1)];
        let (screen, counters) = screen(frames, 1920, 1080);
        let (backend, factory) = fake_backend(screen, &POOL);
        let pool = candidates(&POOL);
        let mut reader = backend.open().unwrap();
        let first = reader.read(&request(&pool, Some(4))).unwrap();
        let second = reader.read(&request(&pool, Some(4))).unwrap();
        assert_eq!(first.cards, second.cards);
        assert_eq!(counters.captures(), 2);
        assert_eq!(
            factory.script().requests().len(),
            4,
            "the second look ran no engine"
        );
    }

    #[test]
    fn a_window_too_narrow_for_the_card_block_is_refused_before_any_engine_runs() {
        let (screen, _) = screen(vec![blank(400, 1080, 0), blank(400, 1080, 1)], 400, 1080);
        let (backend, factory) = fake_backend(screen, &POOL);
        let pool = candidates(&POOL);
        let mut reader = backend.open().unwrap();
        for expected in [None, Some(4)] {
            let error = reader.read(&request(&pool, expected)).unwrap_err();
            assert!(
                matches!(&error, ReadError::Failed { reason, routine: false }
                    if reason == "the game window is too narrow for the reward cards"),
                "{error:?}"
            );
        }
        assert!(factory.script().requests().is_empty());
    }

    #[test]
    fn with_no_count_the_layouts_that_fit_are_the_only_ones_read() {
        let full = Interface::Full;
        assert_eq!(layouts_that_fit(full, None, 1920, 1080), [None]);
        // 900 px holds three cards (an 724 px block) but not four (966 px).
        assert_eq!(layouts_that_fit(full, None, 900, 1080), [Some(3), Some(2)]);
        assert_eq!(
            layouts_that_fit(full, None, 400, 1080),
            Vec::<Option<usize>>::new()
        );
        assert_eq!(
            layouts_that_fit(full, Some(4), 900, 1080),
            Vec::<Option<usize>>::new()
        );
        assert_eq!(layouts_that_fit(full, Some(3), 900, 1080), [Some(3)]);
    }

    /// A window narrow for four cards but wide enough for three, count unknown: the three-card
    /// layout is read (the runtime holds a 3-card read until the log gives the count).
    #[test]
    fn a_window_wide_enough_for_three_cards_is_read_at_three_when_the_count_is_unknown() {
        let (screen, _) = screen(vec![blank(900, 1080, 0)], 900, 1080);
        let (backend, factory) = fake_backend(screen, &POOL[..3]);
        let pool = candidates(&POOL);
        let mut reader = backend.open().unwrap();
        let read = reader.read(&request(&pool, None)).unwrap();
        assert_eq!(read.cards.len(), 3);
        assert_eq!(
            factory.script().requests().len(),
            3,
            "no four-card crop was cut"
        );
    }

    #[test]
    fn the_block_fits_where_the_cards_do() {
        assert!(block_fits(Interface::Full, 4, 1920, 1080));
        assert!(block_fits(Interface::Full, 4, 1000, 1080));
        assert!(block_fits(Interface::Full, 2, 900, 1080));
        assert!(!block_fits(Interface::Full, 4, 900, 1080));
        assert!(block_fits(Interface::Legacy, 4, 1000, 1080));
    }

    #[test]
    fn capture_failures_say_what_happened_and_unrecoverable_ones_stop_the_burst() {
        let mut backend = FakeBackend::new();
        backend.push_error(CaptureError::Backend("/run/user/1000/wayland-1".into()));
        backend.push_error(CaptureError::PermissionDenied("the compositor said no"));
        let screen = Arc::new(Screen::new(
            Box::new(backend),
            Box::new(FakeWindowSource::fixed(window(1920, 1080))),
        ));
        let (reward, _) = fake_backend(screen, &POOL);
        let pool = candidates(&POOL);
        let mut reader = reward.open().unwrap();
        let first = reader.read(&request(&pool, Some(4))).unwrap_err();
        assert_eq!(first, failed("the capture backend failed", false));
        assert!(!first.to_string().contains("/run/user"));
        let second = reader.read(&request(&pool, Some(4))).unwrap_err();
        assert!(matches!(second, ReadError::Unavailable(_)), "{second:?}");
    }

    #[test]
    fn no_window_is_a_failed_read_not_an_unavailable_reader() {
        let screen = Arc::new(Screen::new(
            Box::new(FakeBackend::new()),
            Box::new(FakeWindowSource::new()),
        ));
        let (reward, _) = fake_backend(screen, &POOL);
        let pool = candidates(&POOL);
        let mut reader = reward.open().unwrap();
        assert_eq!(
            reader.read(&request(&pool, None)).unwrap_err(),
            failed("no game window found", false)
        );
    }

    #[test]
    fn a_missing_model_is_unavailable_and_loading_is_tried_again_next_burst() {
        let (screen, _) = screen(vec![], 1920, 1080);
        let attempts = Arc::new(AtomicU64::new(0));
        let counted = Arc::clone(&attempts);
        let reward = ScreenReward::new(screen, move || {
            if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(OcrError::ModelMissing)
            } else {
                Ok(Loaded {
                    factory: Arc::new(FakeFactory::new()),
                    options: ReadOptions::default(),
                })
            }
        });
        let error = reward.open().err().expect("no model yet");
        assert_eq!(error, ReadError::ModelMissing);
        assert!(reward.open().is_ok(), "the second burst loads again");
        assert!(reward.open().is_ok());
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            2,
            "a loaded factory is kept"
        );
    }

    #[test]
    fn reward_model_preflight_rejects_missing_and_corrupt_assets_without_capture() {
        let empty = tempfile::tempdir().unwrap();
        let at = Locations::with_models(empty.path());
        assert!(matches!(check_models(&at), Err(OcrError::ModelMissing)));
        let model = empty.path().join(recognize::models::PPOCR_V6_TINY.dir_name);
        std::fs::create_dir_all(&model).unwrap();
        for file in recognize::models::PPOCR_V6_TINY.files {
            std::fs::write(model.join(file.name), b"invalid").unwrap();
        }
        assert!(check_models(&at).is_err());
    }

    #[test]
    fn requires_models_checkout_model_opens_with_separate_empty_app_data() {
        let app = tempfile::tempdir().unwrap();
        let paths = Paths::under(app.path());
        std::fs::create_dir_all(paths.models_dir()).unwrap();
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let at = crate::locations(
            &paths,
            None,
            Some(&checkout),
            std::env::var_os("CARGO_TARGET_DIR"),
            None,
            false,
        );
        if at.models == paths.models_dir() && std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none()
        {
            return;
        }
        assert_ne!(at.models, paths.models_dir());
        assert!(check_models(&at).is_ok());
        let (screen, _) = screen(vec![], 1920, 1080);
        let reward = ScreenReward::new(screen, move || load(&at));
        assert!(
            reward.open().is_ok(),
            "the verified production model must open"
        );
    }

    #[test]
    fn the_interface_comes_from_ee_cfg_before_any_search() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("EE.cfg");
        std::fs::write(&cfg, "Flash.FlashDrawScaleMode = DSM_MATCH_SCREEN\n").unwrap();
        let mut backend = FakeBackend::new();
        backend.push_frame(blank(2560, 1440, 0));
        let screen = Arc::new(
            Screen::new(
                Box::new(backend),
                Box::new(FakeWindowSource::fixed(window(2560, 1440))),
            )
            .with_ee_cfg({
                let cfg = cfg.clone();
                move || Some(cfg.clone())
            }),
        );
        let (reward, factory) = fake_backend(screen, &POOL);
        let pool = candidates(&POOL);
        let mut reader = reward.open().unwrap();
        let read = reader.read(&request(&pool, Some(4))).unwrap();
        assert_eq!(read.interface, "legacy");
        // Legacy bands are 200x48 at 2560x1440 (the default read prep upscales them 3x), not the
        // Full ones.
        let sizes: Vec<(u32, u32)> = factory
            .script()
            .requests()
            .iter()
            .map(|r| (r.width, r.height))
            .collect();
        assert!(sizes.iter().all(|s| *s == (600, 144)), "{sizes:?}");
    }

    // ---- with the real engine on corpus frames -----------------------------------------------

    fn models() -> PathBuf {
        std::env::var_os("VOIDVIEW_MODELS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::var_os("CARGO_TARGET_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
                    .join("models")
            })
    }

    /// The chosen engine's backend, or `None` (with a note) when its model is not fetched.
    fn real_backend(screen: Arc<Screen>) -> Option<ScreenReward> {
        let at = Locations::with_models(models());
        match load(&at) {
            Ok(_) => Some(ScreenReward::new(screen, move || load(&at))),
            Err(error) => {
                assert!(
                    std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none(),
                    "the reward engine is required but unavailable: {error}"
                );
                println!("skipped: the reward engine is unavailable ({error})");
                None
            }
        }
    }

    fn case_candidates(case: &FrameCase) -> Candidates {
        Candidates {
            pool: case.pool.iter().map(|e| e.name().to_owned()).collect(),
            catalogue: case
                .catalog
                .iter()
                .map(|e| e.name().to_owned())
                .collect::<Vec<_>>()
                .into(),
            basis: runtime::reward_session::PoolBasis::Squad,
        }
    }

    /// One reader crosses from Full with a known count to Legacy without a count.
    #[test]
    fn requires_models_corpus_reward_frames_read_through_the_screen() {
        let cases = load_default_frames(&["reward-4card-1080p", "reward-1440-legacy-1"])
            .expect("both reward fixtures are stored");
        let frames = cases.iter().map(|case| case_frame(case, 0)).collect();
        let (screen, counters) = screen(frames, 1920, 1080);
        let Some(backend) = real_backend(screen) else {
            return;
        };
        let mut reader = backend.open().unwrap();
        for (case, expected) in cases.iter().zip([Some(4), None]) {
            assert_eq!(case.kind, CaseKind::Reward, "{}", case.id);
            let wanted = case_candidates(case);
            let read = reader
                .read(&request(&wanted, expected))
                .unwrap_or_else(|e| panic!("{}: {e}", case.id));
            let names: Vec<&str> = read.cards.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(names, case.expected, "{}", case.id);
            assert_eq!(read.interface, case.interface.name(), "{}", case.id);
        }
        reader.release();
        assert_eq!(counters.releases(), 1);
    }

    #[test]
    fn requires_models_a_blank_frame_reads_nothing() {
        let (screen, _) = screen(vec![blank(2560, 1440, 0)], 2560, 1440);
        let Some(backend) = real_backend(screen) else {
            return;
        };
        let wanted = candidates(&POOL);
        let mut reader = backend.open().unwrap();
        let error = reader.read(&request(&wanted, None)).unwrap_err();
        assert!(
            matches!(error, ReadError::Failed { routine: true, .. }),
            "{error:?}"
        );
    }

    // ---- measuring (release builds, by hand) -------------------------------------------------

    fn percentile(sorted: &[f64], p: f64) -> f64 {
        sorted[(((sorted.len() - 1) as f64) * p).round() as usize]
    }

    /// Reads `cases` round and round `rounds` times through one reader (frames alternate, so the
    /// frame cache never answers) and prints total per read: capture plus recognition.
    fn measure(label: &str, backend: &ScreenReward, cases: &[FrameCase], rounds: usize) {
        let mut reader = backend.open().unwrap();
        let mut cold = None;
        let mut warm = Vec::new();
        let mut parts = Vec::new();
        for round in 0..rounds {
            for case in cases {
                let wanted = case_candidates(case);
                let started = Instant::now();
                let read = reader
                    .read(&request(&wanted, Some(case.expected.len())))
                    .unwrap_or_else(|e| panic!("{}: {e}", case.id));
                let ms = started.elapsed().as_secs_f64() * 1000.0;
                assert_eq!(read.cards.len(), case.expected.len(), "{}", case.id);
                if round == 0 && cold.is_none() {
                    cold = Some(ms);
                } else {
                    warm.push(ms);
                    parts.push((
                        read.capture.as_secs_f64() * 1000.0,
                        read.ocr.as_secs_f64() * 1000.0,
                    ));
                }
            }
        }
        reader.release();
        warm.sort_by(f64::total_cmp);
        println!(
            "MEASURE {label}: cold {:.1} ms, warm median {:.1} ms, p95 {:.1} ms ({} reads)",
            cold.unwrap_or(0.0),
            percentile(&warm, 0.5),
            percentile(&warm, 0.95),
            warm.len()
        );
        let med = |f: fn(&(f64, f64)) -> f64| {
            let mut v: Vec<f64> = parts.iter().map(f).collect();
            v.sort_by(f64::total_cmp);
            percentile(&v, 0.5)
        };
        println!(
            "    of which capture median {:.1} ms, recognition median {:.1} ms",
            med(|p| p.0),
            med(|p| p.1)
        );
    }

    /// A screen over `cases` repeated `rounds` times, with an `EE.cfg` when `cfg` is given.
    fn measured_backend(
        cases: &[FrameCase],
        rounds: usize,
        cfg: Option<&Path>,
    ) -> Option<ScreenReward> {
        let mut backend = FakeBackend::new();
        for sequence in 0..rounds * cases.len() {
            backend.push_frame(case_frame(&cases[sequence % cases.len()], sequence as u64));
        }
        let mut screen = Screen::new(
            Box::new(backend),
            Box::new(FakeWindowSource::fixed(window(1920, 1080))),
        );
        if let Some(cfg) = cfg {
            let cfg = cfg.to_path_buf();
            screen = screen.with_ee_cfg(move || Some(cfg.clone()));
        }
        real_backend(Arc::new(screen))
    }

    /// `cargo test --release -p backends -- --ignored --nocapture measure_reward_reads`, with
    /// `VOIDVIEW_MODELS_DIR` naming fetched models: the cost of a read of a corpus frame with the
    /// real engine, the interface known from `EE.cfg` against the interface ladder.
    #[test]
    #[ignore = "a measurement for release builds"]
    fn measure_reward_reads() {
        let all = load_default_cases().expect("the committed corpus loads");
        let of = |full: bool| -> Vec<FrameCase> {
            all.iter()
                .filter(|c| c.kind == CaseKind::Reward && (c.interface == Interface::Full) == full)
                .map(|c| FrameCase {
                    id: c.id.clone(),
                    set: c.set.clone(),
                    kind: c.kind,
                    image: c.image.clone(),
                    interface: c.interface,
                    expected: c.expected.clone(),
                    pool: c.pool.clone(),
                    catalog: c.catalog.clone(),
                })
                .collect()
        };
        let (full, legacy) = (of(true), of(false));
        let rounds = 8;
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("EE.cfg");
        std::fs::write(&cfg, "Flash.FlashDrawScaleMode = DSM_MATCH_SCREEN\n").unwrap();

        if let Some(b) = measured_backend(&legacy, rounds, Some(&cfg)) {
            measure("legacy, EE.cfg known (no ladder)", &b, &legacy, rounds);
        }
        if let Some(b) = measured_backend(&legacy, rounds, None) {
            measure(
                "legacy, ladder (Full tried first once, then remembered)",
                &b,
                &legacy,
                rounds,
            );
        }
        if let Some(b) = measured_backend(&full, rounds, None) {
            measure("full, ladder (Full first)", &b, &full, rounds);
        }
    }
}
