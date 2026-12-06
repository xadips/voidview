//! Ignored release-mode OCR benchmark. Run
//! `cargo test -p recognize --release --test latency -- --ignored --nocapture`.

#![cfg(feature = "rten")]

mod common;

use std::time::{Duration, Instant};

use recognize::models::PPOCR_V6_TINY;
use recognize::ppocr::PpOcrModel;
use recognize::{CandidateSet, Charset, EngineFactory, Layout, OcrRequest, PixelRect};

use common::{fixture_gray, model_dir};

const RUNS: usize = 50;

fn stats(mut times: Vec<Duration>) -> String {
    times.sort();
    let at = |q: f64| times[((times.len() as f64 * q) as usize).min(times.len() - 1)];
    format!(
        "median {:.1} ms, p95 {:.1} ms, min {:.1} ms, max {:.1} ms over {} runs",
        at(0.5).as_secs_f64() * 1e3,
        at(0.95).as_secs_f64() * 1e3,
        times[0].as_secs_f64() * 1e3,
        times[times.len() - 1].as_secs_f64() * 1e3,
        times.len()
    )
}

fn names(count: usize) -> CandidateSet {
    let first = [
        "Ash", "Braton", "Dual", "Forma", "Nikana", "Octavia", "Paris", "Soma", "Zoren", "Boltor",
    ];
    let second = [
        "Prime", "Vandal", "Wraith", "Primed", "Mk1", "Dex", "Kuva", "Tenet",
    ];
    let third = [
        "Handle",
        "Blade",
        "Barrel",
        "Receiver",
        "Systems",
        "Chassis",
        "Neuroptics",
        "Stock",
        "Grip",
    ];
    let mut out = vec![String::from("Dual Zoren Prime Handle")];
    'fill: for a in first {
        for b in second {
            for c in third {
                for d in ["Blueprint", "Part", "Set", ""] {
                    if out.len() >= count {
                        break 'fill;
                    }
                    out.push(format!("{a} {b} {c} {d}").trim().to_owned());
                }
            }
        }
    }
    CandidateSet::new(out)
}

fn measure(label: &str, factory: &dyn EngineFactory) {
    let gray = fixture_gray();
    let started = Instant::now();
    let mut engine = factory.create().unwrap();
    println!(
        "{label}: load + warm-up {:.0} ms",
        started.elapsed().as_secs_f64() * 1e3
    );

    let sparse = OcrRequest {
        image: gray.view(),
        layout: Layout::Sparse,
        charset: Charset::Any,
        max_choices: 0,
    };
    engine.recognize(&sparse).unwrap();
    let times = (0..RUNS)
        .map(|_| {
            let t = Instant::now();
            engine.recognize(&sparse).unwrap();
            t.elapsed()
        })
        .collect();
    println!(
        "{label}: recognize fixture (720x174, Sparse, 1 row): {}",
        stats(times)
    );

    let row = gray
        .view()
        .crop(PixelRect {
            x: 0,
            y: 70,
            width: gray.width(),
            height: gray.height() - 70,
        })
        .unwrap();
    let single = OcrRequest {
        image: row,
        layout: Layout::SingleLine,
        charset: Charset::Any,
        max_choices: 0,
    };
    let times = (0..RUNS)
        .map(|_| {
            let t = Instant::now();
            engine.recognize(&single).unwrap();
            t.elapsed()
        })
        .collect();
    println!(
        "{label}: recognize title row (720x104, SingleLine): {}",
        stats(times)
    );

    for count in [40, 500, 5000] {
        let set = names(count);
        let ids: Vec<_> = set.ids().collect();
        let times = (0..RUNS)
            .map(|_| {
                let t = Instant::now();
                engine
                    .score_candidates(&sparse, &set, &ids)
                    .unwrap()
                    .unwrap();
                t.elapsed()
            })
            .collect();
        println!("{label}: score {} candidates: {}", set.len(), stats(times));
    }
}

#[test]
#[ignore = "prints timings"]
fn warm_latency() {
    let Some(dir) = model_dir(PPOCR_V6_TINY.dir_name) else {
        return;
    };
    let started = Instant::now();
    let model = PpOcrModel::verified(&dir).unwrap();
    println!(
        "model verify (read + sha256 x2 + dictionary): {:.0} ms",
        started.elapsed().as_secs_f64() * 1e3
    );
    #[cfg(feature = "rten")]
    measure(
        "ppocr-rten",
        &recognize::ppocr::rten::PpOcrRtenFactory::new(model),
    );
}
