//! Score OCR engines over the corpus.
//! Use release builds for meaningful latency figures.
//!
//! ```text
//! cargo run --release -p corpus-bench --bin corpus-score -- [--engine NAME]...
//!     [--prep raw|binarised|gray|all] [--group-by kind|kind-set|theme|resolution|origin|set]
//!     [--shortlist N] [--full-vocabulary] [--limit N] [--data DIR] [--json PATH]
//! ```

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, ValueEnum};
use corpus_bench::engines::registry;
use corpus_bench::score::{Report, Skipped};
use corpus_bench::{Corpus, GroupBy, Options, Prep, Vocabulary, default_data_dir, score_engine};

/// `--prep`: one preparation, or `all` of them.
#[derive(Clone, Copy, ValueEnum)]
enum PrepChoice {
    Raw,
    Binarised,
    Gray,
    All,
}

impl PrepChoice {
    fn preps(self) -> Vec<Prep> {
        match self {
            Self::Raw => vec![Prep::Raw],
            Self::Binarised => vec![Prep::Binarised],
            Self::Gray => vec![Prep::Gray],
            Self::All => Prep::ALL.to_vec(),
        }
    }
}

#[derive(Parser)]
#[command(bin_name = "corpus-score", args_override_self = true)]
struct Args {
    #[arg(long)]
    engine: Vec<String>,
    #[arg(long, value_enum)]
    prep: Option<PrepChoice>,
    #[arg(long, value_enum)]
    group_by: Option<GroupBy>,
    #[arg(long)]
    shortlist: Option<usize>,
    #[arg(long)]
    full_vocabulary: bool,
    #[arg(long)]
    limit: Option<usize>,
    #[arg(long)]
    data: Option<PathBuf>,
    #[arg(long)]
    json: Option<PathBuf>,
}

fn main() -> ExitCode {
    let args: Args = corpus::cli_args::parse();
    let wanted = args.engine;
    let mut opts = Options::default();
    if let Some(prep) = args.prep {
        opts.preps = prep.preps();
    }
    if let Some(group) = args.group_by {
        opts.group_by = group;
    }
    if let Some(shortlist) = args.shortlist {
        opts.shortlist = shortlist;
    }
    opts.limit = args.limit;
    opts.full_vocabulary = args.full_vocabulary;
    let data = args.data.unwrap_or_else(default_data_dir);
    let json = args.json.unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/corpus-score.json")
    });

    let corpus = match Corpus::load(&data) {
        Ok(corpus) => corpus,
        Err(e) => {
            eprintln!("corpus-score: {e}");
            return ExitCode::FAILURE;
        }
    };
    let problems = corpus.validate();
    if !problems.is_empty() {
        for problem in &problems {
            eprintln!("corpus-score: {problem}");
        }
        return ExitCode::FAILURE;
    }
    let vocab = Vocabulary::with_decoys(&corpus.names());
    let mut report = Report {
        corpus_samples: corpus.samples.len(),
        vocabulary: vocab.len(),
        group_by: format!("{:?}", opts.group_by).to_lowercase(),
        engines: Vec::new(),
        skipped: Vec::new(),
    };
    for engine in registry() {
        if !wanted.is_empty() && !wanted.iter().any(|w| w == engine.name) {
            continue;
        }
        match engine.factory {
            Err(reason) => report.skipped.push(Skipped {
                name: engine.name.to_owned(),
                reason,
            }),
            Ok(factory) => match score_engine(factory.as_ref(), &corpus, &vocab, &opts) {
                Ok(done) => report.engines.push(done),
                Err(e) => report.skipped.push(Skipped {
                    name: engine.name.to_owned(),
                    reason: e.to_string(),
                }),
            },
        }
    }
    print!("{}", report.render_table());
    if let Some(parent) = json.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match serde_json::to_string_pretty(&report) {
        Ok(text) => match std::fs::write(&json, text) {
            Ok(()) => eprintln!("\nresult: {}", json.display()),
            Err(e) => {
                eprintln!("corpus-score: writing {}: {e}", json.display());
                return ExitCode::FAILURE;
            }
        },
        Err(e) => {
            eprintln!("corpus-score: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
