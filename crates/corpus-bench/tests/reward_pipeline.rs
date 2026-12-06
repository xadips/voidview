//! Model-backed tests skip unavailable engines unless `VOIDVIEW_REQUIRE_MODELS` is set.

use std::sync::Arc;

use corpus::manifest::{Frame, FrameKind};
use corpus::pipelines::reward::load_default_frames;
use corpus_bench::pipelines::reward::{
    CaseKind, FrameCase, RewardReport, load_default_cases, render_table, score_cases,
};
use corpus_bench::{Rgba, default_data_dir};
use recognize::reward::{
    CardCandidates, ReadFailure, ReadOptions, RewardEntry, best_match, output_text, read_cards_in,
};
use recognize::{Charset, EngineFactory, ImageView, Layout, OcrRequest, PixelFormat};

fn cases() -> Vec<FrameCase> {
    load_default_cases().expect("the committed corpus loads")
}

fn frame(id: &str) -> FrameCase {
    load_default_frames(&[id])
        .expect("the frame loads")
        .remove(0)
}

fn stored_frames() -> Vec<Frame> {
    corpus::load_manifests(&default_data_dir())
        .expect("the manifests load")
        .into_iter()
        .flat_map(|(_, manifest)| manifest.frames)
        .filter(|frame| frame.file.is_some())
        .collect()
}

fn rgba_view(image: &Rgba) -> ImageView<'_> {
    ImageView::new(
        image.width(),
        image.height(),
        image.width() as usize * 4,
        PixelFormat::Rgba8,
        image.data(),
    )
    .unwrap()
}

fn names(cards: &[recognize::reward::RewardObservation]) -> Vec<&str> {
    cards.iter().map(|card| card.name.as_str()).collect()
}

fn entries(names: &[&str]) -> Vec<RewardEntry> {
    names
        .iter()
        .map(|name| RewardEntry::new(*name, 0))
        .collect()
}

fn pool() -> Vec<RewardEntry> {
    entries(&[
        "Braton Prime Blueprint",
        "2X Forma Blueprint",
        "Burston Prime Stock",
        "Trumna Prime Blueprint",
        "Braton Prime Receiver",
        "Burston Prime Receiver",
        "Trumna Prime Barrel",
        "Paris Prime Lower Limb",
    ])
}

fn pool_only(pool: &[RewardEntry]) -> CardCandidates<'_> {
    CardCandidates { pool, catalog: &[] }
}

const CARDS: [&str; 4] = [
    "Braton Prime Blueprint",
    "2X Forma Blueprint",
    "Burston Prime Stock",
    "Trumna Prime Blueprint",
];

fn chosen() -> Option<(Arc<dyn EngineFactory>, ReadOptions)> {
    use recognize::choice::{self, Locations};
    let at = Locations::with_models(corpus_bench::engines::models_dir());
    match choice::reward(&at) {
        Ok(chosen) => Some((Arc::from(chosen.factory), chosen.read)),
        other => {
            assert!(
                std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none(),
                "the chosen reward engine is unavailable: {other:?}"
            );
            println!("skipped: the chosen reward engine is unavailable");
            None
        }
    }
}

#[test]
fn the_calibrated_geometry_reads_a_real_reward_screen() {
    let Some((factory, options)) = chosen() else {
        return;
    };
    let frame = frame("reward-4card-1080p");
    let mut engine = factory.create().unwrap();
    let catalog = pool();
    let pool = entries(&["2X Forma Blueprint", "Burston Prime Stock"]);
    let cards = read_cards_in(
        engine.as_mut(),
        &frame.view(),
        CardCandidates {
            pool: &pool,
            catalog: &catalog,
        },
        options,
    )
    .unwrap();
    assert_eq!(names(&cards), CARDS);
    assert_eq!(cards.len(), 4);
}

#[test]
fn a_16_10_screen_is_read_where_a_16_10_screen_actually_sits() {
    let Some((factory, options)) = chosen() else {
        return;
    };
    let frame = frame("reward-4card-800p");
    assert_eq!((frame.image.width(), frame.image.height()), (1280, 800));
    let mut engine = factory.create().unwrap();
    let pool = pool();
    let cards = read_cards_in(engine.as_mut(), &frame.view(), pool_only(&pool), options).unwrap();
    assert_eq!(names(&cards), CARDS);
    for card in &cards {
        assert!(
            card.confidence >= 0.85,
            "{} read at only {}",
            card.name,
            card.confidence
        );
    }
}

#[test]
fn a_three_card_screen_is_read_where_a_three_card_screen_actually_sits() {
    let Some((factory, options)) = chosen() else {
        return;
    };
    let frame = frame("reward-3card-1080p");
    let mut engine = factory.create().unwrap();
    let pool = pool();
    let cards = read_cards_in(engine.as_mut(), &frame.view(), pool_only(&pool), options).unwrap();
    assert_eq!(names(&cards), &CARDS[..3]);
    for card in &cards {
        assert!(
            card.confidence >= 0.85,
            "{} read at only {}",
            card.name,
            card.confidence
        );
    }
}

#[test]
fn a_title_that_wraps_to_two_lines_is_not_clipped() {
    let Some((factory, options)) = chosen() else {
        return;
    };
    let frame = frame("reward-4card-wrapped");
    let wrapped_pool = entries(&[
        "Caliban Prime Chassis Blueprint",
        "Caliban Prime Blueprint",
        "Caliban Prime Neuroptics Blueprint",
        "Bronco Prime Receiver",
        "Bronco Prime Barrel",
        "Forma Blueprint",
    ]);
    let mut engine = factory.create().unwrap();
    let cards = read_cards_in(
        engine.as_mut(),
        &frame.view(),
        pool_only(&wrapped_pool),
        options,
    )
    .unwrap();
    assert_eq!(
        names(&cards),
        [
            "Caliban Prime Chassis Blueprint",
            "Bronco Prime Receiver",
            "Forma Blueprint",
            "Caliban Prime Blueprint"
        ]
    );
    for card in &cards {
        assert!(
            card.confidence >= 0.94,
            "{} read at only {}",
            card.name,
            card.confidence
        );
    }
}

#[test]
fn an_ornament_above_the_title_does_not_swallow_the_read() {
    let Some((factory, _)) = chosen() else {
        return;
    };
    let (dir, sample) = corpus::load_manifests(&default_data_dir())
        .expect("the manifests load")
        .into_iter()
        .find_map(|(dir, manifest)| {
            manifest
                .samples
                .into_iter()
                .find(|sample| sample.id == "reward-ornament-prepared")
                .map(|sample| (dir, sample))
        })
        .expect("the ornament crop is in the corpus");
    assert!(sample.prepared);
    let crop = Rgba::decode_png(&std::fs::read(dir.join(sample.file)).unwrap()).unwrap();
    let gray: Vec<u8> = crop
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| recognize::luma(p[0], p[1], p[2]))
        .collect();
    let image =
        ImageView::gray(crop.width(), crop.height(), &gray).expect("the crop is a valid image");
    let mut engine = factory.create().unwrap();
    let output = engine
        .recognize(&OcrRequest {
            image,
            layout: Layout::Sparse,
            charset: Charset::Any,
            max_choices: 0,
        })
        .unwrap();
    let text = output_text(&output);
    let live_pool = entries(&[
        "Dual Zoren Prime Handle",
        "Braton Prime Receiver",
        "Gyre Prime Blueprint",
        "Valkyr Prime Blueprint",
        "Quassus Prime Blade",
        "Venato Prime Blueprint",
        "Forma Blueprint",
    ]);
    let (name, score) = best_match(&text, &live_pool).expect("a candidate always scores");
    assert_eq!(name, "Dual Zoren Prime Handle", "read {text:?}");
    assert!(score >= 0.95, "read {text:?} scored only {score}");
}

#[test]
fn a_capture_at_the_wrong_scale_must_be_resampled_before_it_reads() {
    let Some((factory, options)) = chosen() else {
        return;
    };
    let frame = frame("reward-4card-1080p");
    let screen = &frame.image;
    let scaled = screen.resize(2880, 1620).unwrap();
    let mut clipped = Rgba::filled(1920, 1080, [0, 0, 0, 0]).unwrap();
    clipped.paste(&scaled, 0, 0);
    let mut engine = factory.create().unwrap();
    let pool = pool();
    assert!(
        read_cards_in(
            engine.as_mut(),
            &rgba_view(&clipped),
            pool_only(&pool),
            options
        )
        .is_err(),
        "an unresampled 1.5x capture must not read"
    );
    let restored = scaled.resize(1920, 1080).unwrap();
    let cards = read_cards_in(
        engine.as_mut(),
        &rgba_view(&restored),
        pool_only(&pool),
        options,
    )
    .unwrap();
    assert_eq!(cards.len(), 4);
}

const ROUTINE_NEGATIVE_FRAMES: &[&str] = &["blank-black-1080p", "kiosk-open", "reward-1card-relay"];

#[test]
fn blank_and_kiosk_frames_publish_nothing_on_every_engine() {
    let cases = load_default_frames(ROUTINE_NEGATIVE_FRAMES).expect("the frames load");
    assert_eq!(
        cases.iter().map(|case| case.kind).collect::<Vec<_>>(),
        [CaseKind::Blank, CaseKind::OffScreen, CaseKind::Solo]
    );
    assert_negative_frames(&cases);
}

#[test]
fn additional_negative_frames_publish_nothing_on_every_engine() {
    let frames = stored_frames();
    let ids: Vec<_> = frames
        .iter()
        .filter(|frame| {
            (frame.kind != FrameKind::Reward || frame.cards.len() < 2)
                && !ROUTINE_NEGATIVE_FRAMES.contains(&frame.id.as_str())
        })
        .map(|frame| frame.id.as_str())
        .collect();
    let cases = load_default_frames(&ids).expect("the frames load");
    assert_negative_frames(&cases);
}

fn assert_negative_frames(cases: &[FrameCase]) {
    let everything = &cases.first().expect("negative frames are present").catalog;
    let mut ran = 0;
    for (name, factory, options) in blank_frame_readers() {
        let mut engine = factory.create().unwrap();
        for case in cases.iter().filter(|c| c.kind.publishes_nothing()) {
            let read = read_cards_in(
                engine.as_mut(),
                &case.view(),
                CardCandidates {
                    pool: &case.pool,
                    catalog: everything,
                },
                options,
            );
            assert!(
                matches!(
                    read,
                    Err(ReadFailure::Blank { .. } | ReadFailure::NoMatch { .. })
                ),
                "{name} published or failed on {} ({:?}): {read:?}",
                case.id,
                case.kind
            );
        }
        ran += 1;
    }
    if std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_some() {
        assert!(
            ran >= 1,
            "VOIDVIEW_REQUIRE_MODELS is set but no engine could be built"
        );
    }
    println!("{ran} engines read the blank and off-screen frames");
}

fn blank_frame_readers() -> Vec<(String, Arc<dyn EngineFactory>, ReadOptions)> {
    if cfg!(debug_assertions) {
        return chosen()
            .map(|(factory, options)| {
                (recognize::choice::ENGINE_LABEL.to_owned(), factory, options)
            })
            .into_iter()
            .collect();
    }
    corpus_bench::engines::base_registry()
        .into_iter()
        .filter_map(|entry| {
            let factory = Arc::from(entry.factory.ok()?);
            Some((entry.name.to_owned(), factory, ReadOptions::default()))
        })
        .collect()
}

#[test]
fn every_frame_kind_is_in_the_corpus() {
    let frames = stored_frames();
    assert!(frames.iter().any(|f| f.kind == FrameKind::Blank));
    assert!(frames.iter().any(|f| f.kind == FrameKind::Kiosk));
    assert!(
        frames
            .iter()
            .any(|f| f.kind == FrameKind::Reward && f.cards.len() == 1)
    );
    let counts: std::collections::BTreeSet<usize> = frames
        .iter()
        .filter(|f| f.kind == FrameKind::Reward && f.cards.len() >= 2)
        .map(|f| f.cards.len())
        .collect();
    assert_eq!(counts, [2, 3, 4].into());
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "minutes in a debug build; run with --release"
)]
fn the_chosen_reward_reader_names_every_card() {
    use recognize::choice::{self, Locations};
    let at = Locations::with_models(corpus_bench::engines::models_dir());
    let chosen = match choice::reward(&at) {
        Ok(chosen) => chosen,
        other => {
            assert!(
                std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none(),
                "the chosen reward engine is unavailable: {other:?}"
            );
            println!("skipped: the chosen reward engine is unavailable");
            return;
        }
    };
    let report = score_cases(chosen.factory.as_ref(), &cases(), chosen.read).expect("scores");
    let t = &report.totals;
    assert_eq!(
        t.pipeline_matched,
        t.pipeline_cards,
        "{}",
        render_table(&RewardReport {
            frames: report.frames.len(),
            engines: vec![report.clone()],
            skipped: Vec::new(),
        })
    );
    assert_eq!(t.frames_correct, t.frames);
    assert_eq!(
        (t.blank_wrong, t.off_screen_wrong, t.solo_wrong, t.errors),
        (0, 0, 0, 0)
    );
}
