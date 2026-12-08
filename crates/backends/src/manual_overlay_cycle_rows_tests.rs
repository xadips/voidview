//! Row locks on the Ether Daggers Exi cycle fixtures: frame `b` misses a printed row and frame `a`
//! is the same card read in full.

use super::tests::fixture_block;
use super::*;
use recognize::fake::{FakeEngine, FakeScript};
use recognize::models::PPOCR_V6_TINY;
use recognize::{Layout, OcrEngine, OcrError, OcrOutput, OcrRequest};

const SLOT: usize = 1;

struct Logged {
    layout: Layout,
    width: u32,
    height: u32,
    /// Purple ink mask of the request, used to find where in the frame it was cropped.
    ink: Vec<bool>,
}

struct Recording {
    inner: Box<dyn OcrEngine>,
    log: Vec<Logged>,
}

impl Recording {
    fn note(&mut self, request: &OcrRequest<'_>) {
        let image = &request.image;
        let ink = ink_mask(image);
        self.log.push(Logged {
            layout: request.layout,
            width: image.width(),
            height: image.height(),
            ink,
        });
    }

    fn count(&self, layout: Layout) -> usize {
        self.log.iter().filter(|r| r.layout == layout).count()
    }
}

impl OcrEngine for Recording {
    fn info(&self) -> &recognize::EngineInfo {
        self.inner.info()
    }

    fn recognize(&mut self, request: &OcrRequest<'_>) -> Result<OcrOutput, OcrError> {
        self.note(request);
        self.inner.recognize(request)
    }

    fn recognize_text(&mut self, request: &OcrRequest<'_>) -> Result<OcrOutput, OcrError> {
        self.note(request);
        self.inner.recognize_text(request)
    }
}

fn ink_mask(image: &ImageView<'_>) -> Vec<bool> {
    (0..image.height())
        .flat_map(|y| {
            image
                .row(y)
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| {
                    p[0] > 120 && p[0] as i32 - p[1] as i32 > 25 && p[2] as i32 - p[1] as i32 > 50
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn model_engine() -> Option<Recording> {
    let model_root = std::env::var_os("VOIDVIEW_MODELS_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/models")
        });
    if !model_root.join(PPOCR_V6_TINY.dir_name).is_dir() {
        assert!(
            std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none(),
            "run `cargo xtask fetch-models` to install {}",
            PPOCR_V6_TINY.dir_name
        );
        return None;
    }
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(model_root)).unwrap();
    Some(Recording {
        inner: chosen.factory.create().unwrap(),
        log: Vec::new(),
    })
}

fn export() -> RivenExport {
    let mut export = super::super::tests::export();
    let shape = riven::formula::Shape {
        disposition: 1.2,
        rank: 8,
        buffs: 3,
        curses: 0,
    };
    let base = |value: f32| riven::Base {
        value: value / riven::formula::buff_value(1.0, 0.5, &shape),
        unit: riven::Unit::Percent,
        reverse: false,
    };
    let melee = export.classes.get_mut(&riven::RivenClass::Melee).unwrap();
    for (tag, value) in [
        ("WeaponFreezeDamageMod", 0.80),
        ("WeaponFireDamageMod", 0.80),
        ("WeaponMeleeFinisherDamageMod", 1.10),
    ] {
        melee.insert(tag.into(), base(value));
    }
    export
}

fn frame(name: &str) -> (Vec<u8>, u32, u32) {
    let bytes = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../recognize/tests/fixtures/riven-cycle")
            .join(format!("{name}.png")),
    )
    .unwrap();
    let data = corpus_test_data::decode_png(&bytes).unwrap();
    (data.rgba().unwrap().to_vec(), data.width, data.height)
}

fn step(
    cache: &mut RivenCache,
    engine: &mut dyn OcrEngine,
    pixels: &(Vec<u8>, u32, u32),
    export: &RivenExport,
) -> RivenView {
    let image = ImageView::new(
        pixels.1,
        pixels.2,
        pixels.1 as usize * 4,
        PixelFormat::Rgba8,
        &pixels.0,
    )
    .unwrap();
    if let Some(current) = &mut cache.current {
        current.next_attempt = Instant::now();
    }
    cache
        .read(&image, engine, Some(export), None, || false)
        .unwrap()
        .expect("card")
}

fn grades(rows: &[overlay::RivenStatView]) -> Vec<Option<&str>> {
    rows.iter().map(|row| row.grade.as_deref()).collect()
}

/// The slot-crop row a request was cropped at, found by matching its ink mask.
fn crop_top(request: &Logged, frame: &(Vec<bool>, usize, usize)) -> usize {
    let (mask, width, height) = frame;
    let (w, h) = (request.width as usize, request.height as usize);
    let mut best = (usize::MAX, 0);
    for top in 0..=height - h {
        for left in 0..=width - w {
            let mut miss = 0;
            for y in 0..h {
                for x in 0..w {
                    miss +=
                        usize::from(request.ink[y * w + x] != mask[(top + y) * width + left + x]);
                }
            }
            if miss < best.0 {
                best = (miss, top);
            }
        }
    }
    best.1
}

fn slot_ink(pixels: &(Vec<u8>, u32, u32)) -> (Vec<bool>, usize, usize) {
    let image = ImageView::new(
        pixels.1,
        pixels.2,
        pixels.1 as usize * 4,
        PixelFormat::Rgba8,
        &pixels.0,
    )
    .unwrap();
    let rect =
        recognize::riven::regions(image.width(), image.height(), Interface::Full).unwrap()[SLOT];
    let crop = image.crop(rect).unwrap();
    (
        ink_mask(&crop),
        crop.width() as usize,
        crop.height() as usize,
    )
}

#[test]
fn requires_models_b_then_a_rereads_only_pending_rows_as_single_lines() {
    let Some(mut engine) = model_engine() else {
        return;
    };
    let export = export();
    let (b, a) = (
        frame("ether-daggers-exi-single-b"),
        frame("ether-daggers-exi-single-a"),
    );
    let mut cache = RivenCache::default();

    let view = step(&mut cache, &mut engine, &b, &export);
    let first_blocks = engine.count(Layout::Block);
    let first_lines = engine.count(Layout::SingleLine);
    assert!(view.single && !view.old_complete);
    assert_eq!(view.old_details.weapon.as_deref(), Some("Ether Daggers"));
    // One read only proposes candidates: nothing is graded yet.
    assert!(
        grades(&view.old).iter().all(Option::is_none),
        "{:?}",
        view.old
    );
    assert_eq!(view.old.len(), 3, "{:?}", view.old);
    assert!(view.old.iter().any(|r| r.text.contains("+81.8%")));
    assert!(view.old.iter().any(|r| r.text.contains("+112.1%")));
    let locked_before = locked_bands(&cache);
    assert!(locked_before.iter().all(|band| band.top < 102));

    // Frame a confirms the clean candidates with a second, independent read.
    engine.log.clear();
    let view = step(&mut cache, &mut engine, &a, &export);
    let second = std::mem::take(&mut engine.log);
    assert!(second.iter().all(|r| r.layout == Layout::SingleLine));
    assert!(!second.is_empty(), "the pending rows must be read");
    println!(
        "OCR cost: first frame {first_blocks} block + {first_lines} single-line; \
         second frame 0 block + {} single-line",
        second.len()
    );
    assert!(view.single);
    assert_eq!(view.old.len(), 3, "{:?}", view.old);
    assert!(
        grades(&view.old).iter().all(Option::is_some),
        "{:?}",
        view.old
    );
    // With a sheet entry the completed card yields a verdict.
    let sheet = riven::Sheet::parse([(
        riven::SheetTab::Melee,
        "WEAPON,POSITIVE,NEGATIVE\nEther Daggers,COLD HEAT,\n",
    )])
    .unwrap();
    let session = cache.row_sessions.get(SLOT).unwrap();
    let weapon = export.weapons.values().find(|w| w.name == "Ether Daggers");
    let (_, details, complete) = super::super::riven_details::project(
        &session.text(),
        true,
        Some(8),
        weapon.map(|w| (w, riven::RivenClass::Melee)),
        Some(&export),
        Some(&sheet),
    );
    assert!(complete && details.advice_available, "{details:?}");
    assert!(details.verdict.is_some(), "{details:?}");
    let locked_after = locked_bands(&cache);

    // Locked rows are never reread, whatever the next capture shows.
    let third = step(&mut cache, &mut engine, &b, &export);
    assert!(third.old_complete);
    assert_eq!(engine.count(Layout::Block), 0);
    println!(
        "OCR cost: third frame 0 block + {} single-line",
        engine.log.len()
    );
    // Force a refresh of the session on another capture of the card.
    engine.log.clear();
    let mut session = cache.row_sessions.get(SLOT).unwrap().clone();
    let image = ImageView::new(b.1, b.2, b.1 as usize * 4, PixelFormat::Rgba8, &b.0).unwrap();
    let ctx = crate::riven_overlay::cycle_rows::Ctx {
        export: Some(&export),
        catalog: None,
    };
    session
        .refresh(&image, &mut engine, ctx, &|| false)
        .unwrap();
    assert_eq!(session.epoch, 2, "the capture was not reread");
    println!("OCR cost: forced refresh {} single-line", engine.log.len());
    let b_ink = slot_ink(&b);
    let bands: Vec<_> = cache
        .row_sessions
        .get(SLOT)
        .unwrap()
        .rows
        .iter()
        .map(|r| r.band)
        .collect();
    for request in &engine.log {
        let top = crop_top(request, &b_ink) as u32;
        let (lo, hi) = (top + 6, top + request.height - 6);
        let hit: Vec<_> = bands
            .iter()
            .filter(|b| b.top < hi && b.bottom > lo)
            .collect();
        assert_eq!(hit.len(), 1);
        assert!(
            !locked_after.contains(hit[0]),
            "locked row {:?} reread",
            hit[0]
        );
    }
}

fn locked_bands(cache: &RivenCache) -> Vec<recognize::riven::RowBand> {
    cache
        .row_sessions
        .get(SLOT)
        .unwrap()
        .rows
        .iter()
        .filter(|r| r.locked)
        .map(|r| r.band)
        .collect()
}

/// Script a screen read, with card lines placed at their printed rows in the centre crop.
fn script_card(script: &FakeScript, text: &str, row_tops: &[u32]) {
    let mut card = fixture_block(text);
    assert_eq!(card.lines.len(), row_tops.len());
    for (line, &y) in card.lines.iter_mut().zip(row_tops) {
        line.bbox.y = y;
        line.words[0].bbox.y = y;
    }
    script
        .push(Ok(fixture_block("")))
        .push(Ok(card))
        .push(Ok(fixture_block("")));
}

fn partial_card() -> FakeEngine {
    // Omit the printed Cold row, so reading another capture needs single-line requests.
    let engine = FakeEngine::always(Ok(fixture_block("")));
    script_card(
        engine.script(),
        "Ether Daggers Exi-\nignido\n+81.8% Heat\n+112.1% Finisher\nDamage",
        &[60, 108, 175, 206, 243],
    );
    engine
}

#[test]
fn contradicting_reread_drops_the_session() {
    let mut engine = partial_card();
    let export = export();
    let mut cache = RivenCache::default();
    let first = step(
        &mut cache,
        &mut engine,
        &frame("ether-daggers-exi-single-b"),
        &export,
    );
    assert!(first.old.iter().any(|r| r.text.contains("+81.8%")));
    assert!(cache.row_sessions.get(SLOT).is_some());
    // Another roll for the same weapon has different ink in the same slot.
    script_card(
        engine.script(),
        "Ether Daggers\nArgipha\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested",
        &[92, 134, 175, 206, 238],
    );
    let other = frame("ether-daggers-argipha-single");
    let view = step(&mut cache, &mut engine, &other, &export);
    assert!(view.old.iter().any(|r| r.text.contains("+135.8%")));
    assert!(
        view.old.iter().all(|r| !r.text.contains("+81.8%")),
        "{:?}",
        view.old
    );
    let kept = cache.row_sessions.get(SLOT);
    assert!(
        kept.is_none_or(|s| !s.rows.iter().any(|r| r.text.contains("81.8"))),
        "locks from the previous card survived"
    );
}

#[test]
fn cancellation_between_requests_drops_the_session() {
    let mut engine = partial_card();
    let export = export();
    let mut cache = RivenCache::default();
    let (b, a) = (
        frame("ether-daggers-exi-single-b"),
        frame("ether-daggers-exi-single-a"),
    );
    step(&mut cache, &mut engine, &b, &export);
    assert!(cache.row_sessions.get(SLOT).unwrap().pending().len() > 1);
    let script = engine.script().clone();
    let before = script.requests().len();
    let image = ImageView::new(a.1, a.2, a.1 as usize * 4, PixelFormat::Rgba8, &a.0).unwrap();
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    let result = cache
        .read(&image, &mut engine, Some(&export), None, || {
            script.requests().len() > before
        })
        .unwrap();
    assert!(result.is_none());
    let requests = script.requests();
    assert_eq!(requests.len() - before, 1, "no request after the cancel");
    assert_eq!(requests[before].layout, Layout::SingleLine);
    assert!(cache.row_sessions.get(SLOT).is_none());
}

#[test]
fn leaving_the_screen_clears_every_session() {
    let mut engine = partial_card();
    let export = export();
    let mut cache = RivenCache::default();
    let mut empty = frame("ether-daggers-exi-single-b");
    step(&mut cache, &mut engine, &empty, &export);
    assert!(cache.row_sessions.get(SLOT).is_some());
    empty.0.fill(0);
    let image = ImageView::new(
        empty.1,
        empty.2,
        empty.1 as usize * 4,
        PixelFormat::Rgba8,
        &empty.0,
    )
    .unwrap();
    cache.current.as_mut().unwrap().next_attempt = Instant::now();
    let gone = cache
        .read(&image, &mut engine, Some(&export), None, || false)
        .unwrap();
    assert!(gone.is_none());
    assert!(cache.row_sessions.get(SLOT).is_none());
}

mod synthetic {
    use super::*;
    use crate::riven_overlay::cycle_rows::{Ctx, Kind, Row, RowSession};

    fn session(rows: &[(&str, f32)]) -> RowSession {
        let (pixels, width, height) = frame("ether-daggers-exi-single-a");
        let image = ImageView::new(
            width,
            height,
            width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        let ink = super::super::super::cycle_fingerprint::CardInk::measure(&image, SLOT).unwrap();
        let rows = rows
            .iter()
            .enumerate()
            .map(|(index, (text, confidence))| Row {
                band: recognize::riven::RowBand {
                    top: index as u32 * 30,
                    bottom: index as u32 * 30 + 20,
                },
                kind: Kind::Unknown,
                text: (*text).into(),
                confidence: *confidence,
                locked: false,
                read_epoch: 0,
                candidate: None,
                stat: None,
            })
            .collect();
        RowSession {
            slot: SLOT,
            ink,
            scan_top: 0,
            epoch: 0,
            frame: 0,
            rows,
            strict: false,
        }
    }

    /// One more capture whose reread produced the rows' current text.
    fn capture(session: &mut RowSession) {
        session.epoch += 1;
        session.frame += 1;
        for row in &mut session.rows {
            if !row.locked {
                row.read_epoch = session.epoch;
            }
        }
    }

    /// Lock after two captures reading the same text.
    fn lock(session: &mut RowSession, ctx: Ctx<'_>) -> Result<(), ()> {
        session.classify();
        session.lock(ctx)?;
        capture(session);
        session.lock(ctx)
    }

    const TITLE: (&str, f32) = ("Ether Daggers Exi-", 0.95);

    #[test]
    fn only_confident_rows_lock_and_pending_rows_show_no_grade() {
        let export = export();
        let ctx = Ctx {
            export: Some(&export),
            catalog: None,
        };
        let mut card = session(&[
            TITLE,
            ("+80.7% Cold", 0.95),
            ("+81.8% Heat", 0.60),
            ("+112.1% Finisher Damage", 0.95),
        ]);
        lock(&mut card, ctx).unwrap();
        assert_eq!(card.pending(), [2]);
        assert!(!card.complete(ctx));
        let view = card.rows_view(ctx, Some(8)).unwrap();
        assert_eq!(
            grades(&view)
                .iter()
                .map(Option::is_some)
                .collect::<Vec<_>>(),
            [true, false, true]
        );
        assert_eq!(view[1].text, "+81.8% Heat");
    }

    #[test]
    fn unknown_shape_grades_nothing() {
        let export = export();
        let ctx = Ctx {
            export: Some(&export),
            catalog: None,
        };
        // The garbage row sits between stats: it may be a stat of any sign.
        let mut card = session(&[
            TITLE,
            ("+80.7% Cold", 0.95),
            ("@@ ???", 0.30),
            ("+112.1% Finisher Damage", 0.95),
        ]);
        lock(&mut card, ctx).unwrap();
        assert!(card.has_unknown());
        let view = card.rows_view(ctx, Some(8)).unwrap();
        assert!(
            view.iter()
                .all(|row| row.grade.is_none() && row.quality.is_none()),
            "{view:?}"
        );
        assert!(!card.complete(ctx));
    }

    #[test]
    fn reread_duplicating_a_locked_stat_contradicts() {
        let export = export();
        let ctx = Ctx {
            export: Some(&export),
            catalog: None,
        };
        let mut card = session(&[
            TITLE,
            ("+80.7% Cold", 0.95),
            ("+81.8% Heat", 0.60),
            ("+112.1% Finisher Damage", 0.95),
        ]);
        lock(&mut card, ctx).unwrap();
        card.rows[2].text = "+81.8% Cold".into();
        card.rows[2].confidence = 0.97;
        assert!(lock(&mut card, ctx).is_err());
    }

    #[test]
    fn locked_rows_are_never_pending() {
        let export = export();
        let ctx = Ctx {
            export: Some(&export),
            catalog: None,
        };
        let mut card = session(&[TITLE, ("+80.7% Cold", 0.95), ("+81.8% Heat", 0.95)]);
        lock(&mut card, ctx).unwrap();
        assert!(card.pending().is_empty());
        assert!(card.rows.iter().all(|row| row.locked));
        // Without an identified weapon no stat can be checked against the export, so nothing locks.
        let mut card = session(&[
            ("Ether Dag", 0.40),
            ("+80.7% Cold", 0.95),
            ("+81.8% Heat", 0.95),
        ]);
        lock(&mut card, ctx).unwrap();
        assert_eq!(card.pending(), [0, 1, 2]);
    }

    #[test]
    fn one_read_or_a_disagreeing_read_never_locks() {
        let export = export();
        let ctx = Ctx {
            export: Some(&export),
            catalog: None,
        };
        let mut card = session(&[TITLE, ("+80.7% Cold", 0.95), ("+81.8% Heat", 0.95)]);
        card.classify();
        card.lock(ctx).unwrap();
        // Captured once: a candidate that shows its text but is neither locked nor graded.
        assert!(
            card.rows
                .iter()
                .filter(|r| r.kind == Kind::Head)
                .all(|r| !r.locked)
        );
        let view = card.rows_view(ctx, Some(8)).unwrap();
        assert!(view.iter().all(|row| row.grade.is_none()));
        // The second capture reads another value: the candidate is replaced, nothing locks.
        capture(&mut card);
        card.rows[2].text = "+31.8% Heat".into();
        card.lock(ctx).unwrap();
        assert!(!card.rows[2].locked && card.rows[1].locked);
        assert_eq!(
            card.rows[2].candidate.as_ref().unwrap().0,
            "+31.8000|Percent|heat"
        );
        // Rereading the same capture does not count as a second read.
        card.lock(ctx).unwrap();
        assert!(!card.rows[2].locked);
        // A third capture agreeing with the replaced candidate confirms it.
        capture(&mut card);
        card.lock(ctx).unwrap();
        assert!(card.rows[2].locked);
    }
}
