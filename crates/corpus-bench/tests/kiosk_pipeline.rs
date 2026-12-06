//! Kiosk pipeline regression coverage over the committed sets.

use std::path::PathBuf;

use corpus_bench::pipelines::kiosk::{load, render_table, score_engine};
use corpus_bench::{Vocabulary, default_data_dir};

fn extra_frames() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../recognize/tests/fixtures/kiosk")
}

fn loaded() -> corpus_bench::pipelines::kiosk::Loaded {
    load(&default_data_dir(), Some(&extra_frames())).expect("the kiosk sets load")
}

fn render_table_of(report: &corpus_bench::pipelines::kiosk::EngineKioskReport) -> String {
    render_table(&corpus_bench::pipelines::kiosk::KioskReport {
        frames: report.frames.len(),
        vocabulary: 0,
        missing_frames: vec![],
        engines: vec![report.clone()],
        skipped: vec![],
    })
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "minutes in a debug build; run with --release"
)]
fn the_chosen_kiosk_reader_names_every_label() {
    use recognize::choice::{self, Locations};
    let at = Locations::with_models(corpus_bench::engines::models_dir());
    let chosen = match choice::kiosk(&at) {
        Ok(chosen) => chosen,
        other => {
            assert!(
                std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none(),
                "the chosen kiosk engine is unavailable: {other:?}"
            );
            println!("skipped: the chosen kiosk engine is unavailable");
            return;
        }
    };
    let loaded = loaded();
    let vocab = Vocabulary::with_decoys(&loaded.names);
    let options = corpus_bench::pipelines::kiosk::Options {
        warm_runs: 0,
        read: chosen.read,
        ..corpus_bench::pipelines::kiosk::Options::default()
    };
    let report = score_engine(
        chosen.factory.as_ref(),
        &loaded.frames,
        vocab.set(),
        &options,
    )
    .expect("scores");
    let t = &report.totals;
    let g = &t.tally;
    assert_eq!(
        g.grid_matched,
        g.grid_expected,
        "{}",
        render_table_of(&report)
    );
    assert_eq!(g.basket_names, g.basket_expected);
    assert_eq!(g.basket_quantities, g.basket_expected);
    assert_eq!(g.wrong_chips(), 0);
    assert_eq!((t.blank_chips, t.foreign_chips, t.errors), (0, 0, 0));
    assert_eq!(
        t.cross_interface_chips, 0,
        "no chip when the mode is guessed wrong"
    );
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "minutes in a debug build; run with --release"
)]
fn the_chosen_kiosk_reader_names_every_label_on_parallel_workers_and_from_its_cache() {
    use recognize::choice::{self, Locations};
    let at = Locations::with_models(corpus_bench::engines::models_dir());
    let chosen = match choice::kiosk_workers(&at) {
        Ok(chosen) => chosen,
        other => {
            assert!(
                std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none(),
                "the chosen kiosk engine is unavailable: {other:?}"
            );
            println!("skipped: the chosen kiosk engine is unavailable");
            return;
        }
    };
    let loaded = loaded();
    let vocab = Vocabulary::with_decoys(&loaded.names);
    let options = corpus_bench::pipelines::kiosk::Options {
        warm_runs: 1,
        read: chosen.read,
        threads: choice::KIOSK_WORKERS,
        cache: true,
    };
    let report = score_engine(
        chosen.factory.as_ref(),
        &loaded.frames,
        vocab.set(),
        &options,
    )
    .expect("scores");
    let t = &report.totals;
    let g = &t.tally;
    assert_eq!(
        g.grid_matched,
        g.grid_expected,
        "{}",
        render_table_of(&report)
    );
    assert_eq!(g.basket_names, g.basket_expected);
    assert_eq!(g.basket_quantities, g.basket_expected);
    assert_eq!(g.wrong_chips(), 0);
    assert_eq!((t.blank_chips, t.foreign_chips, t.errors), (0, 0, 0));
    assert_eq!(t.cross_interface_chips, 0);
}
