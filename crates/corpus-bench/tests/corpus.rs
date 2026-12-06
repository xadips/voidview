//! The committed corpus: structure, labels and the harness over the real data.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use corpus_bench::engines::find;
use corpus_bench::manifest::{ALLOWED_LICENSES, FrameKind};
use corpus_bench::score::{Options, run_prep};
use corpus_bench::{Corpus, Origin, Prep, SampleKind, Vocabulary, default_data_dir, score_engine};
use recognize::{FakeEngine, OcrLine, OcrOutput, OcrWord, PixelRect};

fn corpus() -> Corpus {
    Corpus::load(&default_data_dir()).expect("the committed corpus loads")
}

#[test]
fn the_committed_corpus_is_valid() {
    let corpus = corpus();
    let problems = corpus.validate();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn the_corpus_covers_the_planned_variety() {
    let corpus = corpus();
    assert!(corpus.manifests.len() >= 4);
    for (_, manifest) in &corpus.manifests {
        assert!(!manifest.provenance.trim().is_empty(), "{}", manifest.set);
        assert!(
            ALLOWED_LICENSES.contains(&manifest.license.as_str()),
            "{}",
            manifest.set
        );
    }
    for loaded in &corpus.samples {
        let manifest = &corpus
            .manifests
            .iter()
            .find(|(_, manifest)| manifest.set == loaded.set)
            .expect("loaded sample has a manifest")
            .1;
        assert_eq!(loaded.provenance, manifest.provenance_of(&loaded.sample));
        assert_eq!(loaded.license, manifest.license_of(&loaded.sample));
        assert!(!loaded.provenance.trim().is_empty(), "{}", loaded.sample.id);
        assert!(
            ALLOWED_LICENSES.contains(&loaded.license.as_str()),
            "{}",
            loaded.sample.id
        );
    }
    let kinds: BTreeSet<SampleKind> = corpus.samples.iter().map(|s| s.sample.kind).collect();
    for kind in [
        SampleKind::RewardTitle,
        SampleKind::KioskLabel,
        SampleKind::BasketName,
        SampleKind::Quantity,
        SampleKind::Blank,
    ] {
        assert!(kinds.contains(&kind), "no {kind:?} samples");
    }
    let heights: BTreeSet<u32> = corpus
        .samples
        .iter()
        .map(|s| s.sample.resolution[1])
        .collect();
    for height in [607, 800, 1080, 1199, 1413, 1440, 2160] {
        assert!(
            heights.contains(&height),
            "no samples at {height} px high: {heights:?}"
        );
    }
    let themes: BTreeSet<&str> = corpus
        .samples
        .iter()
        .map(|s| s.sample.theme.as_str())
        .collect();
    assert!(themes.len() >= 4, "{themes:?}");
    let origins: BTreeSet<Origin> = corpus.samples.iter().map(|s| s.sample.origin).collect();
    assert_eq!(origins.len(), 3);
    let mut card_counts = BTreeSet::new();
    for (_, manifest) in &corpus.manifests {
        for frame in manifest
            .frames
            .iter()
            .filter(|f| f.kind == FrameKind::Reward)
        {
            card_counts.insert(frame.cards.len());
        }
    }
    assert_eq!(card_counts, BTreeSet::from([1, 2, 3, 4]));
    assert!(
        corpus
            .samples
            .iter()
            .any(|s| s.sample.quantity.is_some_and(|q| q > 1))
    );
    assert!(
        corpus
            .manifests
            .iter()
            .any(|(_, m)| m.frames.iter().any(|f| f.kind == FrameKind::Blank))
    );
}

#[test]
fn committed_data_stays_compact() {
    fn size(dir: &Path) -> u64 {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    size(&path)
                } else {
                    path.metadata().unwrap().len()
                }
            })
            .sum()
    }
    let bytes = size(&default_data_dir());
    assert!(
        bytes <= 40 * 1024 * 1024,
        "{bytes} bytes committed; the budget is 40 MiB"
    );
}

fn output(text: &str) -> OcrOutput {
    let rect = PixelRect {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
    };
    OcrOutput {
        lines: text
            .lines()
            .map(|line| OcrLine {
                words: line
                    .split_whitespace()
                    .map(|w| OcrWord {
                        text: w.to_owned(),
                        confidence: 1.0,
                        bbox: rect,
                        symbols: Vec::new(),
                    })
                    .collect(),
                bbox: rect,
                confidence: 1.0,
            })
            .collect(),
        elapsed: Duration::ZERO,
    }
}

#[test]
fn a_silent_engine_scores_zero_and_never_fires_on_blanks() {
    let corpus = corpus();
    let vocab = Vocabulary::with_decoys(&corpus.names());
    let mut engine = FakeEngine::always(Ok(output("")));
    let run = run_prep(
        &mut engine,
        &corpus,
        &vocab,
        Prep::Binarised,
        &Options::default(),
    );
    let plain_quantities = corpus
        .samples
        .iter()
        .filter(|s| s.sample.quantity == Some(1))
        .count();
    assert_eq!(run.total.exact, plain_quantities);
    assert_eq!(run.total.closed_text, 0);
    assert_eq!(
        (run.total.blank_raw_false, run.total.blank_closed_false),
        (0, 0)
    );
}

fn ppocr_kiosk_report() -> Option<corpus_bench::EngineReport> {
    let corpus = corpus();
    let vocab = Vocabulary::with_decoys(&corpus.names());
    let Some(entry) = find("ppocr-v6t-rten") else {
        println!("skipped: this platform has no ppocr-v6t-rten engine");
        return None;
    };
    let factory = match entry.factory {
        Ok(factory) => factory,
        Err(reason) => {
            assert!(
                std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none(),
                "ppocr-v6t-rten is required but unavailable: {reason}"
            );
            println!("skipped: ppocr-v6t-rten is unavailable ({reason})");
            return None;
        }
    };
    let opts = Options {
        preps: vec![Prep::Raw],
        ..Options::default()
    };
    Some(score_engine(factory.as_ref(), &corpus, &vocab, &opts).expect("ppocr-v6t-rten scores"))
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "about 80 s in a debug build; run with --release"
)]
fn the_production_reader_reads_the_corpus() {
    let Some(report) = ppocr_kiosk_report() else {
        return;
    };
    assert_eq!(report.name, "ppocr-rten");
    let run = report.runs.iter().find(|r| r.prep == "raw").unwrap();
    let t = &run.total;
    assert_eq!(t.errors, 0);
    let closed = t.closed_text_rate().unwrap();
    assert!(closed >= 0.98, "closed-vocabulary accuracy {closed}");
    let engine_closed = t.closed_engine_rate().unwrap();
    assert!(
        engine_closed >= 0.98,
        "engine-scored closed-vocabulary accuracy {engine_closed}"
    );
    assert!(
        t.exact_rate().unwrap() >= 0.78,
        "exact {:?}",
        t.exact_rate()
    );
    assert_eq!(t.blank_closed_false, 0);
    assert!(run.read_latency.n > 100 && run.read_latency.median_ms > 0.0);
    println!(
        "{}",
        corpus_bench::render_table(&corpus_bench::score::Report {
            corpus_samples: t.samples,
            vocabulary: 0,
            group_by: String::from("kind"),
            engines: vec![report.clone()],
            skipped: Vec::new(),
        })
    );
}
