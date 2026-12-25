//! One look at a captured frame: find the grid's label rows, then read the grid and the basket
//! at the phase found.
//!
//! This is the single-frame core the kiosk poller repeats: a
//! frame whose strip holds no label bands is not a kiosk (or is mid-animation) and yields
//! nothing, so a blank or foreign screen publishes no chip. The poller's refinements (frame to
//! frame deltas, the fine ladder around a coarse phase, session and health) stay with it.

use super::ocr::{
    BasketRow, GridCell, LookContext, ReadOptions, SlotCache, read_basket_row, read_basket_with,
    read_grid_cell, read_grid_with, tooltip_rect,
};
use super::prep::FrameLuma;
use super::scroll::{LocatedLabels, label_offset_with, row_profiles_for, to_design_px_in};
use crate::candidates::CandidateSet;
use crate::engine::{EngineFactory, OcrEngine, OcrError};
use crate::image::ImageView;
use hud_geometry::kiosk::BASKET_ROWS;
use hud_geometry::kiosk::Layout;

/// What one frame says.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    /// The actual crops used by every worker, including any grid reflow.
    pub layout: Layout,
    /// The grid's offset in the frame's own pixels, and how many label bands back it.
    pub located: LocatedLabels,
    /// The same offset rebased onto the overlay's design pixels (`KioskView::scroll_dy`).
    pub scroll_dy: i32,
    pub cells: Vec<GridCell>,
    pub basket: Vec<BasketRow>,
}

/// Locate the label bands and read the grid and basket, or `None` when the frame holds no grid.
///
/// # Errors
///
/// The engine's own failure ends the look.
pub fn look(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    candidates: &CandidateSet,
) -> Result<Option<Look>, OcrError> {
    look_in(engine, frame, candidates, ReadOptions::default())
}

/// [`look`] with explicit [`ReadOptions`].
///
/// # Errors
///
/// The engine's own failure ends the look.
pub fn look_in(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    candidates: &CandidateSet,
    options: ReadOptions,
) -> Result<Option<Look>, OcrError> {
    look_with(engine, frame, candidates, options, None)
}

/// [`look_in`] reusing what `cache` already read: a slot whose pixels did not change since an
/// earlier look costs no engine run.
///
/// # Errors
///
/// The engine's own failure ends the look.
pub fn look_cached(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    candidates: &CandidateSet,
    options: ReadOptions,
    cache: &SlotCache,
) -> Result<Option<Look>, OcrError> {
    look_with(engine, frame, candidates, options, Some(cache))
}

fn look_with(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    candidates: &CandidateSet,
    options: ReadOptions,
    cache: Option<&SlotCache>,
) -> Result<Option<Look>, OcrError> {
    let luma = FrameLuma::new(frame);
    let luma = luma.view();
    let Some((layout, located, strip_rows)) = locate(&luma, options) else {
        return Ok(None);
    };
    let context = LookContext {
        frame,
        luma: &luma,
        layout: &layout,
        candidates,
        options,
        cache,
        tooltip: tooltip_rect(&luma, &layout),
    };
    let cells = read_grid_with(engine, &context, located.dy)?;
    let basket = read_basket_with(engine, &context)?;
    Ok(Some(look_of(&layout, located, strip_rows, cells, basket)))
}

/// [`look_cached`] with the slots shared out over `threads` workers, each reading with an engine
/// of its own from `factory` (engines are not `Send`, so each is built on its worker's thread). A
/// slot reads on the same pixels the same way whichever worker takes it, so the look is the one
/// [`look_in`] gives; what changes is the time: a label read is a few milliseconds of model, and
/// a Legacy grid has dozens of them. Workers cost an engine each per look (a few milliseconds,
/// in parallel); build the factory `with_threads(1)` so they do not contend for one thread pool.
///
/// # Errors
///
/// The first engine failure (or a factory that cannot build an engine) ends the look.
pub fn look_parallel(
    factory: &dyn EngineFactory,
    frame: &ImageView<'_>,
    candidates: &CandidateSet,
    options: ReadOptions,
    threads: usize,
    cache: Option<&SlotCache>,
) -> Result<Option<Look>, OcrError> {
    let luma = FrameLuma::new(frame);
    let luma = luma.view();
    let Some((layout, located, strip_rows)) = locate(&luma, options) else {
        return Ok(None);
    };
    // Grid tiles row by row, then the basket's rows: the order the sequential look reads in.
    let mut jobs: Vec<Job> = Vec::new();
    for row in 0..layout.grid_rows() {
        for col in 0..layout.grid_cols() {
            if layout.grid_label_rect(col, row, located.dy).is_some() {
                jobs.push(Job::Cell(col, row));
            }
        }
    }
    jobs.extend((0..BASKET_ROWS).map(Job::Row));
    let tooltip = tooltip_rect(&luma, &layout);
    let workers = threads.clamp(1, jobs.len().max(1));
    let (jobs, layout_ref) = (&jobs, &layout);
    let results: Vec<Result<Vec<(usize, Done)>, OcrError>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|worker| {
                scope.spawn(move || {
                    let mut engine = factory.create()?;
                    let context = LookContext {
                        frame,
                        luma: &luma,
                        layout: layout_ref,
                        candidates,
                        options,
                        cache,
                        tooltip,
                    };
                    read_jobs(engine.as_mut(), &context, jobs, worker, workers, located.dy)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or(Err(OcrError::Engine("a kiosk reader thread panicked")))
            })
            .collect()
    });
    let mut done: Vec<(usize, Done)> = Vec::new();
    for result in results {
        done.extend(result?);
    }
    done.sort_by_key(|(at, _)| *at);
    let (mut cells, mut basket) = (Vec::new(), Vec::new());
    for (_, result) in done {
        match result {
            Done::Cell(cell) => cells.push(cell),
            Done::Row(row) => basket.push(row),
        }
    }
    Ok(Some(look_of(&layout, located, strip_rows, cells, basket)))
}

/// A visit's OCR workers. Each engine is created and retained on its own thread.
pub struct PersistentLook {
    workers: Vec<std::sync::mpsc::Sender<Work>>,
    joins: Vec<std::thread::JoinHandle<()>>,
}

struct Work {
    layout: Layout,
    pixels: std::sync::Arc<[u8]>,
    luma: std::sync::Arc<[u8]>,
    width: u32,
    height: u32,
    stride: usize,
    format: crate::image::PixelFormat,
    candidates: std::sync::Arc<CandidateSet>,
    cache: std::sync::Arc<SlotCache>,
    options: ReadOptions,
    jobs: std::sync::Arc<Vec<Job>>,
    dy: i32,
    tooltip: Option<crate::PixelRect>,
    worker: usize,
    workers: usize,
    result: std::sync::mpsc::Sender<Result<Vec<(usize, Done)>, OcrError>>,
}

impl PersistentLook {
    pub fn new(factory: std::sync::Arc<dyn EngineFactory>, workers: usize) -> Self {
        let mut senders = Vec::new();
        let mut joins = Vec::new();
        for _ in 0..workers.max(1) {
            let (send, receive) = std::sync::mpsc::channel::<Work>();
            let factory = factory.clone();
            joins.push(std::thread::spawn(move || {
                let mut engine: Option<Box<dyn OcrEngine>> = None;
                while let Ok(work) = receive.recv() {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        if engine.is_none() {
                            engine = Some(factory.create()?);
                        }
                        let engine = engine.as_mut().expect("engine created");
                        let frame = ImageView::new(
                            work.width,
                            work.height,
                            work.stride,
                            work.format,
                            &work.pixels,
                        )
                        .map_err(|_| OcrError::Engine("invalid kiosk frame"))?;
                        let luma = ImageView::gray(work.width, work.height, &work.luma)
                            .map_err(|_| OcrError::Engine("invalid kiosk luma"))?;
                        let context = LookContext {
                            frame: &frame,
                            luma: &luma,
                            layout: &work.layout,
                            candidates: &work.candidates,
                            options: work.options,
                            cache: Some(&work.cache),
                            tooltip: work.tooltip,
                        };
                        read_jobs(
                            engine.as_mut(),
                            &context,
                            &work.jobs,
                            work.worker,
                            work.workers,
                            work.dy,
                        )
                    }));
                    let result = match result {
                        Ok(result) => result,
                        Err(_) => {
                            // A panicked engine may be left inconsistent; rebuild it on its own thread.
                            engine = None;
                            Err(OcrError::Engine("a kiosk reader thread panicked"))
                        }
                    };
                    let _ = work.result.send(result);
                }
            }));
            senders.push(send);
        }
        Self {
            workers: senders,
            joins,
        }
    }

    /// Read one frame, retaining worker engines for subsequent looks.
    ///
    /// # Errors
    /// Returns an OCR or worker failure.
    pub fn look(
        &self,
        frame: &ImageView<'_>,
        luma: &ImageView<'_>,
        candidates: std::sync::Arc<CandidateSet>,
        options: ReadOptions,
        cache: std::sync::Arc<SlotCache>,
    ) -> Result<Option<Look>, OcrError> {
        let Some((layout, located, strip_rows)) = locate(luma, options) else {
            return Ok(None);
        };
        let mut jobs = Vec::new();
        for row in 0..layout.grid_rows() {
            for col in 0..layout.grid_cols() {
                if layout.grid_label_rect(col, row, located.dy).is_some() {
                    jobs.push(Job::Cell(col, row));
                }
            }
        }
        jobs.extend((0..BASKET_ROWS).map(Job::Row));
        let jobs = std::sync::Arc::new(jobs);
        let length = frame.stride() * (frame.height() as usize - 1)
            + frame.width() as usize * frame.format().bytes_per_pixel();
        let pixels: std::sync::Arc<[u8]> = frame.data()[..length].into();
        let tooltip = tooltip_rect(luma, &layout);
        let luma: std::sync::Arc<[u8]> = luma.data().into();
        let (result, receive) = std::sync::mpsc::channel();
        let workers = self.workers.len();
        let mut dispatched = 0;
        let mut failure = None;
        for (worker, send) in self.workers.iter().enumerate() {
            if send
                .send(Work {
                    layout,
                    pixels: pixels.clone(),
                    luma: luma.clone(),
                    width: frame.width(),
                    height: frame.height(),
                    stride: frame.stride(),
                    format: frame.format(),
                    candidates: candidates.clone(),
                    cache: cache.clone(),
                    options,
                    jobs: jobs.clone(),
                    dy: located.dy,
                    tooltip,
                    worker,
                    workers,
                    result: result.clone(),
                })
                .is_err()
            {
                failure = Some(OcrError::Engine("a kiosk reader thread stopped"));
                break;
            }
            dispatched += 1;
        }
        drop(result);
        let mut done = Vec::new();
        for _ in 0..dispatched {
            match receive.recv() {
                Ok(Ok(items)) => done.extend(items),
                Ok(Err(error)) => {
                    failure.get_or_insert(error);
                }
                Err(_) => {
                    failure.get_or_insert(OcrError::Engine("a kiosk reader thread stopped"));
                    break;
                }
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        done.sort_by_key(|(at, _)| *at);
        let (mut cells, mut basket) = (Vec::new(), Vec::new());
        for (_, item) in done {
            match item {
                Done::Cell(cell) => cells.push(cell),
                Done::Row(row) => basket.push(row),
            }
        }
        Ok(Some(look_of(&layout, located, strip_rows, cells, basket)))
    }
}

impl Drop for PersistentLook {
    fn drop(&mut self) {
        self.workers.clear();
        for join in self.joins.drain(..) {
            let _ = join.join();
        }
    }
}

fn read_jobs(
    engine: &mut dyn OcrEngine,
    context: &LookContext<'_, '_>,
    jobs: &[Job],
    worker: usize,
    workers: usize,
    dy: i32,
) -> Result<Vec<(usize, Done)>, OcrError> {
    let mut done = Vec::new();
    for (at, job) in jobs.iter().enumerate().skip(worker).step_by(workers) {
        let result = match *job {
            Job::Cell(col, row) => read_grid_cell(engine, context, (col, row), dy)?.map(Done::Cell),
            Job::Row(index) => read_basket_row(engine, context, index)?.map(Done::Row),
        };
        if let Some(result) = result {
            done.push((at, result));
        }
    }
    Ok(done)
}

enum Job {
    Cell(usize, usize),
    Row(usize),
}

enum Done {
    Cell(GridCell),
    Row(BasketRow),
}

/// The layout and the locator's answer for `frame`, or `None` when the interface has no layout
/// at this size or the strip holds no label bands.
fn locate(frame: &ImageView<'_>, options: ReadOptions) -> Option<(Layout, LocatedLabels, usize)> {
    let layout = super::grid::resolve(frame, options.interface)?;
    if layout.grid().is_some() {
        let located = super::grid::verify(frame, layout)?;
        return Some((layout, located, layout.grid_strip().height as usize));
    }
    let profile = row_profiles_for(frame, &layout);
    let at = layout.label_anchors(profile.len());
    let located = label_offset_with(
        &profile,
        at.strip_top,
        at.first_top,
        at.pitch,
        at.band,
        layout.label_contrast(),
    )?;
    Some((layout, located, profile.len()))
}

fn look_of(
    layout: &Layout,
    located: LocatedLabels,
    strip_rows: usize,
    cells: Vec<GridCell>,
    basket: Vec<BasketRow>,
) -> Look {
    Look {
        layout: *layout,
        located,
        scroll_dy: to_design_px_in(located.dy, strip_rows, layout.strip_design_height()),
        cells,
        basket,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::engine::{OcrLine, OcrOutput, OcrWord};
    use crate::fake::FakeEngine;
    use crate::image::PixelRect;
    use crate::kiosk::testing::{TestFrame, corpus_frame};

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

    #[test]
    fn a_frame_without_label_bands_publishes_nothing_and_costs_nothing() {
        for (width, height) in [(1920, 1080), (2560, 1440)] {
            let frame = TestFrame {
                width,
                height,
                rgba: [10, 12, 14, 255].repeat(width as usize * height as usize),
            };
            let mut engine = FakeEngine::always(Ok(says("Tiberon Prime Barrel")));
            let candidates = CandidateSet::new(["Tiberon Prime Barrel"]);
            assert_eq!(look(&mut engine, &frame.view(), &candidates), Ok(None));
            assert!(engine.requests().is_empty());
        }
    }

    #[test]
    fn a_kiosk_frame_is_located_then_read_at_its_phase() {
        let frame = corpus_frame("kiosk-open.png");
        let mut engine = FakeEngine::always(Ok(says("Tiberon Prime Barrel")));
        let candidates = CandidateSet::new(["Tiberon Prime Barrel"]);
        let seen = look(&mut engine, &frame.view(), &candidates)
            .unwrap()
            .expect("the calibration frame has a grid");
        assert!(seen.located.bands >= 3, "{:?}", seen.located);
        assert!(seen.located.dy.abs() <= 8, "{:?}", seen.located);
        assert_eq!(seen.scroll_dy, seen.located.dy, "1080p is the design size");
        assert!(!seen.cells.is_empty());
        assert!(!seen.basket.is_empty());
    }

    #[test]
    fn a_failing_engine_ends_the_look() {
        let frame = corpus_frame("kiosk-open.png");
        let mut engine = FakeEngine::always(Err(OcrError::Engine("boom")));
        let candidates = CandidateSet::new(["Tiberon Prime Barrel"]);
        assert_eq!(
            look(&mut engine, &frame.view(), &candidates),
            Err(OcrError::Engine("boom"))
        );
    }

    #[test]
    fn a_parallel_look_is_the_sequential_look() {
        let frame = corpus_frame("kiosk-open.png");
        let candidates = CandidateSet::new(["Tiberon Prime Barrel"]);
        let mut engine = FakeEngine::always(Ok(says("Tiberon Prime Barrel")));
        let sequential = look(&mut engine, &frame.view(), &candidates)
            .unwrap()
            .expect("a grid");
        for threads in [1, 2, 3, 8, 64] {
            let factory = crate::fake::FakeFactory::new();
            factory
                .script()
                .set_default(Ok(says("Tiberon Prime Barrel")));
            let parallel = look_parallel(
                &factory,
                &frame.view(),
                &candidates,
                ReadOptions::default(),
                threads,
                None,
            )
            .unwrap()
            .expect("a grid");
            assert_eq!(parallel, sequential, "{threads} workers");
        }
    }

    #[test]
    fn a_parallel_look_fails_on_a_worker_that_cannot_read() {
        let frame = corpus_frame("kiosk-open.png");
        let candidates = CandidateSet::new(["Tiberon Prime Barrel"]);
        let factory = crate::fake::FakeFactory::new();
        factory.script().set_default(Err(OcrError::Engine("boom")));
        assert_eq!(
            look_parallel(
                &factory,
                &frame.view(),
                &candidates,
                ReadOptions::default(),
                4,
                None
            ),
            Err(OcrError::Engine("boom"))
        );
        // No grid, no workers.
        let blank = TestFrame {
            width: 1920,
            height: 1080,
            rgba: [10, 12, 14, 255].repeat(1920 * 1080),
        };
        let idle = crate::fake::FakeFactory::new();
        idle.script().set_default(Ok(says("x")));
        assert_eq!(
            look_parallel(
                &idle,
                &blank.view(),
                &candidates,
                ReadOptions::default(),
                4,
                None
            ),
            Ok(None)
        );
        assert!(idle.script().requests().is_empty());
    }

    #[test]
    fn persistent_workers_reuse_their_engines_and_match_sequential_reads() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        struct CountingFactory {
            inner: crate::fake::FakeFactory,
            created: AtomicUsize,
        }
        impl EngineFactory for CountingFactory {
            fn name(&self) -> &'static str {
                "counting"
            }
            fn create(&self) -> Result<Box<dyn OcrEngine>, OcrError> {
                self.created.fetch_add(1, Ordering::SeqCst);
                self.inner.create()
            }
        }
        let frame = corpus_frame("kiosk-open.png");
        let candidates = Arc::new(CandidateSet::new(["Tiberon Prime Barrel"]));
        let factory = Arc::new(CountingFactory {
            inner: crate::fake::FakeFactory::new(),
            created: AtomicUsize::new(0),
        });
        factory
            .inner
            .script()
            .set_default(Ok(says("Tiberon Prime Barrel")));
        let workers = PersistentLook::new(factory.clone(), 4);
        let cache = Arc::new(SlotCache::new());
        let luma = FrameLuma::new(&frame.view());
        let mut sequential_engine = FakeEngine::always(Ok(says("Tiberon Prime Barrel")));
        let expected = look(&mut sequential_engine, &frame.view(), &candidates).unwrap();
        for _ in 0..2 {
            assert_eq!(
                workers
                    .look(
                        &frame.view(),
                        &luma.view(),
                        candidates.clone(),
                        ReadOptions::default(),
                        cache.clone()
                    )
                    .unwrap(),
                expected
            );
        }
        assert_eq!(factory.created.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn persistent_workers_recover_from_factory_and_engine_panics() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        struct PanicFactory {
            create: AtomicBool,
            read: Arc<AtomicBool>,
        }
        struct PanicEngine {
            inner: FakeEngine,
            read: Arc<AtomicBool>,
        }
        impl EngineFactory for PanicFactory {
            fn name(&self) -> &'static str {
                "panic-once"
            }
            fn create(&self) -> Result<Box<dyn OcrEngine>, OcrError> {
                assert!(
                    !self.create.swap(false, Ordering::SeqCst),
                    "one factory panic"
                );
                Ok(Box::new(PanicEngine {
                    inner: FakeEngine::always(Ok(says("Tiberon Prime Barrel"))),
                    read: self.read.clone(),
                }))
            }
        }
        impl OcrEngine for PanicEngine {
            fn info(&self) -> &crate::engine::EngineInfo {
                self.inner.info()
            }
            fn recognize(
                &mut self,
                request: &crate::engine::OcrRequest<'_>,
            ) -> Result<OcrOutput, OcrError> {
                assert!(!self.read.swap(false, Ordering::SeqCst), "one OCR panic");
                self.inner.recognize(request)
            }
        }
        let frame = corpus_frame("kiosk-open.png");
        let luma = FrameLuma::new(&frame.view());
        let candidates = Arc::new(CandidateSet::new(["Tiberon Prime Barrel"]));
        for panic_factory in [true, false] {
            let factory = Arc::new(PanicFactory {
                create: AtomicBool::new(panic_factory),
                read: Arc::new(AtomicBool::new(!panic_factory)),
            });
            let workers = PersistentLook::new(factory, 4);
            let cache = Arc::new(SlotCache::new());
            assert_eq!(
                workers.look(
                    &frame.view(),
                    &luma.view(),
                    candidates.clone(),
                    ReadOptions::default(),
                    cache.clone()
                ),
                Err(OcrError::Engine("a kiosk reader thread panicked"))
            );
            assert!(
                workers
                    .look(
                        &frame.view(),
                        &luma.view(),
                        candidates.clone(),
                        ReadOptions::default(),
                        cache
                    )
                    .unwrap()
                    .is_some()
            );
        }
    }

    #[test]
    fn an_unchanged_screen_is_read_from_the_cache() {
        let frame = corpus_frame("kiosk-open.png");
        let candidates = CandidateSet::new(["Tiberon Prime Barrel"]);
        let mut engine = FakeEngine::always(Ok(says("Tiberon Prime Barrel")));
        let cache = SlotCache::new();
        let first = look_cached(
            &mut engine,
            &frame.view(),
            &candidates,
            ReadOptions::default(),
            &cache,
        )
        .unwrap()
        .expect("a grid");
        let spent = engine.requests().len();
        assert!(spent > 0 && !cache.is_empty());
        let again = look_cached(
            &mut engine,
            &frame.view(),
            &candidates,
            ReadOptions::default(),
            &cache,
        )
        .unwrap()
        .expect("a grid");
        assert_eq!(again, first);
        assert_eq!(
            engine.requests().len(),
            spent,
            "no engine run the second time"
        );
    }

    #[test]
    fn an_interface_without_a_layout_has_no_look() {
        let frame = corpus_frame("kiosk-open.png");
        let candidates = CandidateSet::new(["Tiberon Prime Barrel"]);
        let mut engine = FakeEngine::always(Ok(says("Tiberon Prime Barrel")));
        for interface in [
            crate::interface::Interface::Legacy,
            crate::interface::Interface::Custom(700),
        ] {
            let options = ReadOptions {
                interface,
                ..ReadOptions::default()
            };
            assert_eq!(
                look_in(&mut engine, &frame.view(), &candidates, options),
                Ok(None)
            );
        }
        assert!(engine.requests().is_empty());
    }
}
