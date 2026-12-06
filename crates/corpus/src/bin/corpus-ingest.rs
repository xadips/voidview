//! Rebuild corpus sample sets from plans.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use corpus::default_data_dir;
use corpus::ingest::{Plan, run};

#[derive(Parser)]
#[command(bin_name = "corpus-ingest", args_override_self = true)]
struct Args {
    #[arg(long)]
    sources: PathBuf,
    #[arg(long)]
    out: Option<PathBuf>,
    #[arg(required = true)]
    plans: Vec<PathBuf>,
}

fn main() -> ExitCode {
    let Args {
        sources,
        out,
        plans,
    } = corpus::cli_args::parse();
    let out = out.unwrap_or_else(default_data_dir);
    for path in plans {
        let result = Plan::read(&path).and_then(|plan| run(&plan, Path::new(&sources), &out));
        match result {
            Ok(manifest) => println!(
                "{}: {} frames, {} samples",
                manifest.set,
                manifest.frames.len(),
                manifest.samples.len()
            ),
            Err(e) => {
                eprintln!("corpus-ingest: {}: {e}", path.display());
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn valid_control_character_paths_are_kept() {
        let args =
            Args::try_parse_from(["corpus-ingest", "--sources", "out\u{1b}file", "plan.json"])
                .unwrap();
        assert_eq!(args.sources, PathBuf::from("out\u{1b}file"));
    }
}
