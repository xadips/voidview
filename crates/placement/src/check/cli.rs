//! CLI argument parsing, help text, result path naming, and interactive prompter for `placement-check`.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::Duration;

use capture::matching::Criteria;
use clap::{Parser, error::ErrorKind};

use super::CHECK;

pub const HELP: &str = r#"placement-check: Voidview live check for Hyprland placement and monitor following.

It finds the native-Wayland Warframe window, captures one window frame, maps a layer-shell
overlay on the game's output drawing thin markers at kiosk chip anchor positions and window
corners from FrameGeometry, captures the output (which includes the overlay), and measures each
marker's offset from its expected physical pixel position. Then it prompts you to move Warframe
to the other monitor and repeats to prove placement follows across monitors.

USAGE:
  cargo run --release -p placement --bin placement-check -- [OPTIONS]

OPTIONS:
  --label TEXT              tag stored with the run and default filename, e.g. scale-1.0
  --result PATH             result file (default target/live-checks/placement-<label>-<unix>.json
                            from the repository root, otherwise the Voidview state directory's live-checks/)
  --no-prompt               do not prompt to move monitors (runs single-monitor scripted check)
  --app-id ID               match this app id instead of warframe.x64.exe / steam_app_230410
  --title TEXT              match this exact title instead of "Warframe"
  --settle-ms MS            wait after FrameReady before output capture (default 150)
  --radius PX               search radius in physical pixels around expected marker (default 32)
  --timeout-ms MS           per-frame capture timeout (default 2000)
  --first-frame-timeout-ms MS
                            first capture timeout, e.g. for permission consent (default 10000)
  -h, --help                this text

LIVE CHECK (Hyprland 0.57, Warframe as a native Wayland window via PROTON_ENABLE_WAYLAND=1):
  Run in a terminal on the other monitor with Warframe open (Orbiter or Relay ducat kiosk).
  Hyprland here runs a Lua config (hyprland.lua): change monitors with `hyprctl eval`, not
  `hyprctl keyword`, and `hyprctl reload` restores them.
  1. Scale 1.0:
       cargo run --release -p placement --bin placement-check -- --label scale-1.0
     When prompted, move Warframe to the other monitor (e.g. Super+Shift+Right) and press Enter.
  2. Scale 1.6 (1.5 snaps to 1.6 on 2560x1440):
       hyprctl eval "hl.monitor({ output = 'DP-1', mode = '2560x1440@164.958', position = '0x0', scale = '1.6' })"
       hyprctl eval "hl.monitor({ output = 'DP-2', mode = '2560x1440@164.958', position = '1600x0', scale = '1.0' })"
     (adapt output names, modes, and positions to `hyprctl monitors`), then run:
       cargo run --release -p placement --bin placement-check -- --label scale-1.6
     When prompted, move Warframe to the other monitor and press Enter.
  3. Restore monitors:
       hyprctl reload
  Each run prints its result path. Paste both JSON files into the next session.
  Passing runs have outcome "ok", max_offset_px <= 1.0 on every run, and
  followed_across_monitors true.
"#;

fn sanitize_label(label: &str) -> String {
    let clean: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let no_dots = clean.replace("..", "-");
    let trimmed = no_dots.trim_matches(['.', '-']);
    if trimmed.is_empty() {
        "run".into()
    } else {
        trimmed.to_string()
    }
}

/// The runtime live-checks directory's `placement-<label>-<unix>.json` (or `placement-<unix>.json`).
pub fn default_result_path(
    paths: &platform::paths::Paths,
    label: Option<&str>,
    unix_time: u64,
) -> PathBuf {
    let filename = match label.filter(|s| !s.is_empty()) {
        Some(l) => format!("{CHECK}-{}-{unix_time}.json", sanitize_label(l)),
        None => format!("{CHECK}-{unix_time}.json"),
    };
    paths.live_checks_dir().join(filename)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub label: Option<String>,
    pub prompt: bool,
    pub criteria: Criteria,
    pub settle: Duration,
    pub radius: i32,
    pub timeout: Duration,
    pub first_frame_timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            label: None,
            prompt: true,
            criteria: Criteria::default(),
            settle: Duration::from_millis(150),
            radius: 32,
            timeout: Duration::from_millis(2000),
            first_frame_timeout: Duration::from_secs(10),
        }
    }
}

#[derive(Debug)]
pub enum Command {
    Help,
    Run {
        options: Options,
        result: Option<PathBuf>,
    },
}

fn nonempty_path() -> impl clap::builder::TypedValueParser<Value = std::path::PathBuf> {
    use clap::builder::TypedValueParser;
    clap::builder::PathBufValueParser::new().try_map(|path: std::path::PathBuf| {
        if path.as_os_str().is_empty() {
            Err("path must not be empty")
        } else {
            Ok(path)
        }
    })
}

#[derive(Parser)]
#[command(args_override_self = true, name = "placement-check", after_long_help = HELP)]
struct Args {
    #[arg(long)]
    label: Option<String>,
    #[arg(long, value_parser = nonempty_path())]
    result: Option<PathBuf>,
    #[arg(long)]
    no_prompt: bool,
    #[arg(long)]
    app_id: Option<String>,
    #[arg(long)]
    title: Option<String>,
    #[arg(long)]
    settle_ms: Option<u64>,
    #[arg(long, value_parser = clap::value_parser!(i32).range(1..))]
    radius: Option<i32>,
    #[arg(long)]
    timeout_ms: Option<u64>,
    #[arg(long)]
    first_frame_timeout_ms: Option<u64>,
}

pub fn parse_args(args: &[String]) -> Result<Command, String> {
    parse_os(args.iter().map(std::ffi::OsString::from))
}

pub(super) fn parse_os(
    args: impl IntoIterator<Item = std::ffi::OsString>,
) -> Result<Command, String> {
    let args: Vec<_> = args.into_iter().collect();
    let controls = args
        .iter()
        .any(|arg| arg.to_string_lossy().chars().any(char::is_control));
    parse_inner(&args).map_err(|error| {
        if controls {
            "invalid arguments (control characters omitted)".into()
        } else {
            error
        }
    })
}

fn parse_inner(args: &[std::ffi::OsString]) -> Result<Command, String> {
    for index in 0..args.len() {
        if args[index] != "help" {
            continue;
        }
        let prefix = std::iter::once(std::ffi::OsString::from("placement-check"))
            .chain(args[..index].iter().cloned());
        if Args::try_parse_from(prefix).is_ok() {
            return Ok(Command::Help);
        }
    }
    let input =
        std::iter::once(std::ffi::OsString::from("placement-check")).chain(args.iter().cloned());
    let args = match Args::try_parse_from(input) {
        Ok(args) => args,
        Err(error) if error.kind() == ErrorKind::DisplayHelp => return Ok(Command::Help),
        Err(error) => return Err(error.to_string()),
    };
    let mut options = Options {
        label: args.label,
        prompt: !args.no_prompt,
        criteria: Criteria {
            app_id: args.app_id,
            title: args.title,
        },
        ..Options::default()
    };
    if let Some(ms) = args.settle_ms {
        options.settle = Duration::from_millis(ms);
    }
    if let Some(radius) = args.radius {
        options.radius = radius;
    }
    if let Some(ms) = args.timeout_ms {
        options.timeout = Duration::from_millis(ms);
    }
    if let Some(ms) = args.first_frame_timeout_ms {
        options.first_frame_timeout = Duration::from_millis(ms);
    }
    Ok(Command::Run {
        options,
        result: args.result,
    })
}

pub trait Prompter {
    fn say(&mut self, message: &str);
    /// Waits for user confirmation to continue; returns `false` if the user skipped.
    fn wait_continue(&mut self, message: &str) -> bool;
}

pub struct Terminal;

impl Prompter for Terminal {
    fn say(&mut self, message: &str) {
        println!("{message}");
    }

    fn wait_continue(&mut self, message: &str) -> bool {
        print!("{message} ");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).is_err() {
            return false;
        }
        !matches!(
            line.trim().to_ascii_lowercase().as_str(),
            "s" | "skip" | "q"
        )
    }
}

pub struct Silent;

impl Prompter for Silent {
    fn say(&mut self, _: &str) {}
    fn wait_continue(&mut self, _: &str) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn parses_cli_flags_and_defaults() {
        let Ok(Command::Run { options, result }) = parse_args(&[]) else {
            panic!("defaults");
        };
        assert!(options.prompt && result.is_none());
        let Ok(Command::Run { options, result }) = parse_args(&args(&[
            "--label",
            "scale-1.6",
            "--no-prompt",
            "--settle-ms",
            "200",
            "--radius",
            "48",
            "--result",
            "/tmp/out.json",
        ])) else {
            panic!("flags");
        };
        assert_eq!(options.label.as_deref(), Some("scale-1.6"));
        assert!(!options.prompt);
        assert_eq!(options.settle, Duration::from_millis(200));
        assert_eq!(options.radius, 48);
        assert_eq!(result, Some(PathBuf::from("/tmp/out.json")));
    }

    #[test]
    fn literal_help_is_not_confused_with_a_value() {
        assert!(matches!(parse_args(&args(&["help"])), Ok(Command::Help)));
        assert!(matches!(
            parse_args(&args(&["help", "--result", "out"])),
            Ok(Command::Help)
        ));
        assert!(
            matches!(parse_args(&args(&["--result", "out\u{1b}file"])), Ok(Command::Run { result: Some(path), .. }) if path == std::path::Path::new("out\u{1b}file"))
        );
        assert!(matches!(
            parse_args(&args(&["--result", "help"])),
            Ok(Command::Run { .. })
        ));
        assert!(matches!(
            parse_args(&args(&["--label", "help"])),
            Ok(Command::Run { .. })
        ));
        assert!(parse_args(&args(&["--nope", "help"])).is_err());
    }

    #[test]
    fn help_mentions_hyprctl_eval_and_scales() {
        assert!(matches!(parse_args(&args(&["--help"])), Ok(Command::Help)));
        assert!(HELP.contains("hyprctl eval"));
        assert!(!HELP.contains("hyprctl keyword \""));
        assert!(HELP.contains("scale 1.0") || HELP.contains("Scale 1.0"));
        assert!(HELP.contains("1.6"));
    }

    #[test]
    fn default_result_path_includes_label_and_sanitizes() {
        let paths = platform::paths::Paths::under("/runtime-home");
        let p = default_result_path(&paths, Some("scale-1.6"), 1_700_000_000);
        assert_eq!(
            p,
            paths
                .live_checks_dir()
                .join("placement-scale-1.6-1700000000.json")
        );
        let unsafe_p = default_result_path(&paths, Some("../bad/label"), 10);
        assert_eq!(
            unsafe_p,
            paths.live_checks_dir().join("placement-bad-label-10.json")
        );
    }
}
