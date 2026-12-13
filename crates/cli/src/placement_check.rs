//! Hyprland placement live check.

use std::time::Duration;

use platform::paths::Paths;

use crate::args::PlacementArgs;
use placement::check::{self, Options, Outcome};

pub const HELP: &str = r#"Captures the game and output, measures overlay markers against their expected positions,
and prompts you to move Warframe to another monitor. Run on Hyprland with a native
Wayland Warframe window (PROTON_ENABLE_WAYLAND=1), with the terminal on the other monitor.

Run at scale 1.0, then repeat at the desired fractional scale. For a Hyprland Lua
configuration, change monitors with `hyprctl eval` and restore with `hyprctl reload`.
Adapt output names and positions to `hyprctl monitors`. For example:
  hyprctl eval "hl.monitor({ output = 'DP-1', mode = '2560x1440@164.958', position = '0x0', scale = '1.6' })"
  voidview-cli check placement --label scale-1.6

Each run prints its result path. Share both JSON files for the live check. Passing
multi-monitor runs have outcome "ok", max_offset_px <= 1.0, and
followed_across_monitors true. Missing or rejected markers make the result inconclusive."#;

pub fn run(paths: &Paths, args: PlacementArgs) -> Result<(), String> {
    let mut options = Options {
        label: args.label,
        prompt: !args.no_prompt,
        settle: Duration::from_millis(args.settle_ms),
        radius: args.radius,
        timeout: Duration::from_millis(args.timeout_ms),
        first_frame_timeout: Duration::from_millis(args.first_frame_timeout_ms),
        ..Options::default()
    };
    options.criteria.app_id = args.app_id;
    options.criteria.title = args.title;
    let report = check::run_live(&options);
    check::print_summary(&report);
    let path = args.result.unwrap_or_else(|| {
        check::default_result_path(paths, options.label.as_deref(), report.unix_time)
    });
    check::write_report_atomic(&report, &path)?;
    println!("result: {}", path.display());
    if report.outcome == Outcome::Failed {
        Err(report
            .error
            .unwrap_or_else(|| "placement check failed".into()))
    } else {
        Ok(())
    }
}
