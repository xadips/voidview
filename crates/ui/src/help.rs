//! `voidview --help`.

#[cfg(feature = "live-checks")]
pub const HELP: &str = "\
voidview: the Voidview main window.

USAGE
  voidview [--renderer femtovg-wgpu|software] [--fake] [--page <name>]
  voidview --live-check shell|nav-rail|collection|selling|market|rivens|riven-overlay|desktop|dataset-freshness|collection-progress|foundry|relic-browser|arbitrations|desktop-polish|overlay-scan|kde-capture|wayland-compositors [--fake] [--renderer ...] [--result <file>]

OPTIONS
  --renderer <name>   femtovg-wgpu or software. Without it: FemtoVG on wgpu, and the software
                      renderer when wgpu cannot start. An explicit choice is never replaced.
  --fake              Use the runtime's in-memory fake backends and fake session. Nothing is
                      read from disk, the network, the keyring or the game.
  --page <name>       Open on a page: collection, foundry, rewards, market (selling alias), rivens, relics, timers,
                      settings (setup remains accepted), diagnostics.
  --live-check <name> Add a LIVE CHECK page and write a result file when the window closes (no
                      personal data; notes are saved as typed except for dataset-freshness,
                      collection-progress, foundry, relic-browser, arbitrations, desktop-polish,
                      overlay-scan, kde-capture and wayland-compositors). `shell` adds
                      text-sharpness and reflow tests; `nav-rail` checks the navigation rail;
                      `collection` checks scrolling and cached artwork; `selling` checks owned market listings;
                      `market` checks linked account controls; `rivens` checks owned Rivens; `riven-overlay` checks Riven scans; `desktop` checks desktop services.
  --result <file>     Where the live check writes. From the repository root, the default is
                      target/live-checks/<name>-<unix>.json. Otherwise it is in the Voidview
                      state directory's live-checks/. The app prints the result path.
  -V, --version       Print the version.
  -h, --help          Print this text.

Logs go to the state directory (VOIDVIEW_LOG sets the filter); VOIDVIEW_HOME puts every
directory under one root.

LIVE CHECK: kde-capture (Plasma 6 Wayland)
  Start native-Wayland Warframe in borderless fullscreen on one display with Interface set to
  Full. Close other Voidview instances and run ./target/release/voidview-cli check kde-capture.
  In Settings enable Overlay or Full access. Confirm the picker opens only on Select Warframe
  Window, then select the game and mark `kde_picker`. Scan available Riven, relic reward and
  Ducat kiosk screens with Scan Screen, return focus and compare results. Mark `kde_scan`.
  Re-enter the Ducat kiosk, check the automatic price overlay, and switch focus to verify
  disappearance. Mark `kde_automatic`. Close Warframe or stop sharing, check the capture status
  and reconnect in Settings. Scan again and mark `kde_reconnect`. Use UNVERIFIED for checks
  you could not run, leave notes blank and share the printed result path.

LIVE CHECK: wayland-compositors (Sway 1.12+, niri 26.04+, GNOME Wayland)
  Start native-Wayland Warframe with Interface set to Full and run
  ./target/release/voidview-cli check wayland-compositors. Enable Overlay or Full. Use Select
  Warframe Window on niri or GNOME. On Sway use fullscreen or borderless on one display.
  Mark `window_source`. Scan a Ducat kiosk, relic reward or Riven cycle and mark `screen_scan`.
  Verify the overlay clears on focus loss where placement is supported, or check the placement
  status after scanning. Mark `overlay_placement`. Close Warframe or end sharing, restart and
  reconnect in Settings if used. Scan again and mark `source_lifecycle`. Leave notes blank.

LIVE CHECK: desktop-polish (native Hyprland)
  Run `./target/release/voidview-cli check desktop-polish` from the repository root. Inspect
  Timers and Diagnostics at wide and minimum window sizes, expand and minimize groups, and try
  the keyboard. In Settings check the grouped controls, draggable scrollbar, and Auto, Spacious
  and Compact density across views and after a restart; mark `dashboard_layout`. In Timers compare fissure tabs and invasion progress
  and rewards with Navigation; check tabs by keyboard and after minimizing; mark
  `timer_activities` (UNVERIFIED if data is unavailable). In Timers > Arbitrations select S and A together and
  then Unrated; mark `arbitration_filters`. Select Companion in Settings, refresh Riven data,
  search community builds and follow the Settings shortcut; mark `companion_rivens`.
  In Overlay or Full access switch each overlay feature and check its visibility and persistence
  after relaunch; mark `overlay_preferences`, or UNVERIFIED if evidence is unavailable. Leave
  notes blank, close the window and share the result at the printed path.

LIVE CHECK: arbitrations (native Hyprland)
  Start Warframe in the Orbiter and run `./target/release/voidview-cli check arbitrations`
  after building the release UI and CLI. In Timers > Arbitrations compare the current rotation
  with Orbiter Navigation. Check the countdown through an hour boundary or against the next UTC
  hour, then check scheduled upcoming and past order, paging and tier filters including Unrated.
  Mark `arbitrations_current` and `arbitrations_schedule`, using UNVERIFIED when evidence is
  unavailable. Leave notes blank, close the window and share the result at the printed path.

LIVE CHECK: foundry (native Hyprland)
  Start Warframe in the Orbiter, run `./target/release/voidview-cli check foundry`, confirm Full
  access and refresh inventory and item data. Open FOUNDRY and compare a Warframe and a weapon
  with the game, including blueprints, parts, materials and pending builds. Open the trees and
  expand a component and a prerequisite weapon. Search and switch categories. Switch to Companion
  and confirm live holdings are withdrawn. At 900x560 and scale 1.6 check Foundry and Collection
  layout and keyboard focus. Mark `foundry_cards`, `foundry_tree` and `foundry_layout`, using
  UNVERIFIED if evidence is unavailable. For `foundry_wiki`, in Full open a recipe with a confirmed
  ingredient shortage. Hover over the external-link button to check its Open in Wiki tooltip, then
  Tab to it and press Enter. Where available, check that an equipment component opens its owner
  page and a missing material such as Axidrol Alloy opens its article. Unresolved names may open
  search results. Switch to Companion and confirm the action disappears when holdings
  become unknown. Mark unavailable cases UNVERIFIED. Leave notes blank and share the printed result.

LIVE CHECK: relic-browser (native Hyprland)
  Start Warframe in the Orbiter and run `./target/release/voidview --live-check relic-browser`.
  In Relics Browse search for a relic and a reward, compare artwork and drops, then refresh
  inventory in Full and compare counts. Select Companion and check that live counts disappear.
  Open Planner, return to Browse, and test minimum and wide layouts with keyboard navigation.
  Mark `relic_browser_catalog`, `relic_browser_ownership`, and `relic_browser_layout`.
  Use UNVERIFIED for unavailable evidence and leave notes blank. Close the app and share target/live-checks/relic-browser-<unix>.json.

LIVE CHECK: collection-progress (native Hyprland)
  Start Warframe in the Orbiter and run `./target/release/voidview-cli check collection-progress`
  from the repository root after building the release UI and CLI. Confirm Full access, refresh
  inventory and item data, and open COLLECTION > PROGRESS. Compare category ownership and Mastery
  totals and unknown coverage against the checklist and game. Check the 900x560 layout and
  keyboard scrolling at scales 1.0 and 1.6. Change the checklist category, search and page, then
  confirm progress totals do not change. Mark `collection_progress`. Downgrade to Companion and
  confirm live evidence is withdrawn; mark `collection_progress_evidence`. Mark unavailable
  evidence UNVERIFIED. Leave notes blank, close the window and share the result at the printed path.

LIVE CHECK: dataset-freshness (Hyprland)
  Close other Voidview instances and run `./target/release/voidview-cli check dataset-freshness` from the repository
  root after building the release UI and CLI. Open Diagnostics and inspect all six source rows,
  timestamps, status and coverage. Refresh data in Relics and Rivens and check the rows update.
  Wait for the next Timers worldstate polling cycle.
  Mark `dataset_sources`. Check retained data if a source fails and mark `dataset_cached`, or
  UNVERIFIED if no source fails. Close the window and share the result file.

LIVE CHECK: desktop (Hyprland)
  Use a temporary profile and keep the same shell for all commands:

    desktop_profile=$(mktemp -d)
    VOIDVIEW_HOME=\"$desktop_profile\" cargo run --locked -p ui --features live-checks -- --fake --live-check desktop &

  With a tray host running, minimize and restore using the icon and menu. Hide again and stop
  the tray host; the window must reappear. Restart the host. In the same terminal, run:

    VOIDVIEW_HOME=\"$desktop_profile\" cargo run --locked -p cli -- desktop action show
    VOIDVIEW_HOME=\"$desktop_profile\" cargo run --locked -p cli -- desktop action notify
    VOIDVIEW_HOME=\"$desktop_profile\" cargo run --locked -p cli -- desktop action shortcuts

  Mark `tray` and `actions`. Configure the shortcut if the portal is available, and test its
  displayed trigger; mark `shortcuts` (UNVERIFIED if unavailable). Leave `quit` UNVERIFIED,
  SAVE RESULT NOW, then use the tray Quit item and report whether the process exits. Record
  answers without personal details; share the result at the printed path. Remove the temporary
  profile after the check.

LIVE CHECK: shell (Hyprland; about 10 minutes)
  Needs your session; automated tests never use it. Run from a terminal on Hyprland, in the
  repository, with the game closed:

    cargo run -p ui --release --features live-checks -- --live-check shell --fake

  1. Renderer. Diagnostics and the LIVE CHECK header must name
     \"FemtoVG on wgpu\" with your Vulkan adapter. Mark `renderer_wgpu` PASS. If it says the
     software renderer, wgpu did not start: copy the reason from DIAGNOSTICS > ABOUT into the
     notes and mark FAIL.
  2. Scale 1.0. Set the monitor the window is on to scale 1.0:
       hyprctl eval \"hl.monitor({ output = 'DP-1', mode = '2560x1440@164.958', position = '0x0', scale = 1 })\"
     (use your own output name and mode; `hyprctl monitors` lists them; `hyprctl reload`
     undoes it). The LIVE CHECK header must read scale 1.00. On the LIVE CHECK page compare
     the two columns of the TEXT SHARPNESS board and the OFFSET rows: the right column (placed
     on whole pixels) must have even, crisp strokes everywhere. Mark `text_sharp_1_0`.
  3. Scale 1.6. Set scale 1.6 (a scale must give whole logical pixels; 1.5 snaps to 1.6 on
     2560x1440). The header must read scale 1.60 without restarting the window. Repeat the
     comparison; the left column may smear, the right one must not. Mark `text_sharp_1_6`.
  4. Reflow. At each scale press the paragraph button (LENGTHEN THE PARAGRAPH, which then
     reads SHORTEN THE PARAGRAPH) 5 times. The paragraph must change height at once and the
     gold bar must follow it, every time, with no click or typing elsewhere. Mark
     `reflow_immediate`.
  5. Pages. Click through every destination: each shows live figures. On SETTINGS press RECHECK
     MEMORY ACCESS: the footer must say it is done. DIAGNOSTICS shows wake-ups, epochs and
     deliveries. Mark `pages_live`.
  6. Window. Move the window by the title bar, resize from every edge and corner, and maximize
     and restore. Mark `window_controls`, then close it with the X. On Hyprland, use
     `--live-check desktop` to check minimize to the tray.
  7. Closing the window writes the result file and prints its path. Paste it into the next
     session.

  For the live Timers check, start Warframe in the Orbiter and run:

    ./target/release/voidview --live-check shell

  Compare a current Void Fissure in Timers with Orbiter Navigation. Resize the window to make
  Timers scroll, Tab into the page and try Up, Down, Home and End. Check that a countdown
  update preserves the scroll position. After End, open Rewards and return to Timers; both
  pages should open at the top. Mark `pages_live` for the Timers result, leave notes blank,
  close the window and share the printed result path.

LIVE CHECK: nav-rail (Hyprland; about 5 minutes)
  Run from a terminal on Hyprland, in the repository, with the game closed:

    cargo run -p ui --release --features live-checks -- --live-check nav-rail --fake

  The window opens on the LIVE CHECK page, the last entry of the rail on the left.

  1. Pages. Click COLLECTION, REWARDS, MARKET, RIVENS, RELICS, TIMERS, SETTINGS and DIAGNOSTICS
     in turn: each switches the page, whose title matches the entry. The filled light pill
     follows the current entry. Mark `rail_pages`.
  2. Pill and hover. Only the current entry is a filled pill with a dark icon and label.
     Moving the pointer over another entry gives it a faint fill that goes when you leave.
     Mark `rail_pill_hover`.
  3. Scale 1.0. Set the monitor the window is on to scale 1.0 (see the shell check, step 2;
     the header must read scale 1.00). Look at every entry, current one included: labels with
     even strokes, icon lines of one weight, clean pill edges, a clean line between the rail
     and the page. Mark `rail_sharp_1_0`.
  4. Scale 1.6. Set scale 1.6 without restarting (the header must read scale 1.60) and look
     again. Mark `rail_sharp_1_6`.
  5. Keyboard. Click an entry, then press Down: the current entry carries a gold ring. Down
     and Up switch to the next and the previous page at once (the ends do not wrap), Home and
     End jump to the first and the last entry. Tab leaves the rail for the page, Shift+Tab
     returns. Mark `rail_keyboard`.
  6. Window. Move the window by the title bar, resize from an edge and a corner, maximize and
     restore, close with the X. Mark `window_chrome`.
  7. Closing the window writes the result and prints its path.
     Paste it into the next session. `pages_visited` in it lists the pages you went through.
LIVE CHECK: market (native Hyprland, online)
  Start Warframe in the Orbiter. Run from the repository on Hyprland:

    ./target/release/voidview --live-check market

  Confirm Full access in SETTINGS and refresh inventory in COLLECTION. Open Market → My orders, choose Sign in, and link your
  account, check the keyring or session backing and refresh orders.
  Mark `market_link` after also signing out at the end. Set online, then offline; try Follow
  game with Warframe running and mark `market_presence`. If you choose, create a temporary
  sell order for a verified owned item, update it, and remove it through the confirmation.
  Confirm the test order is gone, then mark `market_orders`; otherwise mark it UNVERIFIED.
  Resize to the minimum window. In signed-out Market → My orders, use Tab and Enter to open Sign in and Link with token.
  Verify the email is readable and the password and token are masked, then mark `market_layout`.
  Return to LIVE CHECK and mark unavailable checks UNVERIFIED. Close the
  window and share the result at the printed path. Do not put credentials, account names,
  item names, prices or order details in the notes.

LIVE CHECK: selling (native, signed out and online)
  If needed, sign out with ./target/release/voidview-cli market sign-out. With Warframe closed,
  run ./target/release/voidview --live-check selling, open Market → Inventory and refresh the item list. Start
  Warframe in the Orbiter, confirm Full access in SETTINGS, return to Market → Inventory and refresh inventory.
  Mark `selling_signed_out` after checking availability. Turn on Duplicates only and choose Highest
  platinum. Find an item with spare and fully equipped copies at different ranks, such as Arcane
  Velocity or Primed Continuity. Check that the spare rank appears with its own estimate in Any
  state and that the Equipped filter shows the equipped rank with its own estimate. Try rank and
  minimum platinum independently, check active selections and use Clear filters.
  Mark `selling_duplicates_ranks`. Open Sets, then Details on a tracked set to read its explanation, then
  mark `selling_tracked_set`. At minimum window size use Tab and Space or Enter to operate Duplicates
  only, Filters and Clear filters; check the layout and mark `selling_layout`. Close and repeat
  with SLINT_SCALE_FACTOR=1.6 ./target/release/voidview --live-check selling to inspect the layout
  at 1.6 scale, marking `selling_layout`. Mark unavailable checks UNVERIFIED. Share both result
  files at the printed paths without personal details in notes.

LIVE CHECK: riven-overlay (native Hyprland)
  Close any ordinary Voidview instance. With Warframe running in the Orbiter, run from the repository root:

    ./target/release/voidview --live-check riven-overlay

  Launch Warframe with realtime Proton logging (PROTON_LOG=1). In SETTINGS select Overlay or
  Full access and enable the Riven overlay. Open an unveiled Riven linked in chat without using
  Scan Screen. Compare the automatic overlay title and stats, close it, and open another Riven
  link. Confirm ordinary non-Riven links produce no overlay. Mark `riven_chat_auto` FAIL if a
  valid attempted link fails, or UNVERIFIED when evidence is unavailable.

  In SETTINGS select Overlay or Full access and enable the Riven overlay. Set the game interface
  to Full. Refresh Riven data and the item catalogue. Open a Riven linked in chat, select
  Scan Screen and return to the game. Compare its full title, printed stats and rank when
  recognized, and compare any available grades. Confirm the reading remains steady. Open a
  different Riven link and confirm the preview changes,
  then close it and confirm the overlay clears. Scan again if the visit has expired. Mark
  `riven_chat_preview`, or UNVERIFIED if links are unavailable.

  Open a suitable Riven in the cycle screen, select Scan Screen, then return to the game.
  Compare the displayed roll and available grades and mark `riven_current`. If a comparison is
  already open, scan it; otherwise cycle the Riven if you can. Before confirming a choice, select
  each roll in turn and compare its displayed stat values and available grades; unknown grades
  must remain unknown. Mark `riven_comparison` and `riven_markers`. Leave the comparison and
  confirm the overlay clears. Downgrade access and confirm it stays hidden; restore your prior mode.
  Mark `riven_clear`. Mark a valid attempted cycle with no comparison as FAIL; mark evidence
  UNVERIFIED only when you cannot attempt it. Leave notes blank, close the app and
  share the printed target/live-checks/riven-overlay-<unix>.json result.

LIVE CHECK: overlay-scan (native Hyprland)
  Run ./target/release/voidview --live-check overlay-scan with Warframe running. In SETTINGS,
  select Overlay or Full access and enable the overlays. Open each available Riven cycle screen,
  two- or four-card relic reward selection and Ducat kiosk in Full interface, and select Scan Screen.
  Compare the overlays with the game and mark `scan_riven`, `scan_reward`, and `scan_kiosk`. Check scrolling and dismissal, then verify disabled overlays and Companion mode;
  mark `scan_access`.
  Record the available results and share the printed result file with notes left blank.

LIVE CHECK: rivens (native Hyprland)
  With Warframe in the Orbiter and Full access enabled, run from the repository root:

    ./target/release/voidview --live-check rivens

  Open RIVENS, refresh data and inventory, and compare a suitable unveiled Riven's weapon, any
  displayed affix, mod rank, polarity and stats with the game. Check the equal-sized green and red rows, per-stat grades and
  roll markers, and the community verdict, then search by
  weapon and filter by minimum grade using the keyboard. Check Auto, Spacious and Compact density
  in Settings at wide and 900×560 window sizes, including scale 1.6. Resize and restart to check
  the saved choice. Mark `rivens_owned`, `rivens_filters` and `rivens_layout` in LIVE CHECK,
  using UNVERIFIED when evidence is unavailable. Leave notes blank, close the app
  and share the printed target/live-checks/rivens-<unix>.json report.

LIVE CHECK: collection (native Hyprland, online then offline)
  Run from the repository on Hyprland. Use the normal live app and the same user/cache for
  both passes; do not use --fake. Browse the catalogue with the game closed. To verify ownership
  and mastery, start Warframe, confirm Full access in SETTINGS, then use REFRESH INVENTORY in
  COLLECTION and wait for it to finish. Verification also needs the item catalogue.

    cargo build --release --locked -p ui --features live-checks
    ./target/release/voidview --live-check collection

  1. Online: open COLLECTION, wait for visible artwork to load and scroll through several
     rows to warm them. Resize the window, search, change category and filters and pages; check
     that cards match their labels and the window remains responsive. Click Next then immediately
     Previous, and switch category; check that the grid stays steady. Note which rows had art.
     Return to LIVE CHECK and mark `collection_scroll`. After a live read, combine Unowned +
     Mastered and Owned + Unmastered, check dimmed unowned art and separate mastered marks,
     and confirm the Helminth system entry is absent from Warframes. Mark `collection_mastery`
     UNVERIFIED if Full access, the live inventory or item catalogue is unavailable. Open
     MASTERY HELPER and compare Suggestions and Platinum with owned, missing and Foundry items.
     Search, change category, progress, availability and sort, then check pages. At wide and
     minimum window sizes, check card layout and mark `collection_helper_layout`. Compare earned
     rank, remaining Mastery and any rank-40 cap and Forma split with the game. Check partial
     costs and unknown stock labels. Mark `collection_helper` UNVERIFIED if suitable evidence is unavailable; leave
     its notes blank and never put item names, quantities, prices or account details in notes.
     Search and filter the Relics view and compare an owned relic's name, refinement, count and
     drop with a missing component. Mark `collection_helper_relics` UNVERIFIED without a suitable example.
     Sort by Missing parts cost before opening cards. Compare cached estimates with missing
     tradable parts and owned or pending quantities, including a two-copy requirement if available.
     Expand a tradable part and check ranking stays stable; compare its live PC, crossplay-off
     online ask, lot, stock and age with warframe.market. Check the separate whole-set quote. Mark
     `collection_helper_prices` UNVERIFIED if a comparison is unavailable; leave notes blank.
  2. Close the app, disconnect internet, then run the same binary command again. Open COLLECTION and
     return to the same rows: the previously loaded artwork should reappear; uncached images
     may show harmless placeholders. Return to LIVE CHECK and mark `collection_offline`.
     Re-enter the first pass answers on this second invocation. Avoid names, inventory or
     account details in notes. Close the app and share the JSON at the printed second result
     path. Restore the internet connection afterwards.
";

#[cfg(not(feature = "live-checks"))]
pub const HELP: &str = "\
voidview: the Voidview main window.

USAGE
  voidview [--renderer femtovg-wgpu|software] [--fake] [--page <name>]

OPTIONS
  --renderer <name>  Select femtovg-wgpu or software.
  --fake             Use the fake session.
  --page <name>      Open a page by name.
  -V, --version      Print the version.
  -h, --help         Print this text.
";

/// Supplemental live-check instructions shown after the generated argument help.
pub fn supplemental() -> &'static str {
    #[cfg(feature = "live-checks")]
    {
        HELP.find("\nLIVE CHECK: ")
            .map_or("", |start| &HELP[start + 1..])
    }
    #[cfg(not(feature = "live-checks"))]
    {
        ""
    }
}
