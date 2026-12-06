//! Benchmark the whole-frame kiosk pipeline over corpus sets.
//! Use release builds for meaningful latency figures.
//!
//! ```text
//! cargo run --release -p corpus-bench --bin corpus-kiosk -- [--engine NAME]... [--warm N]
//!     [--prep binarised|raw|gray] [--retry binarised|raw|gray|none]
//!     [--quantity raw|same|name] [--threads N] [--cache] [--rescore text|engine] [--shortlist N] [--data DIR]
//!     [--frames DIR] [--json PATH]
//! ```

mod support;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use corpus_bench::Vocabulary;
use corpus_bench::default_data_dir;
use corpus_bench::engines::registry_with_threads;
use corpus_bench::pipelines::kiosk::{KioskReport, Options, load, render_table, score_engine};
use corpus_bench::score::Skipped;
use recognize::Rescore;
use recognize::kiosk::QuantityPrep;
use recognize::reward::CropPrep;

#[derive(Parser)]
#[command(bin_name = "corpus-kiosk", args_override_self = true)]
struct Args {
    #[arg(long)]
    engine: Vec<String>,
    #[arg(long)]
    warm: Option<usize>,
    #[arg(long, value_parser = ["binarised", "raw", "gray"])]
    prep: Option<String>,
    #[arg(long, value_parser = ["binarised", "raw", "gray", "none"])]
    retry: Option<String>,
    #[arg(long, value_parser = ["raw", "same", "name"])]
    quantity: Option<String>,
    #[arg(long)]
    threads: Option<usize>,
    #[arg(long)]
    cache: bool,
    #[arg(long, default_value = "text", value_parser = ["text", "engine"])]
    rescore: String,
    #[arg(long, default_value_t = 32)]
    shortlist: usize,
    #[arg(long)]
    data: Option<PathBuf>,
    #[arg(long)]
    frames: Option<PathBuf>,
    #[arg(long)]
    json: Option<PathBuf>,
}

fn crop_prep(value: &str) -> CropPrep {
    match value {
        "raw" => CropPrep::Raw,
        "gray" => CropPrep::Gray,
        _ => CropPrep::Binarised,
    }
}

fn main() -> ExitCode {
    let args: Args = support::parse();
    let wanted = args.engine;
    let mut options = Options::default();
    if let Some(warm) = args.warm {
        options.warm_runs = warm;
    }
    if let Some(prep) = args.prep.as_deref() {
        options.read.names = crop_prep(prep);
    }
    if let Some(retry) = args.retry.as_deref() {
        options.read.retry = (retry != "none").then(|| crop_prep(retry));
    }
    if let Some(quantity) = args.quantity.as_deref() {
        options.read.quantity = match quantity {
            "raw" => QuantityPrep::Raw,
            "same" => QuantityPrep::SameAsNames,
            _ => QuantityPrep::FromName,
        };
    }
    if let Some(threads) = args.threads {
        options.threads = threads;
    }
    options.cache = args.cache;
    let engine_rescore = args.rescore == "engine";
    let shortlist = args.shortlist;
    let data = args.data.unwrap_or_else(default_data_dir);
    let frames = args.frames.unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../recognize/tests/fixtures/kiosk")
    });
    let json = args.json.unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/corpus-kiosk.json")
    });

    if engine_rescore {
        options.read.rescore = Rescore::Engine { shortlist };
    }
    let loaded = match load(&data, Some(&frames)) {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("corpus-kiosk: {e}");
            return ExitCode::FAILURE;
        }
    };
    let vocab = Vocabulary::with_decoys(&loaded.names);
    let mut report = KioskReport {
        frames: loaded.frames.len(),
        vocabulary: vocab.len(),
        missing_frames: loaded.missing,
        engines: Vec::new(),
        skipped: Vec::new(),
    };
    // Workers read on engines of their own, each on a one-thread pool.
    let pool = (options.threads > 1).then_some(1);
    for engine in registry_with_threads(pool) {
        if !wanted.is_empty() && !wanted.iter().any(|w| w == engine.name) {
            continue;
        }
        match engine.factory {
            Err(reason) => report.skipped.push(Skipped {
                name: engine.name.to_owned(),
                reason,
            }),
            Ok(factory) => {
                match score_engine(factory.as_ref(), &loaded.frames, vocab.set(), &options) {
                    Ok(done) => report.engines.push(done),
                    Err(e) => report.skipped.push(Skipped {
                        name: engine.name.to_owned(),
                        reason: e.to_string(),
                    }),
                }
            }
        }
    }
    print!("{}", render_table(&report));
    if let Some(parent) = json.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match serde_json::to_string_pretty(&report) {
        Ok(text) => match std::fs::write(&json, text) {
            Ok(()) => eprintln!("\nresult: {}", json.display()),
            Err(e) => {
                eprintln!("corpus-kiosk: writing {}: {e}", json.display());
                return ExitCode::FAILURE;
            }
        },
        Err(e) => {
            eprintln!("corpus-kiosk: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
