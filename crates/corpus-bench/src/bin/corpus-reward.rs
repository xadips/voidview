//! Benchmark the whole-frame reward pipeline over corpus sets.
//! Use release builds for meaningful latency figures.
//!
//! ```text
//! cargo run --release -p corpus-bench --bin corpus-reward -- [--engine NAME]...
//!     [--prep binarised|raw|gray|all] [--rescore text|engine] [--shortlist N] [--data DIR]
//!     [--json PATH]
//! ```

mod support;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use corpus_bench::engines::registry;
use corpus_bench::pipelines::reward::{
    RewardReport, Skipped, load_cases, render_table, score_cases,
};
use corpus_bench::{Corpus, default_data_dir};
use recognize::Rescore;
use recognize::reward::{CropPrep, ReadOptions};

#[derive(Parser)]
#[command(bin_name = "corpus-reward", args_override_self = true)]
struct Args {
    #[arg(long)]
    engine: Vec<String>,
    #[arg(long, default_value = "binarised", value_parser = ["binarised", "raw", "gray", "all"])]
    prep: String,
    #[arg(long, default_value = "text", value_parser = ["text", "engine"])]
    rescore: String,
    #[arg(long, default_value_t = 8)]
    shortlist: usize,
    #[arg(long)]
    data: Option<PathBuf>,
    #[arg(long)]
    json: Option<PathBuf>,
}

fn main() -> ExitCode {
    let args: Args = support::parse();
    let wanted = args.engine;
    let preps = match args.prep.as_str() {
        "raw" => vec![CropPrep::Raw],
        "gray" => vec![CropPrep::Gray],
        "all" => CropPrep::ALL.to_vec(),
        _ => vec![CropPrep::Binarised],
    };
    let engine_rescore = args.rescore == "engine";
    let shortlist = args.shortlist;
    let data = args.data.unwrap_or_else(default_data_dir);
    let json = args.json.unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/corpus-reward.json")
    });

    let corpus = match Corpus::load(&data) {
        Ok(corpus) => corpus,
        Err(e) => {
            eprintln!("corpus-reward: {e}");
            return ExitCode::FAILURE;
        }
    };
    let problems = corpus.validate();
    if !problems.is_empty() {
        for problem in &problems {
            eprintln!("corpus-reward: {problem}");
        }
        return ExitCode::FAILURE;
    }
    let cases = match load_cases(&corpus) {
        Ok(cases) => cases,
        Err(e) => {
            eprintln!("corpus-reward: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut report = RewardReport {
        frames: cases.len(),
        engines: Vec::new(),
        skipped: Vec::new(),
    };
    for engine in registry() {
        if !wanted.is_empty() && !wanted.iter().any(|w| w == engine.name) {
            continue;
        }
        let factory = match engine.factory {
            Ok(factory) => factory,
            Err(reason) => {
                report.skipped.push(Skipped {
                    name: engine.name.to_owned(),
                    reason,
                });
                continue;
            }
        };
        for prep in &preps {
            let options = ReadOptions {
                prep: *prep,
                rescore: if engine_rescore {
                    Rescore::Engine { shortlist }
                } else {
                    Rescore::Text
                },
                ..ReadOptions::default()
            };
            match score_cases(factory.as_ref(), &cases, options) {
                Ok(done) => report.engines.push(done),
                Err(e) => report.skipped.push(Skipped {
                    name: format!("{} ({})", engine.name, prep.name()),
                    reason: e.to_string(),
                }),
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
                eprintln!("corpus-reward: writing {}: {e}", json.display());
                return ExitCode::FAILURE;
            }
        },
        Err(e) => {
            eprintln!("corpus-reward: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
