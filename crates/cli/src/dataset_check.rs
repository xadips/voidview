//! Launch desktop checks with dedicated scrubbed results.
use crate::args::{Check, ResultArgs};
use platform::paths::Paths;
use std::path::PathBuf;

pub const HELP: &str = "On native Hyprland, close other Voidview instances. Build with cargo build --release --locked -p cli -p ui --features ui/live-checks. Run ./target/release/voidview-cli check dataset-freshness from the repository root. In Diagnostics check all six sources and timestamps, then use Refresh Data in Relics and Rivens and inspect the resulting states. Wait for the next Timers worldstate polling cycle. Check retained data if a source fails, otherwise mark that check UNVERIFIED. Return to LIVE CHECK, record results and close the app. Share target/live-checks/dataset-freshness-<unix>.json.";

pub const PROGRESS_HELP: &str = "On native Hyprland, build with cargo build --release --locked -p cli -p ui --features ui/live-checks. Start Warframe in the Orbiter, then run ./target/release/voidview-cli check collection-progress. Confirm Full access, refresh inventory and item data, and open Collection → Progress. Compare Ownership and Mastery totals and unknown coverage with the checklist for several categories. Change category, search and page in Collection and verify the progress totals stay unchanged. Downgrade to Companion and check that live evidence is withdrawn. Mark collection_progress and collection_progress_evidence in Live Check, using UNVERIFIED when evidence is unavailable. Leave notes blank, close the window, and share target/live-checks/collection-progress-<unix>.json.";

pub const FOUNDRY_HELP: &str = "On native Hyprland, start Warframe in the Orbiter and run ./target/release/voidview-cli check foundry. Use Full access and refresh item data and inventory. Open Foundry, search and switch categories. Compare the direct requirements and held and missing quantities of a Warframe and weapon with the game; open each tree and expand components and prerequisite weapons. Check pending builds and unknown evidence. In Companion verify live holdings are withdrawn. At 900x560 and scale 1.6 check Foundry and Collection navigation, category tabs, independent ownership and mastery filters and card layout by mouse and keyboard. Mark foundry_cards, foundry_tree and foundry_layout, using UNVERIFIED for unavailable evidence. Leave notes blank and share the result file.";
pub const RELIC_BROWSER_HELP: &str = "On native Hyprland start Warframe in the Orbiter, then run ./target/release/voidview-cli check relic-browser. Open Relics → Browse, search for a relic and for a reward, and compare artwork and every reward with the game. In Full refresh inventory and compare owned counts, then switch to Companion and confirm live counts are withdrawn. Open Planner and return to Browse, and check the controls and cards at minimum and wide window sizes. Mark relic_browser_catalog, relic_browser_ownership and relic_browser_layout in Live Check, use UNVERIFIED for unavailable evidence, leave notes blank, close the app and share target/live-checks/relic-browser-<unix>.json.";

pub const ARBITRATIONS_HELP: &str = "On native Hyprland, build the release CLI and UI, start Warframe in the Orbiter, and run ./target/release/voidview-cli check arbitrations. Open Timers → Arbitrations and compare the current rotation with Orbiter Navigation. Check the countdown through the hour boundary or against the next UTC hour. Check upcoming and past scheduled order, paging and tier filters including Unrated. Mark arbitrations_current and arbitrations_schedule in Live Check. Mark unavailable evidence UNVERIFIED, leave notes blank, close the app and share target/live-checks/arbitrations-<unix>.json.";

pub const ACCOUNT_PROFILES_HELP: &str = "Build with live-checks enabled and run voidview-cli check account-profiles. With Full access, read inventory on account A, then B, then A again and confirm each history follows its account. Sign out, restart and inspect saved profiles offline; verify they are read-only and can be exported. Open a file dialog and switch accounts before completing it; confirm the selection cannot affect the new profile. Check the controls at 900x560 with the keyboard. Mark unavailable evidence UNVERIFIED, leave notes blank and share only the scrubbed result JSON; do not record account identifiers or names.";

pub const HISTORY_PICKER_HELP: &str = "On Windows, Linux Wayland, or Linux X11, build the release CLI and UI with live-checks enabled. Run voidview-cli check history-picker. With Full access select a saved profile, or read inventory on a live verified account, then open Data and exercise the open and save dialogs, checking parent focus and cancellation. Export CSV and JSON to new files. Select an existing file and confirm it remains unchanged. With a live verified account, open only your own JSON export, inspect the preview and cancel. Then re-import that export and inspect the merge result. Mark import steps UNVERIFIED if no live verified account is available. Mark unavailable evidence UNVERIFIED, leave notes blank and share only the result JSON.";

pub const POLISH_HELP: &str = "On native Hyprland run ./target/release/voidview-cli check desktop-polish. Check Timers and Diagnostics at wide and minimum sizes, minimize and expand groups, and use keyboard navigation. In Settings check grouped controls, the draggable scrollbar, and Auto, Spacious and Compact density across views and after restart. In Arbitrations select S and A together and Unrated. Check public Riven data in Companion. In Settings toggle each overlay feature separately and confirm the selections survive relaunch. Mark unavailable evidence UNVERIFIED and leave notes blank.";

pub const RIVEN_OVERLAY_HELP: &str = "On native Hyprland, with Warframe running, select Overlay or Full access, enable the Riven overlay, and set the game interface to Full. Open a Riven in the cycle screen, select Scan Screen, and compare the displayed roll and available grades. If possible, cycle the Riven and compare both rolls before confirming. Check that leaving the screen and downgrading access clear the overlay. Record each result in LIVE CHECK, mark unavailable evidence UNVERIFIED, and leave notes blank.";

pub const KDE_CAPTURE_HELP: &str = "On Plasma 6 Wayland, start native-Wayland Warframe in borderless fullscreen on one output, with Interface set to Full. Close other Voidview instances. In Settings, enable Overlay or Full and press Select Warframe Window. Select Warframe in KDE's window picker. Open a Riven cycle screen or Ducat kiosk, use Scan Screen, return focus to Warframe and compare the result. Re-enter a Ducat kiosk and check the automatic price overlay without pressing Scan Screen. Change focus and confirm the overlay disappears. Stop sharing or close Warframe, check Settings and Diagnostics, then start Warframe again and reconnect from Settings. Check that gameplay and startup never show a picker. Record the results in LIVE CHECK and close Voidview. Share target/live-checks/kde-capture-<unix>.json.";

pub const WAYLAND_COMPOSITORS_HELP: &str = "On Sway 1.12+, niri 26.04+ or GNOME Wayland, start native-Wayland Warframe with Interface set to Full and enable the desired features in Overlay or Full mode. On niri and GNOME select the Warframe window from Settings. On Sway use a fullscreen or borderless game window on one display. Open a Riven cycle, Ducat kiosk or relic reward screen, press Scan Screen and return focus to Warframe. On Sway check the automatic kiosk overlay and switch focus away. On niri check the overlay if a focused, borderless floating game window fills one display and Settings verifies placement. For other niri layouts and GNOME, confirm the placement status after a manual scan. Close the game or revoke sharing. Restart Warframe and reconnect from Settings on niri or GNOME. On Sway scan again after restarting. Mark unavailable evidence UNVERIFIED, leave notes blank and share the result JSON.";

pub fn run(paths: &Paths, check: Check) -> Result<(), String> {
    let (name, ResultArgs { result }) = match check {
        Check::DatasetFreshness(args) => ("dataset-freshness", args),
        Check::CollectionProgress(args) => ("collection-progress", args),
        Check::Foundry(args) => ("foundry", args),
        Check::RelicBrowser(args) => ("relic-browser", args),
        Check::Arbitrations(args) => ("arbitrations", args),
        Check::DesktopPolish(args) => ("desktop-polish", args),
        Check::HistoryPicker(args) => ("history-picker", args),
        Check::AccountProfiles(args) => ("account-profiles", args),
        Check::RivenOverlay(args) => ("riven-overlay", args),
        Check::KdeCapture(args) => ("kde-capture", args),
        Check::WaylandCompositors(args) => ("wayland-compositors", args),
        _ => unreachable!("only desktop checks are routed here"),
    };
    run_named(paths, result, name)
}

fn run_named(paths: &Paths, result: Option<PathBuf>, name: &str) -> Result<(), String> {
    let executable = std::env::current_exe()
        .map(|cli| crate::commands::sibling_app(&cli))
        .map_err(|error| format!("cannot locate CLI: {error}"))?;
    let result = result.unwrap_or_else(|| {
        crate::check::default_result_path(paths, name, platform::unix_now().unwrap_or(0))
    });
    let status = std::process::Command::new(executable)
        .arg("--live-check")
        .arg(name)
        .arg("--result")
        .arg(&result)
        .status()
        .map_err(|error| format!("cannot start Voidview: {error}"))?;
    if !status.success() {
        return Err(format!("the {name} check did not finish successfully"));
    }
    if !result.is_file() {
        return Err(format!("the {name} check did not produce a result"));
    }
    println!("{name}: wrote {}", result.display());
    Ok(())
}
