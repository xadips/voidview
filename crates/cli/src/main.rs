//! voidview-cli: a headless harness for the Voidview runtime.

#[cfg(feature = "live-checks")]
mod app_overlay;
mod args;
#[cfg(feature = "live-checks")]
mod check;
mod commands;
#[cfg(feature = "live-checks")]
mod dataset_check;
#[cfg(target_os = "linux")]
mod desktop;
#[cfg(feature = "live-checks")]
mod gamescope;
mod help;
mod kiosk_poller;
#[cfg(feature = "live-checks")]
mod market_buy_check;
#[cfg(feature = "live-checks")]
mod market_signin_check;
mod overlay_wire;
mod prompt;
mod render;
#[cfg(feature = "live-checks")]
mod reward_overlay_latency;
mod reward_session;
mod rivens;
mod session;
mod timers;
#[cfg(feature = "live-checks")]
mod wayland;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use corpus::add::Request as CorpusRequest;
use platform::logging::{self, LogOptions};
use platform::paths::Paths;

#[cfg(feature = "live-checks")]
use args::{Check, ResultArgs};
use args::{CorpusOptions, Invocation, Parsed, RuntimeCommand};

fn run(
    offline: bool,
    timeout: Option<std::time::Duration>,
    command: RuntimeCommand,
) -> Result<(), String> {
    let paths = Paths::resolve().map_err(|error| format!("cannot resolve paths: {error}"))?;
    paths
        .ensure()
        .map_err(|error| format!("cannot create directories: {error}"))?;
    let _log = logging::init(
        &paths,
        LogOptions {
            stderr: true,
            default_filter: "info",
        },
    )
    .map_err(|error| format!("cannot start logging: {error}"))?;
    platform::crash::install_panic_hook(&paths);
    tracing::info!(
        version = build_info::BUILD_ID,
        log_dir = %paths.logs_dir().display(),
        "voidview-cli starting"
    );

    match command {
        #[cfg(target_os = "linux")]
        RuntimeCommand::Desktop { command } => desktop::run(&paths, command),
        RuntimeCommand::Paths => {
            let entries = [
                ("config", paths.config.clone()),
                ("data", paths.data.clone()),
                ("cache", paths.cache.clone()),
                ("state", paths.state.clone()),
                ("setup_file", paths.setup_file()),
                ("database", paths.database()),
                ("logs", paths.logs_dir()),
                ("crashes", paths.crash_dir()),
                ("thumbnails", paths.thumbnails_dir()),
            ];
            for (name, path) in entries {
                println!("{name}: {}", path.display());
            }
            Ok(())
        }
        RuntimeCommand::Status { wait } => commands::status(&paths, offline, wait),
        RuntimeCommand::Watch { seconds } => commands::watch(&paths, offline, seconds),
        RuntimeCommand::Mode { mode } => commands::mode(&paths, offline, mode),
        RuntimeCommand::Refresh { target } => commands::refresh(&paths, offline, &target, timeout),
        RuntimeCommand::Fake => commands::fake(&paths),
        RuntimeCommand::Overlay => overlay_wire::run(&paths, None, false),
        #[cfg(feature = "live-checks")]
        RuntimeCommand::Check {
            check: Check::OverlayWire(ResultArgs { result }),
        } => overlay_wire::run(&paths, result, true),
        #[cfg(feature = "live-checks")]
        RuntimeCommand::Check {
            check: Check::AppOverlay(ResultArgs { result }),
        } => app_overlay::run(&paths, result),
        #[cfg(feature = "live-checks")]
        RuntimeCommand::Check {
            check:
                check @ (Check::DatasetFreshness(_)
                | Check::CollectionProgress(_)
                | Check::Foundry(_)
                | Check::RelicBrowser(_)
                | Check::Arbitrations(_)
                | Check::DesktopPolish(_)
                | Check::RivenOverlay(_)
                | Check::OverlayScan(_)
                | Check::KdeCapture(_)
                | Check::WaylandCompositors(_)),
        } => dataset_check::run(&paths, check),
        #[cfg(feature = "live-checks")]
        RuntimeCommand::Check {
            check: Check::RewardOverlayLatency(ResultArgs { result }),
        } => overlay_wire::run_latency(&paths, result),
        RuntimeCommand::Timers => timers::run(&paths, offline, timeout),
        RuntimeCommand::Market { command } => commands::market(&paths, offline, &command, timeout),
        #[cfg(feature = "live-checks")]
        RuntimeCommand::Check {
            check: Check::InventorySync(ResultArgs { result }),
        } => check::inventory_sync(&paths, offline, result, timeout),
        RuntimeCommand::Rivens => rivens::run(&paths, offline, timeout),
        #[cfg(feature = "live-checks")]
        RuntimeCommand::Check {
            check: Check::Wayland(ResultArgs { result }),
        } => wayland::run(&paths, result),
        #[cfg(feature = "live-checks")]
        RuntimeCommand::Check {
            check: Check::Gamescope(ResultArgs { result }),
        } => gamescope::run(&paths, result, timeout),
        #[cfg(feature = "live-checks")]
        RuntimeCommand::Check {
            check: Check::RewardSession(ResultArgs { result }),
        } => reward_session::run(&paths, result),
        #[cfg(feature = "live-checks")]
        RuntimeCommand::Check {
            check: Check::KioskPoller(ResultArgs { result }),
        } => kiosk_poller::run(
            &paths,
            result,
            timeout.unwrap_or(kiosk_poller::DEFAULT_TIMEOUT),
        ),
        #[cfg(feature = "live-checks")]
        RuntimeCommand::Check {
            check: Check::RivenCompat(ResultArgs { result }),
        } => check::riven_compat(&paths, offline, result, timeout),
        #[cfg(feature = "live-checks")]
        RuntimeCommand::Check {
            check:
                Check::MarketOrders {
                    item,
                    buy,
                    output: ResultArgs { result },
                },
        } => market_buy_check::dispatch(&paths, offline, (item.as_deref(), buy), result, timeout),
        #[cfg(feature = "live-checks")]
        RuntimeCommand::Check {
            check: Check::MarketSignin(ResultArgs { result }),
        } => market_signin_check::run(&paths, offline, result, timeout),
    }
}

fn corpus_add(request: &CorpusRequest, options: &CorpusOptions) -> Result<(), String> {
    let cwd = std::env::current_dir().ok();
    let options = corpus::add::Options {
        corpus_dir: corpus_directory(cwd.as_deref(), options.corpus_dir.as_deref())?,
        plans_dir: options.plans_dir.clone(),
        dry_run: options.dry_run,
    };
    let report = corpus::add::add(request, &options).map_err(|error| error.to_string())?;
    print!("{}", report.render());
    Ok(())
}

fn corpus_directory(cwd: Option<&Path>, explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        return Ok(path.to_path_buf());
    }
    cwd.and_then(|cwd| {
        cwd.ancestors().find(|dir| {
            dir.join("Cargo.toml").is_file() && dir.join("crates/corpus/Cargo.toml").is_file()
        })
    })
    .map(|checkout| checkout.join("crates/corpus/data"))
    .ok_or_else(|| "cannot find a Voidview checkout; supply --corpus DIR".to_owned())
}

fn main() -> ExitCode {
    let parsed = match args::parse(std::env::args_os().skip(1)) {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("voidview-cli: {message}");
            return ExitCode::from(2);
        }
    };
    let result = match parsed {
        Parsed::Print(text) => {
            print!("{text}");
            Ok(())
        }
        Parsed::Corpus { request, options } => corpus_add(&request, &options),
        Parsed::Run(Invocation {
            offline,
            timeout,
            command,
        }) => run(offline, timeout, command),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("voidview-cli: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod corpus_directory_tests {
    use super::corpus_directory;
    use std::path::Path;

    #[test]
    fn resolves_from_checkout_or_uses_explicit_directory() {
        let temp = tempfile::tempdir().unwrap();
        let checkout = temp.path().join("checkout");
        let nested = checkout.join("crates/corpus/src");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(checkout.join("Cargo.toml"), "").unwrap();
        std::fs::write(checkout.join("crates/corpus/Cargo.toml"), "").unwrap();
        let expected = checkout.join("crates/corpus/data");
        assert_eq!(corpus_directory(Some(&checkout), None).unwrap(), expected);
        assert_eq!(corpus_directory(Some(&nested), None).unwrap(), expected);
        assert!(
            corpus_directory(Some(temp.path()), None)
                .unwrap_err()
                .contains("--corpus DIR")
        );
        assert_eq!(
            corpus_directory(Some(temp.path()), Some(Path::new("custom"))).unwrap(),
            Path::new("custom")
        );
        assert_eq!(
            corpus_directory(None, Some(Path::new("custom"))).unwrap(),
            Path::new("custom")
        );
    }
}
