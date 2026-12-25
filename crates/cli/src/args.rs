//! Argument parsing on Clap's derive model; every error is a message for exit code 2.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use corpus::Interface;
use corpus::add::{Labels, Request as CorpusRequest};
use runtime::AccessMode;

use crate::help;

/// What the arguments ask for.
#[derive(Debug, Eq, PartialEq)]
pub enum Parsed {
    /// Generated help or the version: print it and exit 0.
    Print(String),
    /// A validated corpus import; it never starts the runtime.
    Corpus {
        request: Box<CorpusRequest>,
        options: CorpusOptions,
    },
    Run(Invocation),
}

#[derive(Debug, Eq, PartialEq)]
pub struct Invocation {
    /// Keep the network and the keyring out of it: item data reads its caches only and the market
    /// has no keyring and no way out.
    pub offline: bool,
    /// How long to wait for one intent's final outcome, overriding the command's own bound.
    pub timeout: Option<Duration>,
    pub command: RuntimeCommand,
}

/// Corpus paths are resolved at dispatch, keeping argument parsing independent of the filesystem.
#[derive(Debug, Eq, PartialEq)]
pub struct CorpusOptions {
    pub corpus_dir: Option<PathBuf>,
    pub plans_dir: Option<PathBuf>,
    pub dry_run: bool,
}

#[derive(Parser)]
#[command(name = "voidview-cli", args_override_self = true, after_long_help = help::GENERAL_DETAILS)]
struct Cli {
    /// Read caches only.
    #[arg(long, global = true)]
    offline: bool,
    /// Bound the wait for a command, in seconds.
    #[arg(long, global = true, value_parser = clap::value_parser!(u64).range(1..).map(Duration::from_secs))]
    timeout: Option<Duration>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    #[command(flatten)]
    Runtime(RuntimeCommand),
    /// Manage OCR corpus data.
    #[command(after_long_help = help::CORPUS)]
    Corpus {
        #[command(subcommand)]
        command: CorpusCommand,
    },
}

#[derive(Debug, Eq, PartialEq, Subcommand)]
pub enum RuntimeCommand {
    /// Control the running Voidview desktop or explicitly configure autostart.
    #[cfg(target_os = "linux")]
    Desktop {
        #[command(subcommand)]
        command: DesktopCommand,
    },
    /// Print the paths Voidview uses.
    Paths,
    /// Print setup, health, collection and market status.
    #[command(after_long_help = help::STATUS_DETAILS)]
    Status {
        /// Seconds to wait for the startup work to settle.
        #[arg(long, default_value = "20", value_parser = clap::value_parser!(u64).map(Duration::from_secs))]
        wait: Duration,
    },
    /// Print slice changes as they arrive.
    #[command(after_long_help = help::WATCH_DETAILS)]
    Watch {
        /// Seconds to observe.
        #[arg(long, default_value_t = 30)]
        seconds: u64,
    },
    /// Set the access mode.
    #[command(after_long_help = help::MODE)]
    Mode {
        #[arg(value_parser = access_mode())]
        mode: AccessMode,
    },
    /// Refresh inventory, item data or prices.
    #[command(after_long_help = help::REFRESH_DETAILS)]
    Refresh {
        #[command(subcommand)]
        target: RefreshTarget,
    },
    /// Load the deterministic fake session.
    #[command(after_long_help = help::FAKE)]
    Fake,
    /// Print world timers.
    #[command(after_long_help = help::TIMERS)]
    Timers,
    /// Show the overlay.
    #[command(after_long_help = help::OVERLAY)]
    Overlay,
    /// Market account operations.
    #[command(after_long_help = help::MARKET)]
    Market {
        #[command(subcommand)]
        command: MarketCommand,
    },
    /// Print owned rivens.
    #[command(after_long_help = help::RIVENS)]
    Rivens,
    /// Merge trade, relic and balance history from another PC's database.
    #[command(after_long_help = help::MERGE_HISTORY)]
    MergeHistory {
        /// Database file copied from the other PC (close Voidview there first).
        #[arg(long)]
        from: PathBuf,
        /// Target database (default: this profile's database).
        #[arg(long)]
        database: Option<PathBuf>,
        /// Print what would be merged without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Run a live check.
    #[cfg(feature = "live-checks")]
    Check {
        #[command(subcommand)]
        check: Check,
    },
}

#[cfg(target_os = "linux")]
#[derive(Debug, Eq, PartialEq, Subcommand)]
pub enum DesktopCommand {
    /// Send an action to the running window in this profile and session.
    Action { action: DesktopAction },
    /// Enable or disable autostart for the graphical user session.
    Autostart { mode: AutostartMode },
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, Eq, PartialEq, clap::ValueEnum)]
pub enum DesktopAction {
    /// Show the window.
    Show,
    /// Quit the window.
    Quit,
    /// Send a test notification.
    Notify,
    /// Bind shortcuts once in this session; the portal reports its assigned trigger.
    Shortcuts,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, Eq, PartialEq, clap::ValueEnum)]
pub enum AutostartMode {
    Enable,
    Disable,
}

#[derive(Debug, Eq, PartialEq, Subcommand)]
pub enum RefreshTarget {
    Inventory,
    ItemData,
    Prices {
        /// Rows to ask about: one request each, three per second.
        #[arg(long, default_value_t = 25)]
        max: usize,
    },
}

#[derive(Debug, Eq, PartialEq, Subcommand)]
pub enum MarketCommand {
    Status,
    Orders,
    /// Password is read from stdin.
    SignIn {
        email: String,
    },
    SignOut,
}

/// Developer commands on the OCR corpus. They never start the runtime or touch the user's
/// directories.
#[derive(Subcommand)]
enum CorpusCommand {
    /// Import one own capture into `own-reward` or `own-kiosk`.
    #[command(after_long_help = help::CORPUS)]
    Add(Box<CorpusAddArgs>),
}

#[derive(Args)]
struct CorpusAddArgs {
    png: PathBuf,
    #[arg(long, value_parser = ["reward", "kiosk"])]
    kind: String,
    #[arg(long)]
    id: Option<String>,
    #[arg(long)]
    card: Vec<String>,
    #[arg(long, value_parser = parse_tile)]
    tile: Vec<(usize, usize, String)>,
    #[arg(long, value_parser = parse_basket)]
    basket: Vec<(String, u32)>,
    #[arg(long)]
    theme: String,
    #[arg(long, value_parser = ["full", "legacy", "custom"])]
    interface: Option<String>,
    #[arg(long)]
    scale: Option<u32>,
    #[arg(long)]
    notes: Option<String>,
    #[arg(long, allow_hyphen_values = true)]
    scroll_dy: Option<i32>,
    #[arg(long)]
    corpus: Option<PathBuf>,
    #[arg(long)]
    plans: Option<PathBuf>,
    #[arg(long)]
    hdr: bool,
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    no_blank: bool,
    #[arg(long)]
    panels_only: bool,
}

#[cfg(feature = "live-checks")]
fn nonempty_path() -> impl TypedValueParser<Value = PathBuf> {
    clap::builder::PathBufValueParser::new().try_map(|path: PathBuf| {
        if path.as_os_str().is_empty() {
            Err("path must not be empty")
        } else {
            Ok(path)
        }
    })
}

#[cfg(feature = "live-checks")]
#[derive(Args, Debug, Eq, PartialEq)]
pub struct ResultArgs {
    #[arg(long, allow_hyphen_values = true, value_parser = nonempty_path())]
    pub result: Option<PathBuf>,
}

#[cfg(all(feature = "live-checks", target_os = "linux"))]
#[derive(Args, Debug, Eq, PartialEq)]
pub struct PlacementArgs {
    /// Tag stored with the result and default filename.
    #[arg(long)]
    pub label: Option<String>,
    /// Result file, defaulting to the live-checks directory.
    #[arg(long, value_parser = nonempty_path())]
    pub result: Option<PathBuf>,
    /// Run once without prompting to move the game to another monitor.
    #[arg(long)]
    pub no_prompt: bool,
    /// Match this application ID instead of the default Warframe IDs.
    #[arg(long)]
    pub app_id: Option<String>,
    /// Match this exact window title instead of Warframe.
    #[arg(long)]
    pub title: Option<String>,
    /// Wait after the overlay frame is ready before capturing the output.
    #[arg(long, default_value_t = 150)]
    pub settle_ms: u64,
    /// Search radius around each expected marker, in physical pixels.
    #[arg(long, default_value_t = 32, value_parser = clap::value_parser!(i32).range(1..))]
    pub radius: i32,
    /// Per-frame capture timeout, in milliseconds.
    #[arg(long, default_value_t = 2000)]
    pub timeout_ms: u64,
    /// First capture timeout, including permission consent, in milliseconds.
    #[arg(long, default_value_t = 10000)]
    pub first_frame_timeout_ms: u64,
}

#[cfg(feature = "live-checks")]
#[derive(Debug, Eq, PartialEq, Subcommand)]
pub enum Check {
    /// Measure overlay placement and monitor following on Hyprland.
    #[cfg(target_os = "linux")]
    #[command(after_long_help = crate::placement_check::HELP)]
    Placement(PlacementArgs),
    #[command(after_long_help = help::INVENTORY_SYNC)]
    InventorySync(ResultArgs),
    #[command(after_long_help = help::MARKET_ORDERS)]
    MarketOrders {
        #[arg(long)]
        item: Option<String>,
        /// Check a buy order instead: one hidden 1 platinum buy order for --item, then remove it.
        #[arg(long)]
        buy: bool,
        #[command(flatten)]
        output: ResultArgs,
    },
    #[command(after_long_help = help::MARKET_SIGNIN)]
    MarketSignin(ResultArgs),
    /// Whether every owned kitgun and zaw riven resolves to a weapon in DE's export.
    #[command(after_long_help = help::RIVEN_COMPAT)]
    RivenCompat(ResultArgs),
    #[command(after_long_help = crate::wayland::HELP)]
    Wayland(ResultArgs),
    #[command(after_long_help = crate::gamescope::HELP)]
    Gamescope(ResultArgs),
    #[command(after_long_help = crate::overlay_wire::help())]
    OverlayWire(ResultArgs),
    #[command(after_long_help = crate::relic_picker_check::HELP)]
    RelicPicker(ResultArgs),
    #[command(after_long_help = crate::dataset_check::HELP)]
    DatasetFreshness(ResultArgs),
    #[command(after_long_help = crate::dataset_check::PROGRESS_HELP)]
    CollectionProgress(ResultArgs),
    #[command(after_long_help = crate::dataset_check::FOUNDRY_HELP)]
    Foundry(ResultArgs),
    #[command(after_long_help = crate::dataset_check::RELIC_BROWSER_HELP)]
    RelicBrowser(ResultArgs),
    #[command(after_long_help = crate::dataset_check::ARBITRATIONS_HELP)]
    Arbitrations(ResultArgs),
    #[command(after_long_help = crate::dataset_check::POLISH_HELP)]
    DesktopPolish(ResultArgs),
    #[command(after_long_help = crate::dataset_check::RIVEN_OVERLAY_HELP)]
    RivenOverlay(ResultArgs),
    #[command(after_long_help = crate::dataset_check::KDE_CAPTURE_HELP)]
    KdeCapture(ResultArgs),
    #[command(after_long_help = crate::dataset_check::WAYLAND_COMPOSITORS_HELP)]
    WaylandCompositors(ResultArgs),
}

/// How a check treats one of the global `--offline` and `--timeout` options.
#[cfg(feature = "live-checks")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Global {
    /// The check reads the option itself and its help lists it.
    Shown,
    /// The check accepts the option but its help leaves it out.
    HiddenAccepted,
    /// The check would ignore the option, so it refuses it and its help leaves it out.
    HiddenRefused,
}

/// Every check's `(name, --offline, --timeout)`; one table drives both the help and the refusals,
/// so the two cannot disagree.
#[cfg(feature = "live-checks")]
const CHECK_GLOBALS: &[(&str, Global, Global)] = &{
    use Global::{HiddenAccepted as Hidden, HiddenRefused as Refused, Shown};
    [
        #[cfg(target_os = "linux")]
        ("placement", Refused, Refused),
        ("inventory-sync", Shown, Shown),
        ("market-orders", Hidden, Shown),
        ("market-signin", Hidden, Shown),
        ("riven-compat", Shown, Shown),
        ("wayland", Refused, Refused),
        ("gamescope", Refused, Shown),
        ("overlay-wire", Hidden, Hidden),
        ("relic-picker", Refused, Refused),
        ("dataset-freshness", Refused, Refused),
        ("collection-progress", Refused, Refused),
        ("foundry", Refused, Refused),
        ("relic-browser", Refused, Refused),
        ("arbitrations", Refused, Refused),
        ("desktop-polish", Refused, Refused),
        ("riven-overlay", Refused, Refused),
        ("kde-capture", Refused, Refused),
        ("wayland-compositors", Refused, Refused),
    ]
};

/// The command tree. Checks show `--offline` and `--timeout` in their help only where the check
/// reads them itself; the others get a hidden copy of the global option, so they still refuse it
/// with a message of their own where they would ignore it.
fn cli_command() -> clap::Command {
    let root = Cli::command().version(build_info::BUILD_ID);
    #[cfg(feature = "live-checks")]
    let root = {
        let hidden = |id: &str| {
            let arg = root.get_arguments().find(|arg| arg.get_id() == id);
            arg.expect("declared global").clone().hide(true)
        };
        let (offline, timeout) = (hidden("offline"), hidden("timeout"));
        root.mut_subcommand("check", |check| {
            CHECK_GLOBALS.iter().copied().fold(
                check,
                |check, (name, show_offline, show_timeout)| {
                    check.mut_subcommand(name, |leaf| {
                        let leaf = if show_offline == Global::Shown {
                            leaf
                        } else {
                            leaf.arg(offline.clone())
                        };
                        if show_timeout == Global::Shown {
                            leaf
                        } else {
                            leaf.arg(timeout.clone())
                        }
                    })
                },
            )
        })
    };
    root
}

fn access_mode() -> impl TypedValueParser<Value = AccessMode> {
    PossibleValuesParser::new(["companion", "overlay", "full"]).map(|mode| match mode.as_str() {
        "companion" => AccessMode::Companion,
        "overlay" => AccessMode::Overlay,
        _ => AccessMode::Full,
    })
}

/// Parse arguments after the executable name.
pub fn parse<T>(args: impl IntoIterator<Item = T>) -> Result<Parsed, String>
where
    T: Into<OsString>,
{
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    let controls = args
        .iter()
        .any(|arg| arg.to_string_lossy().chars().any(char::is_control));
    parse_args(args).map_err(|error| {
        if controls {
            "invalid arguments (control characters omitted)".into()
        } else {
            error
        }
    })
}

fn parse_args(args: Vec<OsString>) -> Result<Parsed, String> {
    let argv = std::iter::once(OsString::from("voidview-cli")).chain(args);
    let parsed = cli_command()
        .try_get_matches_from(argv)
        .and_then(|mut matches| {
            let check = matches
                .subcommand_matches("check")
                .and_then(|check| check.subcommand_name().map(str::to_owned));
            Cli::from_arg_matches_mut(&mut matches).map(|cli| (cli, check))
        });
    let (cli, check_name) = match parsed {
        Ok(parsed) => parsed,
        Err(error) if error.use_stderr() => return Err(error.to_string()),
        Err(help) => return Ok(Parsed::Print(help.to_string())),
    };
    #[cfg(not(feature = "live-checks"))]
    let _ = check_name;
    let command = match cli.command {
        None => {
            let version = format!("voidview-cli {}\n", build_info::BUILD_ID);
            return Ok(Parsed::Print(version));
        }
        Some(Command::Corpus {
            command: CorpusCommand::Add(args),
        }) => {
            let (request, options) = args.build()?;
            return Ok(Parsed::Corpus {
                request: Box::new(request),
                options,
            });
        }
        Some(Command::Runtime(command)) => command,
    };
    #[cfg(feature = "live-checks")]
    if let Some(name) = check_name {
        let (_, offline, timeout) = *CHECK_GLOBALS
            .iter()
            .find(|(known, ..)| *known == name)
            .expect("every check has a CHECK_GLOBALS row");
        if cli.offline && offline == Global::HiddenRefused {
            return Err("this check cannot run with --offline".into());
        }
        if cli.timeout.is_some() && timeout == Global::HiddenRefused {
            return Err("this check does not take --timeout".into());
        }
    }
    Ok(Parsed::Run(Invocation {
        offline: cli.offline,
        timeout: cli.timeout,
        command,
    }))
}

impl CorpusAddArgs {
    fn build(self) -> Result<(CorpusRequest, CorpusOptions), String> {
        let labels = if self.kind == "reward" {
            if !self.tile.is_empty() || !self.basket.is_empty() || self.scroll_dy.is_some() {
                return Err("kiosk labels require --kind kiosk".into());
            }
            if self.panels_only {
                return Err("--panels-only belongs to --kind kiosk".into());
            }
            if self.card.is_empty() {
                return Err(
                    "a reward frame needs its cards: --card NAME once per card, left to right"
                        .into(),
                );
            }
            Labels::Reward {
                cards: self
                    .card
                    .iter()
                    .map(|card| card.trim().to_owned())
                    .collect(),
            }
        } else {
            if !self.card.is_empty() || self.no_blank {
                return Err("reward labels require --kind reward".into());
            }
            if self.tile.is_empty() && self.basket.is_empty() {
                return Err(
                    "a kiosk frame needs labels: --tile COL,ROW=NAME and/or --basket NAME".into(),
                );
            }
            Labels::Kiosk {
                tiles: self.tile,
                basket: self.basket,
                scroll_dy: self.scroll_dy.unwrap_or(0),
            }
        };
        let request = CorpusRequest {
            png: self.png,
            id: self.id,
            labels,
            theme: self.theme,
            interface: corpus_interface(self.interface.as_deref(), self.scale)?,
            hdr: self.hdr,
            notes: self.notes.unwrap_or_default(),
            blank_outside_titles: !self.no_blank,
            blank_outside_panels: self.panels_only,
        };
        let options = CorpusOptions {
            corpus_dir: self.corpus,
            plans_dir: self.plans,
            dry_run: self.dry_run,
        };
        Ok((request, options))
    }
}

/// `--interface full|legacy|custom` (default full) and, for custom, `--scale PERCENT` (50 to 99).
fn corpus_interface(mode: Option<&str>, scale: Option<u32>) -> Result<Interface, String> {
    match (mode.unwrap_or("full"), scale) {
        ("full", None) => Ok(Interface::Full),
        ("legacy", None) => Ok(Interface::Legacy),
        ("custom", Some(percent)) => match Interface::custom(percent as f32 / 100.0) {
            Some(Interface::Custom(permille)) => Ok(Interface::Custom(permille)),
            _ => Err("--scale for --interface custom is the slider's 50 to 99 percent".to_owned()),
        },
        ("custom", None) => Err("--interface custom needs --scale PERCENT (50 to 99)".to_owned()),
        _ => Err("--scale belongs to --interface custom (full is 100, legacy is fixed)".to_owned()),
    }
}

/// `COL,ROW=NAME`.
fn parse_tile(text: &str) -> Result<(usize, usize, String), String> {
    let usage = || {
        format!("--tile {text:?} must look like COL,ROW=NAME (for example 2,1=Cedo Prime Receiver)")
    };
    let (position, name) = text.split_once('=').ok_or_else(usage)?;
    let (col, row) = position.split_once(',').ok_or_else(usage)?;
    let col = col.trim().parse().map_err(|_| usage())?;
    let row = row.trim().parse().map_err(|_| usage())?;
    Ok((col, row, name.trim().to_owned()))
}

/// `NAME`, or `N X NAME` as the basket prints a stack.
fn parse_basket(text: &str) -> Result<(String, u32), String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if let [count, x, name @ ..] = words.as_slice()
        && !name.is_empty()
        && x.eq_ignore_ascii_case("x")
        && let Ok(quantity) = count.parse::<u32>()
    {
        if quantity == 0 {
            return Err(format!("--basket {text:?}: quantity 0"));
        }
        return Ok((name.join(" "), quantity));
    }
    if words.is_empty() {
        return Err("--basket needs a name".to_owned());
    }
    Ok((words.join(" "), 1))
}
#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Parsed, String> {
        parse(args.iter().map(|arg| (*arg).to_owned()))
    }

    fn invocation(args: &[&str]) -> Invocation {
        match parsed(args) {
            Ok(Parsed::Run(invocation)) => invocation,
            other => panic!("{args:?}: not a runtime command: {other:?}"),
        }
    }

    fn command(args: &[&str]) -> RuntimeCommand {
        invocation(args).command
    }

    fn error(args: &[&str]) -> String {
        parsed(args).expect_err(&format!("{args:?} must be refused"))
    }

    #[cfg(all(feature = "live-checks", target_os = "linux"))]
    #[test]
    fn placement_check_preserves_options() {
        let check = command(&[
            "check",
            "placement",
            "--label",
            "scale-1.6",
            "--result",
            "/tmp/out.json",
            "--no-prompt",
            "--app-id",
            "example",
            "--title",
            "Game",
            "--settle-ms",
            "200",
            "--radius",
            "48",
            "--timeout-ms",
            "3000",
            "--first-frame-timeout-ms",
            "15000",
        ]);
        assert_eq!(
            check,
            RuntimeCommand::Check {
                check: Check::Placement(PlacementArgs {
                    label: Some("scale-1.6".into()),
                    result: Some("/tmp/out.json".into()),
                    no_prompt: true,
                    app_id: Some("example".into()),
                    title: Some("Game".into()),
                    settle_ms: 200,
                    radius: 48,
                    timeout_ms: 3000,
                    first_frame_timeout_ms: 15000,
                })
            }
        );
        assert!(error(&["check", "placement", "--radius", "0"]).contains("invalid value"));
    }

    #[test]
    fn modes_are_the_three_access_modes_and_nothing_else() {
        for (name, mode) in [
            ("companion", AccessMode::Companion),
            ("overlay", AccessMode::Overlay),
            ("full", AccessMode::Full),
        ] {
            assert_eq!(command(&["mode", name]), RuntimeCommand::Mode { mode });
        }
        assert!(error(&["mode", "root"]).contains("invalid value"));
        assert!(error(&["mode"]).contains("Usage"));
        error(&["mode", "full", "now"]);
    }

    #[cfg(unix)]
    #[test]
    fn os_paths_are_preserved_and_non_utf8_text_is_rejected() {
        use std::os::unix::ffi::OsStringExt;
        let path = OsString::from_vec(vec![b'/', b't', b'm', b'p', b'/', 0xff]);
        let args = ["corpus", "add"]
            .map(OsString::from)
            .into_iter()
            .chain([path.clone()])
            .chain(["--kind", "reward", "--theme", "teal", "--card", "A"].map(OsString::from));
        let Ok(Parsed::Corpus { request, .. }) = parse(args) else {
            panic!("corpus add");
        };
        assert_eq!(request.png.as_os_str(), path);
        assert!(parse(vec![OsString::from("mode"), OsString::from_vec(vec![0xff])]).is_err());
    }

    #[test]
    fn control_characters_are_not_echoed() {
        assert_eq!(
            error(&["bogus\u{1b}[31m"]),
            "invalid arguments (control characters omitted)"
        );
    }

    #[cfg(feature = "live-checks")]
    #[test]
    fn every_check_help_and_refusals_agree() {
        let command = cli_command();
        let checks = command.find_subcommand("check").expect("check command");
        let names: Vec<&str> = checks
            .get_subcommands()
            .map(clap::Command::get_name)
            .collect();
        let mut table: Vec<&str> = CHECK_GLOBALS.iter().map(|row| row.0).collect();
        table.sort_unstable();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(
            sorted, table,
            "every check needs exactly one CHECK_GLOBALS row"
        );
        for &(name, offline, timeout) in CHECK_GLOBALS {
            let Ok(Parsed::Print(help)) = parsed(&["check", name, "--help"]) else {
                panic!("{name} --help");
            };
            for (flag, state, extra) in [
                ("--offline", offline, None),
                ("--timeout", timeout, Some("5")),
            ] {
                assert_eq!(
                    help.split_whitespace().any(|word| word == flag),
                    state == Global::Shown,
                    "{name} help and {flag}"
                );
                let mut args = vec!["check", name, flag];
                args.extend(extra);
                assert_eq!(
                    parsed(&args).is_ok(),
                    state != Global::HiddenRefused,
                    "{name} {flag} acceptance"
                );
            }
        }
    }
}
